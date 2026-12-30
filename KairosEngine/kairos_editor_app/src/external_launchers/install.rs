//! Downloading and installing the four catalog apps from their official release
//! sources (macOS `.dmg`/`.app` and Windows MSI/Inno/NSIS installers).
//!
//! Two kinds of work live here:
//!
//! * **Release lookup** — every vendor exposes its own metadata (a JSON update
//!   endpoint, a build API, or its own download page). There is deliberately no
//!   baked-in latest version and no third-party download list. A resolver is
//!   only a parser for the vendor's official destination plus its published
//!   SHA-256.
//! * **Install worker** — stream the `.dmg` to a temporary directory while
//!   hashing it, verify the publisher's SHA-256 and macOS code signature, mount
//!   it readonly, copy only the expected `.app` bundle into the directory the
//!   user chose, then unmount and delete the scratch directory.
//!
//! The worker is synchronous and runs on its own thread. It reports progress
//! through `ExternalLaunchersAction`s and observes an `AtomicBool` between
//! chunks/stages so cancelling never waits on the UI thread. The UI never holds
//! a modal for this work: it reads the core slice's `InstallState` from the
//! panel row.
//!
//! Linux keeps the shared model and catalog rows only; its button is disabled
//! by `install_supported()`.

#![cfg_attr(
    not(any(target_os = "macos", target_os = "windows", test)),
    allow(dead_code)
)]

#[cfg(not(target_os = "windows"))]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

#[cfg(any(test, target_os = "windows"))]
use kairos_editor_core::external_launchers::installable_path;
#[cfg(target_os = "windows")]
use kairos_editor_core::external_launchers::installable_root;
use kairos_editor_core::external_launchers::{
    ExternalLaunchersAction, InstallPhase, InstallRelease, InstallableApp,
};
#[cfg(target_os = "windows")]
use kairos_editor_platform::external_apps::run_installer;
#[cfg(not(target_os = "windows"))]
use kairos_editor_platform::external_apps::{MountedImage, copy_application, verify_application};
use sha2::{Digest, Sha256};

const USER_AGENT: &str = concat!("KairosEditor/", env!("CARGO_PKG_VERSION"));
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
#[cfg(any(target_os = "macos", target_os = "windows"))]
const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Official release lookup
// ---------------------------------------------------------------------------

/// Ask the current platform's vendor metadata for the newest stable release
/// that has a macOS asset for this CPU architecture.
pub(crate) fn resolve_release(app_id: &str) -> Result<InstallRelease, String> {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app_id;
        Err(String::from(
            "official installers are available for macOS and Windows only in this build",
        ))
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        match app_id {
            "zed" => zed_release(),
            "blender" => blender_release(),
            "krita" => krita_release(),
            "audacity" => audacity_release(),
            other => Err(format!("no official release source for {other:?}")),
        }
    }
}

/// The TLS backend has to be named explicitly (ureq never picks native-tls
/// implicitly). Windows uses the OS SChannel stack so it needs no C toolchain
/// for a bundled TLS provider; the other targets use the pure-Rust TLS stack.
#[cfg(target_os = "windows")]
fn tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        // SChannel validates against the Windows certificate store; ureq's
        // default webpki roots cannot be matched against SChannel's returned
        // chain and fail with "unable to find any user-specified roots".
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build()
}

#[cfg(not(target_os = "windows"))]
fn tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .build()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn metadata_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(tls_config())
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(tls_config())
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .build()
        .into()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn get_text(url: &str) -> Result<String, String> {
    let mut response = metadata_agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("request failed: {error}"))?;
    let body = response.body_mut();
    if body
        .content_length()
        .is_some_and(|len| len > MAX_RESPONSE_BYTES)
    {
        return Err(format!(
            "response is larger than {MAX_RESPONSE_BYTES} bytes"
        ));
    }
    body.with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_string()
        .map_err(|error| format!("could not read the response: {error}"))
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn content_length(url: &str) -> Option<u64> {
    let response = download_agent()
        .head(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .ok()?;
    response_length(&response)
}

/// HEAD responses often carry the length only in the header map, not in
/// ureq's body metadata. Check the header explicitly for both HEAD and GET.
fn response_length(response: &ureq::http::Response<ureq::Body>) -> Option<u64> {
    response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
}

/// The vendor's platform and CPU spellings, plus the asset extension that
/// distinguishes the installer for this host.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn zed_asset_target() -> Result<(&'static str, &'static str, &'static str), String> {
    #[cfg(target_os = "macos")]
    {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "aarch64",
            "x86_64" => "x86_64",
            other => {
                return Err(format!(
                    "no official macOS Zed build is available for {other}"
                ));
            }
        };
        Ok(("macos", arch, ".dmg"))
    }
    #[cfg(target_os = "windows")]
    {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "aarch64",
            "x86_64" => "x86_64",
            other => {
                return Err(format!(
                    "no official Windows Zed build is available for {other}"
                ));
            }
        };
        Ok(("windows", arch, ".exe"))
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn zed_release() -> Result<InstallRelease, String> {
    #[derive(serde::Deserialize)]
    struct Latest {
        version: String,
        url: String,
    }

    let (os, arch, extension) = zed_asset_target()?;
    let endpoint =
        format!("https://cloud.zed.dev/releases/stable/latest/asset?asset=zed&os={os}&arch={arch}");
    let latest: Latest = serde_json::from_str(&get_text(&endpoint)?)
        .map_err(|error| format!("Zed's release response was not valid JSON: {error}"))?;
    if latest.version.trim().is_empty() || latest.url.is_empty() {
        return Err(String::from(
            "Zed's release response omitted the version or URL",
        ));
    }
    let asset = latest.url.rsplit('/').next().unwrap_or_default();
    if !latest
        .url
        .starts_with("https://github.com/zed-industries/zed/releases/download/")
        || asset.is_empty()
        || !asset.ends_with(extension)
    {
        return Err(format!(
            "Zed returned an unexpected download URL: {}",
            latest.url
        ));
    }
    let sha256 = github_digest(&latest.url, asset)?;
    Ok(InstallRelease {
        version: latest.version,
        size: content_length(&latest.url),
        download_url: latest.url,
        sha256,
    })
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn github_digest(download_url: &str, asset: &str) -> Result<String, String> {
    let expanded = github_expanded_assets_url(download_url)
        .ok_or_else(|| format!("not a GitHub release download URL: {download_url}"))?;
    let html = get_text(&expanded)?;
    github_digest_from_html(&html, asset)
        .ok_or_else(|| format!("no official SHA-256 digest found for {asset} in {expanded}"))
}

/// `https://github.com/o/r/releases/download/tag/asset` →
/// `https://github.com/o/r/releases/expanded_assets/tag`.
fn github_expanded_assets_url(download_url: &str) -> Option<String> {
    let rest = download_url.strip_prefix("https://github.com/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() < 6
        || parts[0].is_empty()
        || parts[1].is_empty()
        || parts[2] != "releases"
        || parts[3] != "download"
        || parts[4].is_empty()
    {
        return None;
    }
    Some(format!(
        "https://github.com/{}/{}/releases/expanded_assets/{}",
        parts[0], parts[1], parts[4]
    ))
}

/// The release-expanded HTML puts the digest next to the asset name in the
/// copy-to-clipboard button's accessible label and value.
fn github_digest_from_html(html: &str, asset: &str) -> Option<String> {
    let label = format!("Copy to clipboard digest for {asset}\"");
    let start = html.find(&label)?;
    let tail = &html[start..];
    let value = tail.find("value=\"sha256:")? + "value=\"sha256:".len();
    let digest: String = tail[value..].chars().take(64).collect();
    valid_sha256(&digest).then_some(digest.to_ascii_lowercase())
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
#[derive(Clone, Debug, serde::Deserialize)]
struct BlenderBuild {
    url: String,
    app: String,
    version: String,
    risk_id: String,
    platform: String,
    architecture: String,
    file_name: String,
    file_size: u64,
    file_extension: String,
    checksum: String,
    release_cycle: String,
}

/// The Blender build table's platform, accepted architecture spellings, file
/// extension and the file-name marker used to prefer one of duplicate
/// arch aliases (`amd64`/`x64` both appear for the Windows x64 installer).
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn blender_target() -> Result<
    (
        &'static str,
        &'static [&'static str],
        &'static str,
        &'static str,
    ),
    String,
> {
    #[cfg(target_os = "macos")]
    {
        let archs: &'static [&'static str] = match std::env::consts::ARCH {
            "aarch64" => &["arm64"],
            "x86_64" => &["x86_64"],
            other => {
                return Err(format!(
                    "no official macOS Blender build is available for {other}"
                ));
            }
        };
        Ok(("darwin", archs, "dmg", "-macos."))
    }
    #[cfg(target_os = "windows")]
    {
        match std::env::consts::ARCH {
            "x86_64" => Ok(("windows", &["amd64", "x64"], "msi", "-windows.x64")),
            "aarch64" => Ok(("windows", &["arm64"], "msi", "-windows.arm64")),
            other => Err(format!(
                "no official Windows Blender build is available for {other}"
            )),
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn pick_blender_build(
    builds: Vec<BlenderBuild>,
    platform: &str,
    architectures: &[&str],
    extension: &str,
    preferred_marker: &str,
) -> Option<BlenderBuild> {
    let mut matching: Vec<BlenderBuild> = builds
        .into_iter()
        .filter(|build| {
            build.app == "Blender"
                && build.platform == platform
                && architectures.contains(&build.architecture.as_str())
                && build.release_cycle == "stable"
                && build.risk_id == "stable"
                && build.file_extension == extension
                && build.url.starts_with("https://cdn.builder.blender.org/")
        })
        .collect();
    matching.sort_by(|left, right| {
        version_key(&right.version)
            .cmp(&version_key(&left.version))
            .then_with(|| {
                right
                    .file_name
                    .contains(preferred_marker)
                    .cmp(&left.file_name.contains(preferred_marker))
            })
    });
    matching.into_iter().next()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn blender_release() -> Result<InstallRelease, String> {
    let (platform, architectures, extension, preferred) = blender_target()?;
    let body = get_text("https://builder.blender.org/download/daily/?format=json&v=2")?;
    let builds: Vec<BlenderBuild> = serde_json::from_str(&body)
        .map_err(|error| format!("Blender's build response was not valid JSON: {error}"))?;
    let selected = pick_blender_build(builds, platform, architectures, extension, preferred)
        .ok_or_else(|| {
            format!(
                "no stable Blender {platform} installer was published for {}",
                architectures.join(" or ")
            )
        })?;
    if !valid_sha256(&selected.checksum) {
        return Err(format!(
            "Blender's build response has no usable SHA-256 for {}",
            selected.file_name
        ));
    }
    Ok(InstallRelease {
        version: selected.version,
        download_url: selected.url,
        sha256: selected.checksum.to_ascii_lowercase(),
        size: Some(selected.file_size),
    })
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn krita_filename(version: &str) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(format!("krita-{version}-signed.dmg"))
    }
    #[cfg(target_os = "windows")]
    {
        if std::env::consts::ARCH != "x86_64" {
            return Err(format!(
                "no official Krita Windows build is available for {}",
                std::env::consts::ARCH
            ));
        }
        Ok(format!("krita-x64-{version}-setup.exe"))
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn krita_release() -> Result<InstallRelease, String> {
    let page = get_text("https://krita.org/en/download/")?;
    let version = version_after(&page, "Download Krita ").ok_or_else(|| {
        String::from("Krita's download page did not name its recommended release")
    })?;
    if !valid_version(&version) {
        return Err(format!("Krita returned an invalid version: {version:?}"));
    }
    let filename = krita_filename(&version)?;
    let directory = format!("https://download.kde.org/stable/krita/{version}/");
    let download_url = format!("{directory}{filename}");
    let sha_text = get_text(&format!("{download_url}.sha256"))?;
    let sha256 = parse_sha256_line(&sha_text)
        .ok_or_else(|| format!("Krita's checksum file did not contain a SHA-256 for {filename}"))?;
    Ok(InstallRelease {
        version,
        size: content_length(&download_url),
        download_url,
        sha256,
    })
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn audacity_filename(version: &str) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x86_64",
            other => {
                return Err(format!(
                    "no official Audacity macOS build is available for {other}"
                ));
            }
        };
        Ok(format!("audacity-macOS-{version}-{arch}.dmg"))
    }
    #[cfg(target_os = "windows")]
    {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x86_64",
            other => {
                return Err(format!(
                    "no official Audacity Windows build is available for {other}"
                ));
            }
        };
        Ok(format!("audacity-win-{version}-{arch}.msi"))
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn audacity_release() -> Result<InstallRelease, String> {
    let page = get_text("https://www.audacityteam.org/download/")?;
    let version = version_after(&page, "Current version:")
        .ok_or_else(|| String::from("Audacity's download page did not name its current version"))?;
    if !valid_version(&version) {
        return Err(format!("Audacity returned an invalid version: {version:?}"));
    }
    let filename = audacity_filename(&version)?;
    let release_base =
        format!("https://github.com/audacity/audacity/releases/download/Audacity-{version}");
    let download_url = format!("{release_base}/{filename}");
    let checksums = get_text(&format!("{release_base}/CHECKSUMS.txt"))?;
    let (sha256, size) = checksum_line_for(&checksums, &filename)
        .ok_or_else(|| format!("Audacity's CHECKSUMS.txt has no entry for {filename}"))?;
    Ok(InstallRelease {
        version,
        download_url,
        sha256,
        size,
    })
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn version_after(page: &str, marker: &str) -> Option<String> {
    let after = &page[page.find(marker)? + marker.len()..];
    let start = after.find(|character: char| character.is_ascii_digit())?;
    let version: String = after[start..]
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    (!version.is_empty()).then_some(version)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn valid_version(version: &str) -> bool {
    version.contains('.')
        && version
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
}

fn valid_sha256(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .chars()
            .all(|character| character.is_ascii_hexdigit())
}

/// KDE writes `<sha256>  <filename>`; use the first digest only when it is
/// complete (a partial or malformed download must not become a trust anchor).
fn parse_sha256_line(text: &str) -> Option<String> {
    let first = text.split_whitespace().next()?;
    valid_sha256(first).then(|| first.to_ascii_lowercase())
}

/// `CHECKSUMS.txt` has `name length sha256` columns. Return the digest and
/// optional size only for the exact asset the dialog is installing.
fn checksum_line_for(text: &str, filename: &str) -> Option<(String, Option<u64>)> {
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 2 && fields[0] == filename && valid_sha256(*fields.last()?) {
            return Some((
                fields.last()?.to_ascii_lowercase(),
                fields.get(1).and_then(|size| size.parse().ok()),
            ));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Download, verify, install
// ---------------------------------------------------------------------------

/// Run one install attempt and report through the slice's actions.
///
/// The caller owns the receiver, so a dropped receiver (the user cancelled or
/// the app is exiting) stops this worker at its next send or chunk boundary.
pub(crate) fn run(
    app: &InstallableApp,
    app_id: &'static str,
    generation: u64,
    release: &InstallRelease,
    destination_dir: &Path,
    cancel: &AtomicBool,
    sender: &Sender<ExternalLaunchersAction>,
) {
    match install(
        app,
        app_id,
        generation,
        release,
        destination_dir,
        cancel,
        sender,
    ) {
        Ok(()) => {
            if !cancel.load(Ordering::Relaxed) {
                let _ =
                    sender.send(ExternalLaunchersAction::InstallSucceeded { app_id, generation });
            }
        }
        Err(message) => {
            if !cancel.load(Ordering::Relaxed) {
                let _ = sender.send(ExternalLaunchersAction::InstallFailed {
                    app_id,
                    generation,
                    message,
                });
            }
        }
    }
}

fn install(
    app: &InstallableApp,
    app_id: &'static str,
    generation: u64,
    release: &InstallRelease,
    destination_dir: &Path,
    cancel: &AtomicBool,
    sender: &Sender<ExternalLaunchersAction>,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        return install_windows(
            app,
            app_id,
            generation,
            release,
            destination_dir,
            cancel,
            sender,
        );
    }
    #[cfg(not(target_os = "windows"))]
    {
        install_macos(
            app,
            app_id,
            generation,
            release,
            destination_dir,
            cancel,
            sender,
        )
    }
}

#[cfg(not(target_os = "windows"))]
fn install_macos(
    app: &InstallableApp,
    app_id: &'static str,
    generation: u64,
    release: &InstallRelease,
    destination_dir: &Path,
    cancel: &AtomicBool,
    sender: &Sender<ExternalLaunchersAction>,
) -> Result<(), String> {
    let destination = validate_destination(app, destination_dir)?;
    let scratch = tempfile::Builder::new()
        .prefix("kairos-install-")
        .tempdir()
        .map_err(|error| format!("cannot create an installer scratch directory: {error}"))?;
    let disk_image = scratch.path().join("installer.dmg");

    let total = download(release, &disk_image, cancel, sender, app_id, generation)?;
    check_cancelled(cancel)?;

    send_stage(sender, app_id, generation, InstallPhase::Verifying)?;
    let actual = sha256_file(&disk_image)?;
    if !actual.eq_ignore_ascii_case(&release.sha256) {
        return Err(format!(
            "SHA-256 mismatch for {}: expected {}, got {actual}",
            release.download_url, release.sha256
        ));
    }
    if let Some(expected) = release.size
        && expected != total
    {
        return Err(format!(
            "download size mismatch for {}: expected {expected}, got {total}",
            release.download_url
        ));
    }

    let mounted = MountedImage::attach(&disk_image, scratch.path())?;
    let source = find_expected_app(mounted.path(), app)?;
    verify_application(&source)?;
    check_cancelled(cancel)?;

    send_stage(sender, app_id, generation, InstallPhase::Installing)?;
    copy_application(&source, &destination)?;
    drop(mounted);

    if !destination.is_dir() {
        return Err(format!(
            "the application bundle was not created at {}",
            destination.display()
        ));
    }
    Ok(())
}

/// The installer engine each catalog application ships on Windows.
#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowsInstaller {
    /// Windows Installer package; run through `msiexec` with `INSTALL_ROOT`.
    Msi,
    /// Inno Setup setup executable; `/VERYSILENT` and `/DIR=`.
    Inno,
    /// NSIS setup executable; `/S` and the trailing raw `/D=` switch.
    Nsis,
}

#[cfg(any(target_os = "windows", test))]
fn windows_installer(app_id: &str) -> Result<WindowsInstaller, String> {
    match app_id {
        "zed" => Ok(WindowsInstaller::Inno),
        "blender" | "audacity" => Ok(WindowsInstaller::Msi),
        "krita" => Ok(WindowsInstaller::Nsis),
        other => Err(format!("no Windows installer is known for {other:?}")),
    }
}

/// The installer file name from a vendor download URL. The app layer chooses
/// the scratch path, so a URL with path tricks is rejected rather than joined.
#[cfg(any(target_os = "windows", test))]
fn download_file_name(download_url: &str) -> Result<String, String> {
    let name = download_url.rsplit('/').next().unwrap_or_default();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('?')
        || name.contains('#')
        || name.contains('\\')
        || name.contains('/')
        || name.contains(':')
    {
        return Err(format!(
            "the download URL does not end in a usable file name: {download_url}"
        ));
    }
    Ok(name.to_owned())
}

/// Quote one argument the way `CommandLineToArgvW` / MSVC C runtimes parse it.
#[cfg(any(target_os = "windows", test))]
fn quote_windows_arg(argument: &str) -> String {
    if !argument.is_empty() && !argument.chars().any(|c| c.is_whitespace() || c == '"') {
        return argument.to_owned();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0usize;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            other => {
                quoted.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                quoted.push(other);
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

/// The exact parameter string handed to `ShellExecuteExW` for one installer.
#[cfg(any(target_os = "windows", test))]
fn windows_installer_arguments(
    app_id: &str,
    installer: &Path,
    install_root: &Path,
    log: &Path,
) -> Result<(WindowsInstaller, String), String> {
    let destination = install_root.to_string_lossy();
    match windows_installer(app_id)? {
        WindowsInstaller::Msi => {
            let installer = installer.to_string_lossy();
            let log = log.to_string_lossy();
            Ok((
                WindowsInstaller::Msi,
                format!(
                    "/i {} /qn /norestart /L*v {} INSTALL_ROOT={}",
                    quote_windows_arg(&installer),
                    quote_windows_arg(&log),
                    quote_windows_arg(&destination),
                ),
            ))
        }
        WindowsInstaller::Inno => Ok((
            WindowsInstaller::Inno,
            format!(
                "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /DIR={}",
                quote_windows_arg(&destination),
            ),
        )),
        WindowsInstaller::Nsis => {
            // NSIS reads everything after `/D=` as the directory and requires
            // the switch to be last; it must not be quoted even for paths
            // with spaces. A trailing backslash would escape the closing quote
            // of a later argument, so drop it first.
            let trimmed = destination.trim_end_matches('\\');
            let directory = if trimmed.ends_with(':') {
                destination.as_ref()
            } else {
                trimmed
            };
            Ok((WindowsInstaller::Nsis, format!("/S /D={directory}")))
        }
    }
}

#[cfg(target_os = "windows")]
fn install_windows(
    app: &InstallableApp,
    app_id: &'static str,
    generation: u64,
    release: &InstallRelease,
    destination_dir: &Path,
    cancel: &AtomicBool,
    sender: &Sender<ExternalLaunchersAction>,
) -> Result<(), String> {
    let destination = validate_windows_destination(app, destination_dir)?;
    // `destination_dir` is the folder containing the app's own folder (the
    // user's choice or the platform base); the installer's root is the folder
    // created inside it (for example `D:\Apps\Audacity 4`).
    let install_root = installable_root(app, destination_dir);
    let kind = windows_installer(app_id)?;
    let installer_file = download_file_name(&release.download_url)?;
    let expected_extension = match kind {
        WindowsInstaller::Msi => "msi",
        WindowsInstaller::Inno | WindowsInstaller::Nsis => "exe",
    };
    if !installer_file
        .to_ascii_lowercase()
        .ends_with(&format!(".{expected_extension}"))
    {
        return Err(format!(
            "{app_id}'s official download does not look like a {expected_extension} installer: {installer_file}"
        ));
    }

    let scratch = tempfile::Builder::new()
        .prefix("kairos-install-")
        .tempdir()
        .map_err(|error| format!("cannot create an installer scratch directory: {error}"))?;
    let installer_path = scratch.path().join(&installer_file);
    let total = download(release, &installer_path, cancel, sender, app_id, generation)?;
    check_cancelled(cancel)?;

    send_stage(sender, app_id, generation, InstallPhase::Verifying)?;
    let actual = sha256_file(&installer_path)?;
    if !actual.eq_ignore_ascii_case(&release.sha256) {
        return Err(format!(
            "SHA-256 mismatch for {}: expected {}, got {actual}",
            release.download_url, release.sha256
        ));
    }
    if let Some(expected) = release.size
        && expected != total
    {
        return Err(format!(
            "download size mismatch for {}: expected {expected}, got {total}",
            release.download_url
        ));
    }
    check_cancelled(cancel)?;

    send_stage(sender, app_id, generation, InstallPhase::Installing)?;
    let log = scratch.path().join("installer.log");
    let (kind, parameters) =
        windows_installer_arguments(app_id, &installer_path, &install_root, &log)?;
    let (program, elevate) = windows_installer_program(app, kind, &installer_path)?;
    let exit_code = run_installer(&program, &parameters, elevate)?;
    // 3010 / 1641 mean success with a pending reboot; the application files
    // are in place, so the editor can hand files to the new install now.
    if !matches!(exit_code, 0 | 3010 | 1641) {
        let detail = installer_log_tail(&log)
            .map(|line| format!(" ({line})"))
            .unwrap_or_default();
        return Err(format!(
            "{} installer exited with code {exit_code}{detail}",
            app.label
        ));
    }
    check_cancelled(cancel)?;
    if !destination.is_file() {
        return Err(format!(
            "the installer finished but {} was not created; the installer may have used another location",
            destination.display()
        ));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_installer_program(
    app: &InstallableApp,
    kind: WindowsInstaller,
    installer: &Path,
) -> Result<(PathBuf, bool), String> {
    match kind {
        WindowsInstaller::Msi => {
            let msiexec = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .map(|root| root.join("System32").join("msiexec.exe"))
                .filter(|path| path.is_file())
                .unwrap_or_else(|| PathBuf::from("msiexec.exe"));
            Ok((msiexec, true))
        }
        WindowsInstaller::Inno | WindowsInstaller::Nsis => {
            Ok((installer.to_path_buf(), !app.windows_per_user))
        }
    }
}

#[cfg(target_os = "windows")]
fn validate_windows_destination(
    app: &InstallableApp,
    destination_dir: &Path,
) -> Result<PathBuf, String> {
    if destination_dir.as_os_str().is_empty() {
        return Err(String::from("no install location was chosen"));
    }
    if !destination_dir.is_absolute() {
        return Err(format!(
            "the install location {} is not an absolute folder path",
            destination_dir.display()
        ));
    }
    if destination_dir.exists() && !destination_dir.is_dir() {
        return Err(format!(
            "the install location {} is not a directory",
            destination_dir.display()
        ));
    }
    let install_root = installable_root(app, destination_dir);
    if install_root.exists() && !install_root.is_dir() {
        return Err(format!(
            "the install folder {} is not a directory",
            install_root.display()
        ));
    }
    let destination = installable_path(app, destination_dir);
    if destination.exists() {
        return Err(format!(
            "{} already exists; choose another install location",
            destination.display()
        ));
    }
    Ok(destination)
}

/// Best-effort one-line summary of a Windows Installer log after a failure.
#[cfg(target_os = "windows")]
fn installer_log_tail(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let line = lines
        .iter()
        .rev()
        .find(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("return value") || lower.contains("error") || lower.contains("failed")
        })
        .or_else(|| lines.last())?;
    Some(line.chars().take(400).collect())
}

/// Validate before spending bandwidth: an existing directory, a writable
/// destination, and no pre-existing bundle we would overwrite.
#[cfg(not(target_os = "windows"))]
fn validate_destination(app: &InstallableApp, destination_dir: &Path) -> Result<PathBuf, String> {
    if destination_dir.as_os_str().is_empty() {
        return Err(String::from("no install location was chosen"));
    }
    let metadata = fs::metadata(destination_dir).map_err(|error| {
        format!(
            "cannot inspect the install location {}: {error}",
            destination_dir.display()
        )
    })?;
    if !metadata.is_dir() {
        return Err(format!(
            "the install location {} is not a directory",
            destination_dir.display()
        ));
    }
    let destination = destination_dir.join(app.bundle_name);
    if destination.exists() {
        return Err(format!(
            "{} already exists; choose another install location",
            destination.display()
        ));
    }
    let probe = destination_dir.join(format!(".kairos-install-check-{}", std::process::id()));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
        }
        Err(error) => {
            return Err(format!(
                "the install location {} is not writable: {error}",
                destination_dir.display()
            ));
        }
    }
    Ok(destination)
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err(String::from("installation cancelled"))
    } else {
        Ok(())
    }
}

fn send_stage(
    sender: &Sender<ExternalLaunchersAction>,
    app_id: &'static str,
    generation: u64,
    phase: InstallPhase,
) -> Result<(), String> {
    sender
        .send(ExternalLaunchersAction::InstallStageChanged {
            app_id,
            generation,
            phase,
        })
        .map_err(|_| String::from("installation cancelled"))
}

fn send_progress(
    sender: &Sender<ExternalLaunchersAction>,
    app_id: &'static str,
    generation: u64,
    downloaded: u64,
    total: Option<u64>,
) -> Result<(), String> {
    sender
        .send(ExternalLaunchersAction::InstallProgress {
            app_id,
            generation,
            downloaded,
            total,
        })
        .map_err(|_| String::from("installation cancelled"))
}

/// Stream one response to `path`, reporting throttled progress. Returns the
/// number of bytes written. The caller verifies the digest after the stream
/// closes, so a dropped connection is never accepted as a complete download.
fn download(
    release: &InstallRelease,
    path: &Path,
    cancel: &AtomicBool,
    sender: &Sender<ExternalLaunchersAction>,
    app_id: &'static str,
    generation: u64,
) -> Result<u64, String> {
    let mut response = download_agent()
        .get(&release.download_url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("download failed for {}: {error}", release.download_url))?;
    let total = response_length(&response).or(release.size);
    let mut reader = response.body_mut().as_reader();
    let scratch =
        File::create(path).map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    let mut file = std::io::BufWriter::new(scratch);
    let mut downloaded: u64 = 0;
    let mut last_report = Instant::now();
    let mut buffer = vec![0_u8; 64 * 1024];

    send_progress(sender, app_id, generation, 0, total)?;
    loop {
        check_cancelled(cancel)?;
        let read = reader
            .read(&mut buffer)
            .map_err(|error| format!("download interrupted: {error}"))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])
            .map_err(|error| format!("cannot write the downloaded image: {error}"))?;
        downloaded += read as u64;
        if last_report.elapsed() >= PROGRESS_INTERVAL {
            last_report = Instant::now();
            send_progress(sender, app_id, generation, downloaded, total)?;
        }
    }
    file.flush()
        .map_err(|error| format!("cannot finish the downloaded image: {error}"))?;
    send_progress(sender, app_id, generation, downloaded, total)?;
    Ok(downloaded)
}

/// The SHA-256 of a downloaded image, read from disk after its stream closed.
pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(not(target_os = "windows"))]
fn find_expected_app(mount_point: &Path, app: &InstallableApp) -> Result<PathBuf, String> {
    let expected = mount_point.join(app.bundle_name);
    if expected.is_dir() {
        return Ok(expected);
    }
    let mut found = Vec::new();
    if let Ok(entries) = fs::read_dir(mount_point) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().ends_with(".app") {
                found.push(name);
            }
        }
    }
    Err(format!(
        "the downloaded disk image does not contain {} (found: {})",
        app.bundle_name,
        if found.is_empty() {
            String::from("no application bundle")
        } else {
            found.join(", ")
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_release_url_maps_to_its_expanded_assets_page() {
        assert_eq!(
            github_expanded_assets_url(
                "https://github.com/zed-industries/zed/releases/download/v1.33.0/Zed-aarch64.dmg"
            )
            .as_deref(),
            Some("https://github.com/zed-industries/zed/releases/expanded_assets/v1.33.0")
        );
        assert!(github_expanded_assets_url("https://example.com/a.dmg").is_none());
        assert!(github_expanded_assets_url("http://github.com/zed/x").is_none());
    }

    #[test]
    fn the_digest_is_taken_from_the_asset_labelled_button() {
        let html = r#"
          <clipboard-copy aria-label="Copy to clipboard digest for Zed-other.dmg" value="sha256:0000000000000000000000000000000000000000000000000000000000000000">
          <clipboard-copy aria-label="Copy to clipboard digest for Zed-aarch64.dmg" value="sha256:5D80497D046A802B9B9F418A35A3FF6FF31CCB691BCBBA4328A8F0168E626938">
        "#;
        assert_eq!(
            github_digest_from_html(html, "Zed-aarch64.dmg").as_deref(),
            Some("5d80497d046a802b9b9f418a35a3ff6ff31ccb691bcbba4328a8f0168e626938")
        );
        assert!(github_digest_from_html(html, "Zed-missing.dmg").is_none());
    }

    #[test]
    fn a_version_is_read_after_the_official_page_marker() {
        let page =
            r#"<p>Current version: <span class="x">4.0.2</span> | <a href="/changelog/4.0.2/">"#;
        assert_eq!(
            version_after(page, "Current version:").as_deref(),
            Some("4.0.2")
        );
        let page = "<h1 class=x>Download Krita 5.3.5</h1>";
        assert_eq!(
            version_after(page, "Download Krita ").as_deref(),
            Some("5.3.5")
        );
        assert!(version_after("no version", "Current version:").is_none());
    }

    #[test]
    fn a_digest_must_be_a_complete_sha256() {
        assert!(valid_sha256(&"a".repeat(64)));
        assert!(!valid_sha256(&"a".repeat(63)));
        assert!(!valid_sha256(&"z".repeat(64)));
        assert_eq!(
            parse_sha256_line(&format!("{}  krita.dmg\n", "A".repeat(64))).as_deref(),
            Some("a".repeat(64).as_str())
        );
    }

    #[test]
    fn checksums_and_sizes_match_only_the_exact_asset() {
        let table = format!(
            "audacity-macOS-4.0.2-arm64.dmg 50030766 {}\nother.dmg 1 {}\n",
            "a".repeat(64),
            "b".repeat(64)
        );
        assert_eq!(
            checksum_line_for(&table, "audacity-macOS-4.0.2-arm64.dmg"),
            Some(("a".repeat(64), Some(50_030_766)))
        );
        assert!(checksum_line_for(&table, "macOS").is_none());
        assert!(checksum_line_for("missing 1 x", "missing").is_none());
    }

    #[test]
    fn the_newest_blender_style_version_wins_numerically() {
        assert!(version_key("5.3.1") > version_key("5.2.6"));
        assert!(version_key("4.10.0") > version_key("4.9.9"));
    }

    #[test]
    fn a_destination_with_an_existing_bundle_is_refused_before_download() {
        let dir = tempfile::tempdir().expect("temp");
        let app = kairos_editor_core::external_launchers::installable_app("zed").expect("zed");
        let destination = installable_path(app, dir.path());
        #[cfg(target_os = "windows")]
        {
            fs::create_dir_all(destination.parent().expect("the app folder"))
                .expect("create the app folder");
            fs::write(&destination, b"existing").expect("existing executable");
        }
        #[cfg(not(target_os = "windows"))]
        fs::create_dir(&destination).expect("existing bundle");
        #[cfg(target_os = "windows")]
        let error = validate_windows_destination(app, dir.path()).expect_err("must not overwrite");
        #[cfg(not(target_os = "windows"))]
        let error = validate_destination(app, dir.path()).expect_err("must not overwrite");
        assert!(error.contains("already exists"), "{error}");
    }

    /// Choosing a folder gives the app its own folder inside it, and the
    /// installer's directory switch targets that nested folder.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_chosen_folder_gets_the_apps_own_folder_in_every_installer_switch() {
        let chosen = Path::new(r"D:\Apps");
        let log = Path::new(r"C:\Temp dir\installer.log");

        let audacity =
            kairos_editor_core::external_launchers::installable_app("audacity").expect("audacity");
        let install_root = installable_root(audacity, chosen);
        assert_eq!(install_root, chosen.join("Audacity 4"));
        let (kind, parameters) = windows_installer_arguments(
            "audacity",
            Path::new(r"C:\Temp dir\audacity-win-4.0.2-x86_64.msi"),
            &install_root,
            log,
        )
        .unwrap();
        assert_eq!(kind, WindowsInstaller::Msi);
        assert!(
            parameters.contains(r#"INSTALL_ROOT="D:\Apps\Audacity 4""#),
            "{parameters}"
        );
        assert_eq!(
            installable_path(audacity, chosen),
            chosen.join("Audacity 4").join(r"bin\Audacity4.exe")
        );

        let zed = kairos_editor_core::external_launchers::installable_app("zed").expect("zed");
        let (_, parameters) = windows_installer_arguments(
            "zed",
            Path::new(r"C:\Temp dir\Zed-x86_64.exe"),
            &installable_root(zed, chosen),
            log,
        )
        .unwrap();
        assert_eq!(
            parameters,
            r"/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /DIR=D:\Apps\Zed"
        );

        let krita =
            kairos_editor_core::external_launchers::installable_app("krita").expect("krita");
        let (_, parameters) = windows_installer_arguments(
            "krita",
            Path::new(r"C:\Temp dir\krita-x64-5.3.5-setup.exe"),
            &installable_root(krita, chosen),
            log,
        )
        .unwrap();
        assert_eq!(parameters, r"/S /D=D:\Apps\Krita (x64)");
    }

    #[test]
    fn the_sha256_of_a_file_matches_its_bytes() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("one");
        fs::write(&path, b"abc").expect("write");
        assert_eq!(
            sha256_file(&path).expect("digest"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    fn blender_build(
        platform: &str,
        architecture: &str,
        version: &str,
        file_name: &str,
        file_extension: &str,
    ) -> BlenderBuild {
        BlenderBuild {
            url: format!("https://cdn.builder.blender.org/download/daily/{file_name}"),
            app: String::from("Blender"),
            version: version.to_owned(),
            risk_id: String::from("stable"),
            platform: platform.to_owned(),
            architecture: architecture.to_owned(),
            file_name: file_name.to_owned(),
            file_size: 100,
            file_extension: file_extension.to_owned(),
            checksum: "A".repeat(64),
            release_cycle: String::from("stable"),
        }
    }

    #[test]
    fn windows_installers_pick_the_vendors_own_engine_and_silent_switches() {
        assert_eq!(windows_installer("zed").unwrap(), WindowsInstaller::Inno);
        assert_eq!(windows_installer("blender").unwrap(), WindowsInstaller::Msi);
        assert_eq!(
            windows_installer("audacity").unwrap(),
            WindowsInstaller::Msi
        );
        assert_eq!(windows_installer("krita").unwrap(), WindowsInstaller::Nsis);
        assert!(windows_installer("not-in-catalog").is_err());

        let log = Path::new(r"C:\Temp dir\installer.log");
        let (kind, zed) = windows_installer_arguments(
            "zed",
            Path::new(r"C:\Temp dir\Zed-x86_64.exe"),
            Path::new(r"C:\Users\Test User\AppData\Local\Programs\Zed"),
            log,
        )
        .unwrap();
        assert_eq!(kind, WindowsInstaller::Inno);
        assert_eq!(
            zed,
            r#"/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /DIR="C:\Users\Test User\AppData\Local\Programs\Zed""#
        );

        let (kind, blender) = windows_installer_arguments(
            "blender",
            Path::new(r"C:\Temp dir\blender-5.3.1-windows-x64.msi"),
            Path::new(r"C:\Program Files\Blender Foundation\Blender"),
            log,
        )
        .unwrap();
        assert_eq!(kind, WindowsInstaller::Msi);
        assert_eq!(
            blender,
            r#"/i "C:\Temp dir\blender-5.3.1-windows-x64.msi" /qn /norestart /L*v "C:\Temp dir\installer.log" INSTALL_ROOT="C:\Program Files\Blender Foundation\Blender""#
        );

        let (kind, audacity) = windows_installer_arguments(
            "audacity",
            Path::new(r"C:\Users\Test User\AppData\Local\Temp\kairos-install-1\audacity-win-4.0.2-x86_64.msi"),
            Path::new(r"C:\Program Files\Audacity 4"),
            log,
        )
        .unwrap();
        assert_eq!(kind, WindowsInstaller::Msi);
        assert!(
            audacity.contains("INSTALL_ROOT=\"C:\\Program Files\\Audacity 4\""),
            "{audacity}"
        );

        // NSIS takes everything after `/D=` literally: unquoted, even with
        // spaces, and the switch must be the final argument.
        let (kind, krita) = windows_installer_arguments(
            "krita",
            Path::new(r"C:\Users\Test User\AppData\Local\Temp\krita-x64-5.3.5-setup.exe"),
            Path::new(r"C:\Program Files\Krita (x64)"),
            log,
        )
        .unwrap();
        assert_eq!(kind, WindowsInstaller::Nsis);
        assert_eq!(krita, r"/S /D=C:\Program Files\Krita (x64)");

        let (_, trailing) = windows_installer_arguments(
            "krita",
            Path::new(r"C:\setup.exe"),
            Path::new(r"D:\Apps\Krita\\"),
            log,
        )
        .unwrap();
        assert_eq!(trailing, r"/S /D=D:\Apps\Krita");
    }

    #[test]
    fn windows_arguments_quote_spaces_and_trailing_backslashes() {
        assert_eq!(quote_windows_arg("plain"), "plain");
        assert_eq!(
            quote_windows_arg(r"C:\Program Files\App"),
            r#""C:\Program Files\App""#
        );
        assert_eq!(
            quote_windows_arg(r"C:\Program Files\App\"),
            r#""C:\Program Files\App\\""#
        );
    }

    #[test]
    fn windows_installer_file_names_come_from_official_urls_only() {
        assert_eq!(
            download_file_name("https://example.com/releases/App-1.2.3-x64.msi").unwrap(),
            "App-1.2.3-x64.msi"
        );
        assert!(download_file_name("https://example.com/releases/").is_err());
        assert!(download_file_name("https://example.com/App.msi?token=x").is_err());
        assert!(download_file_name("https://example.com/..").is_err());
    }

    #[test]
    fn blender_build_selection_prefers_the_official_windows_x64_msi() {
        let builds = vec![
            blender_build(
                "windows",
                "amd64",
                "5.3.1",
                "blender-5.3.1-stable-windows.amd64-release.msi",
                "msi",
            ),
            blender_build(
                "windows",
                "x64",
                "5.3.1",
                "blender-5.3.1-stable-windows.x64-release.msi",
                "msi",
            ),
            blender_build(
                "windows",
                "arm64",
                "5.9.0",
                "blender-5.9.0-stable-windows.arm64-release.msi",
                "msi",
            ),
            blender_build(
                "windows",
                "x64",
                "5.10.0",
                "blender-5.10.0-stable-windows.x64-release.zip",
                "zip",
            ),
            blender_build(
                "darwin",
                "x86_64",
                "5.11.0",
                "blender-5.11.0-stable-macos-x64.dmg",
                "dmg",
            ),
        ];
        let picked =
            pick_blender_build(builds, "windows", &["amd64", "x64"], "msi", "-windows.x64")
                .expect("a Windows x64 MSI");
        assert_eq!(picked.version, "5.3.1");
        assert!(
            picked.file_name.contains("-windows.x64"),
            "{}",
            picked.file_name
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_asset_names_follow_each_vendors_windows_spelling() {
        assert_eq!(
            krita_filename("5.3.5").unwrap(),
            "krita-x64-5.3.5-setup.exe"
        );
        assert_eq!(
            audacity_filename("4.0.2").unwrap(),
            format!(
                "audacity-win-4.0.2-{}.msi",
                if cfg!(target_arch = "aarch64") {
                    "arm64"
                } else {
                    "x86_64"
                }
            )
        );
        let (platform, architectures, extension, preferred) = blender_target().unwrap();
        assert_eq!(platform, "windows");
        assert_eq!(extension, "msi");
        if cfg!(target_arch = "x86_64") {
            assert!(architectures.contains(&"x64"));
            assert_eq!(preferred, "-windows.x64");
        }
    }
}

#[cfg(test)]
mod live_network_checks {
    use super::*;

    #[test]
    #[ignore = "queries the four official release endpoints"]
    fn resolve_each_official_release() {
        for app in ["zed", "blender", "krita", "audacity"] {
            let release = resolve_release(app).expect("official release should resolve");
            println!("{app}: {release:?}");
        }
    }
}

#[cfg(test)]
mod live_install_smoke {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;

    #[test]
    #[ignore = "downloads one official release and installs it into a temp folder; set KAIROS_LIVE_INSTALL_APP"]
    fn downloads_verifies_and_installs_official_app() {
        let app_id =
            std::env::var("KAIROS_LIVE_INSTALL_APP").unwrap_or_else(|_| String::from("audacity"));
        let app = kairos_editor_core::external_launchers::installable_app(&app_id).unwrap();
        let release = resolve_release(&app_id).unwrap();
        let destination = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let (sender, receiver) = mpsc::channel();
        run(
            app,
            app.id,
            1,
            &release,
            destination.path(),
            &cancel,
            &sender,
        );
        let actions: Vec<_> = receiver.try_iter().collect();
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, ExternalLaunchersAction::InstallSucceeded { .. })),
            "terminal actions: {actions:?}"
        );
        assert!(
            installable_path(app, destination.path()).exists(),
            "{}",
            installable_path(app, destination.path()).display()
        );
    }
}
