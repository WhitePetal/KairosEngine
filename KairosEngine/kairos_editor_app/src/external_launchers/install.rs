//! Downloading and installing the four catalog apps from their official release
//! sources (macOS v1).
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
//! Only macOS has a real resolver/installer in this milestone. The shared model
//! still lists the catalog entries on other platforms, but their button is
//! disabled by `install_supported()`.

#![cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use kairos_editor_core::external_launchers::{
    ExternalLaunchersAction, InstallPhase, InstallRelease, InstallableApp,
};
use sha2::{Digest, Sha256};

const USER_AGENT: &str = concat!("KairosEditor/", env!("CARGO_PKG_VERSION"));
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Official release lookup
// ---------------------------------------------------------------------------

/// Ask the current platform's vendor metadata for the newest stable release
/// that has a macOS asset for this CPU architecture.
pub(crate) fn resolve_release(app_id: &str) -> Result<InstallRelease, String> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app_id;
        Err(String::from(
            "official installers are available for macOS only in this build",
        ))
    }
    #[cfg(target_os = "macos")]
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
        .build()
}

#[cfg(not(target_os = "windows"))]
fn tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .build()
}

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
fn macos_arch() -> Result<&'static str, String> {
    match std::env::consts::ARCH {
        "aarch64" => Ok("aarch64"),
        "x86_64" => Ok("x86_64"),
        other => Err(format!("no official macOS build is available for {other}")),
    }
}

#[cfg(target_os = "macos")]
fn blender_arch() -> Result<&'static str, String> {
    match std::env::consts::ARCH {
        "aarch64" => Ok("arm64"),
        "x86_64" => Ok("x86_64"),
        other => Err(format!("no official macOS build is available for {other}")),
    }
}

#[cfg(target_os = "macos")]
fn audacity_arch() -> Result<&'static str, String> {
    match std::env::consts::ARCH {
        "aarch64" => Ok("arm64"),
        "x86_64" => Ok("x86_64"),
        other => Err(format!("no official macOS build is available for {other}")),
    }
}

#[cfg(target_os = "macos")]
fn zed_release() -> Result<InstallRelease, String> {
    #[derive(serde::Deserialize)]
    struct Latest {
        version: String,
        url: String,
    }

    let arch = macos_arch()?;
    let endpoint = format!(
        "https://cloud.zed.dev/releases/stable/latest/asset?asset=zed&os=macos&arch={arch}"
    );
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

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
fn blender_release() -> Result<InstallRelease, String> {
    #[derive(serde::Deserialize)]
    struct Build {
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

    let arch = blender_arch()?;
    let body = get_text("https://builder.blender.org/download/daily/?format=json&v=2")?;
    let builds: Vec<Build> = serde_json::from_str(&body)
        .map_err(|error| format!("Blender's build response was not valid JSON: {error}"))?;
    let mut matching: Vec<Build> = builds
        .into_iter()
        .filter(|build| {
            build.app == "Blender"
                && build.platform == "darwin"
                && build.architecture == arch
                && build.release_cycle == "stable"
                && build.risk_id == "stable"
                && build.file_extension == "dmg"
                && build.url.starts_with("https://cdn.builder.blender.org/")
        })
        .collect();
    matching.sort_by(|left, right| {
        version_key(&right.version)
            .cmp(&version_key(&left.version))
            .then_with(|| {
                // The official download page uses the `-macos.` asset; prefer
                // that spelling when the API has both macOS variants.
                right
                    .file_name
                    .contains("-macos.")
                    .cmp(&left.file_name.contains("-macos."))
            })
    });
    let selected = matching
        .into_iter()
        .next()
        .ok_or_else(|| format!("no stable Blender macOS {arch} disk image was published"))?;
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

#[cfg(target_os = "macos")]
fn krita_release() -> Result<InstallRelease, String> {
    let arch = macos_arch()?;
    let _ = arch; // Krita's macOS image is not split by CPU architecture.
    let page = get_text("https://krita.org/en/download/")?;
    let version = version_after(&page, "Download Krita ").ok_or_else(|| {
        String::from("Krita's download page did not name its recommended release")
    })?;
    if !valid_version(&version) {
        return Err(format!("Krita returned an invalid version: {version:?}"));
    }
    let filename = format!("krita-{version}-signed.dmg");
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

#[cfg(target_os = "macos")]
fn audacity_release() -> Result<InstallRelease, String> {
    let arch = audacity_arch()?;
    let page = get_text("https://www.audacityteam.org/download/")?;
    let version = version_after(&page, "Current version:")
        .ok_or_else(|| String::from("Audacity's download page did not name its current version"))?;
    if !valid_version(&version) {
        return Err(format!("Audacity returned an invalid version: {version:?}"));
    }
    let filename = format!("audacity-macOS-{version}-{arch}.dmg");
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

#[cfg(target_os = "macos")]
fn version_after(page: &str, marker: &str) -> Option<String> {
    let after = &page[page.find(marker)? + marker.len()..];
    let start = after.find(|character: char| character.is_ascii_digit())?;
    let version: String = after[start..]
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    (!version.is_empty()).then_some(version)
}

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
    verify_code_signature(&source)?;
    check_cancelled(cancel)?;

    send_stage(sender, app_id, generation, InstallPhase::Installing)?;
    copy_bundle(&source, &destination)?;
    drop(mounted);

    if !destination.is_dir() {
        return Err(format!(
            "the application bundle was not created at {}",
            destination.display()
        ));
    }
    Ok(())
}

/// Validate before spending bandwidth: an existing directory, a writable
/// destination, and no pre-existing bundle we would overwrite.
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

/// A read-only disk image mounted at a scratch subdirectory. Dropping it
/// detaches even when a later validation step returns early.
struct MountedImage {
    mount_point: PathBuf,
    attached: bool,
}

impl MountedImage {
    fn attach(image: &Path, scratch: &Path) -> Result<Self, String> {
        let mount_point = scratch.join("mount");
        fs::create_dir(&mount_point)
            .map_err(|error| format!("cannot create {}: {error}", mount_point.display()))?;
        let output = Command::new("/usr/bin/hdiutil")
            .arg("attach")
            .arg("-nobrowse")
            .arg("-readonly")
            .arg("-noautoopen")
            .arg("-mountpoint")
            .arg(&mount_point)
            .arg(image)
            .output()
            .map_err(|error| format!("cannot mount the downloaded image: {error}"))?;
        if !output.status.success() {
            let _ = fs::remove_dir(&mount_point);
            return Err(format!(
                "cannot mount the downloaded image: {}",
                short_command_error(&output)
            ));
        }
        Ok(Self {
            mount_point,
            attached: true,
        })
    }

    fn path(&self) -> &Path {
        &self.mount_point
    }
}

impl Drop for MountedImage {
    fn drop(&mut self) {
        if self.attached {
            let result = Command::new("/usr/bin/hdiutil")
                .arg("detach")
                .arg("-quiet")
                .arg(&self.mount_point)
                .status();
            if let Err(error) = result {
                kairos_log::warn!(
                    target: "kairos_editor",
                    "external installers: could not unmount {}: {error}",
                    self.mount_point.display()
                );
            }
            self.attached = false;
        }
    }
}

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

fn verify_code_signature(app: &Path) -> Result<(), String> {
    let output = Command::new("/usr/bin/codesign")
        .arg("--verify")
        .arg("--deep")
        .arg("--strict")
        .arg("--verbose=2")
        .arg(app)
        .output()
        .map_err(|error| format!("cannot run the code-signature check: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "the downloaded application failed code-signature verification: {}",
            short_command_error(&output)
        ));
    }

    // A valid signature alone does not prove Apple has accepted the build for
    // Gatekeeper (notarization). `spctl` is the OS's own assessment of that.
    let output = Command::new("/usr/sbin/spctl")
        .arg("--assess")
        .arg("--type")
        .arg("execute")
        .arg("--verbose=2")
        .arg(app)
        .output()
        .map_err(|error| format!("cannot run the Gatekeeper assessment: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "the downloaded application failed the Gatekeeper assessment: {}",
            short_command_error(&output)
        ));
    }
    Ok(())
}

fn copy_bundle(source: &Path, destination: &Path) -> Result<(), String> {
    let output = Command::new("/usr/bin/ditto")
        .arg(source)
        .arg(destination)
        .output()
        .map_err(|error| format!("cannot run the application copy: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let _ = fs::remove_dir_all(destination);
        Err(format!(
            "cannot copy the application to {}: {}",
            destination.display(),
            short_command_error(&output)
        ))
    }
}

fn short_command_error(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim();
    if message.is_empty() {
        format!("command exited with {}", output.status)
    } else {
        message.chars().take(1200).collect()
    }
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
        let destination = dir.path().join(app.bundle_name);
        fs::create_dir(&destination).expect("existing bundle");
        let error = validate_destination(app, dir.path()).expect_err("must not overwrite");
        assert!(error.contains("already exists"), "{error}");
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
            destination.path().join(app.bundle_name).is_dir(),
            "{}",
            app.bundle_name
        );
    }
}
