//! Finding the applications the editor can hand a file to (plan §7.2).
//!
//! Four groups are scanned in this priority order: **script editors**
//! ([`APPS`]: Cursor, VS Code, VS Code Insiders, Zed, Windsurf, IntelliJ IDEA,
//! Fleet, RustRover), **3D editors** ([`ART_APPS`]: Blender, 3ds Max, Maya),
//! **image editors** (Krita) and **audio editors** (Audacity). The script table
//! is **data** — one [`AppSpec`] per IDE with its per-platform locations. The
//! 3D editors install into versioned vendor folders, so their probes are built
//! per platform and only the id/label table is shared. Paths recorded by the
//! built-in installer are prepended by [`with_installed_paths`], so a custom
//! install folder survives a restart.
//! Wherever a program may be, the fixed locations come first: macOS application
//! bundles and the known Homebrew/local bin directories before `PATH`; Windows
//! `%LOCALAPPDATA%`/`%ProgramFiles%` locations, then the Uninstall registry's
//! `InstallLocation` (so installers that let the user pick another drive are
//! still found), before `PATH`+`PATHEXT`; Linux the freedesktop install
//! directories before `PATH`.
//!
//! Sniffing does **not** run `--version` or any other child process: it only
//! checks that a path exists and is executable (or is a macOS `.app` bundle).
//! That keeps it fast, silent on Windows and safe for GUI-only apps, and it is
//! why a GUI process with no shell `PATH` still finds a bundle — the fixed
//! locations come first.
//!
//! The scan runs on the `external-launchers-detect` worker thread (started by the
//! service); the pure functions here take their search paths as an argument so
//! the candidate order and the first-hit rule are testable against a temp
//! directory instead of the developer's machine.

use std::collections::BTreeMap;
#[cfg(test)]
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use kairos_editor_core::{
    DetectedApp, DetectedAppKind, LauncherProgram, LauncherSettings, LauncherTarget,
    MissingPrograms,
};

#[cfg(target_os = "windows")]
use kairos_editor_platform::external_apps::RegisteredApp;
#[cfg(all(test, target_os = "macos"))]
use kairos_editor_platform::external_apps::is_app_bundle;
pub(crate) use kairos_editor_platform::external_apps::{SearchPaths, is_program_path};

/// One place a candidate application may live.
#[derive(Clone, Debug)]
pub(crate) enum Probe {
    /// A fixed path (application bundle, installer location, known bin dir).
    Path(PathBuf),
    /// A bare command name looked up through [`SearchPaths`].
    Command(&'static str),
}

impl Probe {
    fn resolve(&self, search: &SearchPaths) -> Option<PathBuf> {
        match self {
            Self::Path(path) => is_program_path(path).then(|| path.clone()),
            Self::Command(name) => search.resolve_command(name),
        }
    }
}

/// One application the editor knows how to look for.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    /// Stable id ("cursor", "code", ...); the detection dedupe key.
    pub id: &'static str,
    pub label: &'static str,
    /// Which group the panel shows this application in.
    pub kind: DetectedAppKind,
    /// In lookup order; the first probe that resolves is the installed copy.
    pub probes: Vec<Probe>,
}

/// The installed applications, in candidate priority order.
pub(crate) fn detect(candidates: &[Candidate], search: &SearchPaths) -> Vec<DetectedApp> {
    let mut detected = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let Some(path) = candidate
            .probes
            .iter()
            .find_map(|probe| probe.resolve(search))
        else {
            continue;
        };
        detected.push(DetectedApp {
            id: candidate.id,
            label: candidate.label,
            kind: candidate.kind,
            program: LauncherProgram {
                label: String::from(candidate.label),
                path,
                args: Vec::new(),
            },
        });
    }
    detected
}

/// The applications this platform knows about, in priority order.
pub(crate) fn candidates() -> Vec<Candidate> {
    platform_candidates()
}

/// Prepend the locations of apps Kairos installed itself. A custom folder is
/// therefore found again after a restart, before any vendor default path.
pub(crate) fn with_installed_paths(
    mut candidates: Vec<Candidate>,
    installed: &BTreeMap<String, PathBuf>,
) -> Vec<Candidate> {
    for candidate in &mut candidates {
        if let Some(path) = installed.get(candidate.id) {
            candidate.probes.insert(0, Probe::Path(path.clone()));
        }
    }
    candidates
}

/// Child directories of `root` whose name starts with `prefix`, newest version
/// first.
///
/// The 3D editors install into one directory per release (`maya2025`,
/// `Blender 4.5`, `3ds Max 2026`), so the newest install is the first probe.
/// Numeric components order the names, which keeps "4.10" newer than "4.9".
fn versioned_child_dirs(root: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let prefix = prefix.to_ascii_lowercase();
    let mut found: Vec<(Vec<u32>, String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.to_ascii_lowercase().starts_with(&prefix) {
                return None;
            }
            let path = entry.path();
            path.is_dir().then(|| (version_numbers(&name), name, path))
        })
        .collect();
    found.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    found.into_iter().map(|(_, _, path)| path).collect()
}

fn version_numbers(name: &str) -> Vec<u32> {
    name.split(|character: char| !character.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect()
}

// ---------------------------------------------------------------------------
// The candidate table (data)
// ---------------------------------------------------------------------------

/// One IDE: the bundle name macOS installs, the CLI command name, and the
/// platform-specific fixed locations. The order of [`APPS`] is the sniffing
/// priority (plan §7.2).
struct AppSpec {
    id: &'static str,
    label: &'static str,
    /// macOS `.app` directory names (Toolbox installs product-specific names).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    bundles: &'static [&'static str],
    /// Command name for the bin dirs and `PATH`.
    cli: &'static str,
    /// Fixed locations relative to `/usr/bin`, `/usr/local/bin`, `/snap/bin`
    /// and `/opt` on Linux (empty for a plain `<root>/<cli>`).
    #[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
    linux_paths: &'static [&'static str],
    /// Fixed locations relative to `%LOCALAPPDATA%` on Windows.
    #[cfg(target_os = "windows")]
    windows_local: &'static [&'static str],
    /// Fixed locations relative to `%ProgramFiles%` on Windows.
    #[cfg(target_os = "windows")]
    windows_program_files: &'static [&'static str],
}

const APPS: [AppSpec; 8] = [
    AppSpec {
        id: "cursor",
        label: "Cursor",
        bundles: &["Cursor.app"],
        cli: "cursor",
        linux_paths: &["Cursor/cursor"],
        #[cfg(target_os = "windows")]
        windows_local: &[r"Programs\cursor\Cursor.exe"],
        #[cfg(target_os = "windows")]
        windows_program_files: &[r"Cursor\Cursor.exe"],
    },
    AppSpec {
        id: "code",
        label: "VS Code",
        bundles: &["Visual Studio Code.app"],
        cli: "code",
        linux_paths: &["visual-studio-code/bin/code"],
        #[cfg(target_os = "windows")]
        windows_local: &[r"Programs\Microsoft VS Code\Code.exe"],
        #[cfg(target_os = "windows")]
        windows_program_files: &[r"Microsoft VS Code\Code.exe"],
    },
    AppSpec {
        id: "code-insiders",
        label: "VS Code Insiders",
        bundles: &["Visual Studio Code - Insiders.app"],
        cli: "code-insiders",
        linux_paths: &["visual-studio-code-insiders/bin/code-insiders"],
        #[cfg(target_os = "windows")]
        windows_local: &[r"Programs\Microsoft VS Code Insiders\Code - Insiders.exe"],
        #[cfg(target_os = "windows")]
        windows_program_files: &[r"Microsoft VS Code Insiders\Code - Insiders.exe"],
    },
    AppSpec {
        id: "zed",
        label: "Zed",
        bundles: &["Zed.app", "Zed Preview.app"],
        cli: "zed",
        linux_paths: &["zed/zed"],
        #[cfg(target_os = "windows")]
        windows_local: &[r"Programs\Zed\Zed.exe"],
        #[cfg(target_os = "windows")]
        windows_program_files: &[r"Zed\Zed.exe"],
    },
    AppSpec {
        id: "windsurf",
        label: "Windsurf",
        bundles: &["Windsurf.app"],
        cli: "windsurf",
        linux_paths: &["windsurf/windsurf"],
        #[cfg(target_os = "windows")]
        windows_local: &[r"Programs\Windsurf\Windsurf.exe"],
        #[cfg(target_os = "windows")]
        windows_program_files: &[r"Windsurf\Windsurf.exe"],
    },
    AppSpec {
        id: "intellij-idea",
        label: "IntelliJ IDEA",
        bundles: &[
            "IntelliJ IDEA.app",
            "IntelliJ IDEA Ultimate.app",
            "IntelliJ IDEA Community Edition.app",
        ],
        cli: "idea",
        linux_paths: &["idea/bin/idea.sh"],
        #[cfg(target_os = "windows")]
        windows_local: &[r"JetBrains\Toolbox\scripts\idea.cmd"],
        #[cfg(target_os = "windows")]
        windows_program_files: &[r"JetBrains\IntelliJ IDEA\bin\idea64.exe"],
    },
    AppSpec {
        id: "fleet",
        label: "Fleet",
        bundles: &["Fleet.app"],
        cli: "fleet",
        linux_paths: &["fleet/bin/fleet"],
        #[cfg(target_os = "windows")]
        windows_local: &[r"JetBrains\Toolbox\scripts\fleet.cmd"],
        #[cfg(target_os = "windows")]
        windows_program_files: &[r"JetBrains\Fleet\bin\fleet64.exe"],
    },
    AppSpec {
        id: "rustrover",
        label: "RustRover",
        bundles: &["RustRover.app"],
        cli: "rustrover",
        linux_paths: &["rustrover/bin/rustrover.sh"],
        #[cfg(target_os = "windows")]
        windows_local: &[r"JetBrains\Toolbox\scripts\rustrover.cmd"],
        #[cfg(target_os = "windows")]
        windows_program_files: &[r"JetBrains\RustRover\bin\rustrover64.exe"],
    },
];

/// One 3D content editor: only the stable id and the display name are shared
/// data. Install locations are versioned and vendor-specific, so the probes
/// are built in the platform sections below.
struct ArtAppSpec {
    id: &'static str,
    label: &'static str,
}

/// The 3D content editors, in priority order. An application this platform
/// cannot install simply gets no probes there; the candidate stays in the
/// table so the order is identical on every platform.
const ART_APPS: [ArtAppSpec; 3] = [
    ArtAppSpec {
        id: "blender",
        label: "Blender",
    },
    ArtAppSpec {
        id: "3dsmax",
        label: "3ds Max",
    },
    ArtAppSpec {
        id: "maya",
        label: "Autodesk Maya",
    },
];

/// The ids in priority order, fixed by the plan and independent of platform
/// data: a test pins this so reordering the table is a deliberate change.
#[cfg(test)]
const EXPECTED_ORDER: [&str; 13] = [
    "cursor",
    "code",
    "code-insiders",
    "zed",
    "windsurf",
    "intellij-idea",
    "fleet",
    "rustrover",
    "blender",
    "3dsmax",
    "maya",
    "krita",
    "audacity",
];

// --- macOS ---------------------------------------------------------------

/// macOS first: a GUI app has no shell `PATH` (launchd only supplies the system
/// binaries), so the fixed bundle locations and the well-known bin directories
/// are probed before `PATH`.
#[cfg(target_os = "macos")]
fn platform_candidates() -> Vec<Candidate> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut bundle_roots = vec![PathBuf::from("/Applications")];
    let mut bin_dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(home) = &home {
        bundle_roots.push(home.join("Applications"));
        bin_dirs.push(home.join(".local/bin"));
        bin_dirs.push(home.join(".cargo/bin"));
        // JetBrains Toolbox installs its command-line launchers here instead of
        // a PATH directory; a GUI process has no shell PATH to find them.
        bin_dirs.push(home.join("Library/Application Support/JetBrains/Toolbox/scripts"));
    }
    let mut candidates: Vec<Candidate> = APPS
        .iter()
        .map(|app| Candidate {
            id: app.id,
            label: app.label,
            kind: DetectedAppKind::ScriptEditor,
            probes: bundle_roots
                .iter()
                .flat_map(|root| {
                    app.bundles
                        .iter()
                        .map(move |bundle| Probe::Path(root.join(bundle)))
                })
                .chain(bin_dirs.iter().map(|dir| Probe::Path(dir.join(app.cli))))
                .chain(std::iter::once(Probe::Command(app.cli)))
                .collect(),
        })
        .collect();
    candidates.extend(art_candidates(&bundle_roots, &bin_dirs));
    candidates.extend(media_candidates(&bundle_roots, &bin_dirs));
    candidates
}

/// macOS 3D editors live in `/Applications` (or `~/Applications`) or in
/// versioned Autodesk folders below them. Maya and Blender also ship a CLI
/// launcher; the fixed bin directories come before `PATH` for the same reason
/// the script editors do.
#[cfg(target_os = "macos")]
fn art_candidates(bundle_roots: &[PathBuf], bin_dirs: &[PathBuf]) -> Vec<Candidate> {
    ART_APPS
        .iter()
        .map(|app| Candidate {
            id: app.id,
            label: app.label,
            kind: DetectedAppKind::ArtEditor,
            probes: match app.id {
                "blender" => {
                    let mut probes: Vec<Probe> = bundle_roots
                        .iter()
                        .map(|root| Probe::Path(root.join("Blender.app")))
                        .collect();
                    probes.extend(bin_dirs.iter().map(|dir| Probe::Path(dir.join("blender"))));
                    probes.push(Probe::Command("blender"));
                    probes
                }
                "maya" => {
                    let mut probes = Vec::new();
                    for root in bundle_roots {
                        probes.push(Probe::Path(root.join("Maya.app")));
                        let autodesk = root.join("Autodesk");
                        probes.push(Probe::Path(autodesk.join("Maya.app")));
                        for install in versioned_child_dirs(&autodesk, "maya") {
                            probes.push(Probe::Path(install.join("Maya.app")));
                        }
                    }
                    probes.extend(bin_dirs.iter().map(|dir| Probe::Path(dir.join("maya"))));
                    probes.push(Probe::Command("maya"));
                    probes
                }
                // 3ds Max has no macOS build.
                _ => Vec::new(),
            },
        })
        .collect()
}

/// macOS image and audio editors. Both ship a normally named app bundle; the
/// lowercase Krita spelling is also probed because that is the bundle name in
/// the official disk image.
#[cfg(target_os = "macos")]
fn media_candidates(bundle_roots: &[PathBuf], bin_dirs: &[PathBuf]) -> Vec<Candidate> {
    let krita_bundles = ["krita.app", "Krita.app"];
    let krita_probes = bundle_roots
        .iter()
        .flat_map(|root| {
            krita_bundles
                .iter()
                .map(move |bundle| Probe::Path(root.join(bundle)))
        })
        .chain(bin_dirs.iter().map(|dir| Probe::Path(dir.join("krita"))))
        .chain(std::iter::once(Probe::Command("krita")))
        .collect();
    let audacity_probes = bundle_roots
        .iter()
        .flat_map(|root| {
            ["Audacity 4.app", "Audacity.app", "audacity.app"]
                .iter()
                .map(move |bundle| Probe::Path(root.join(bundle)))
        })
        .chain(bin_dirs.iter().map(|dir| Probe::Path(dir.join("audacity"))))
        .chain(std::iter::once(Probe::Command("audacity")))
        .collect();
    vec![
        Candidate {
            id: "krita",
            label: "Krita",
            kind: DetectedAppKind::ImageEditor,
            probes: krita_probes,
        },
        Candidate {
            id: "audacity",
            label: "Audacity",
            kind: DetectedAppKind::AudioEditor,
            probes: audacity_probes,
        },
    ]
}

// --- Windows -------------------------------------------------------------

/// Windows fixed install locations first (Toolbox scripts are under
/// `%LOCALAPPDATA%`), then the install locations recorded by the Uninstall
/// registry entries (programs installed on another drive or a custom folder),
/// then `PATH` with `PATHEXT` through [`SearchPaths`]. No `%USERNAME%`-templated
/// strings: the environment variables are the inputs.
#[cfg(target_os = "windows")]
fn platform_candidates() -> Vec<Candidate> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let registered = kairos_editor_platform::external_apps::registered_apps();
    platform_candidates_with(local.as_deref(), program_files.as_deref(), &registered)
}

/// Build the Windows table from explicit environment roots and registered
/// install locations, so tests can supply a fixture instead of reading this
/// machine's registry.
#[cfg(target_os = "windows")]
fn platform_candidates_with(
    local: Option<&Path>,
    program_files: Option<&Path>,
    registered: &[RegisteredApp],
) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = APPS
        .iter()
        .map(|app| {
            let mut probes = Vec::new();
            if let Some(base) = local {
                probes.extend(
                    app.windows_local
                        .iter()
                        .map(|rel| Probe::Path(base.join(rel))),
                );
            }
            if let Some(base) = program_files {
                probes.extend(
                    app.windows_program_files
                        .iter()
                        .map(|rel| Probe::Path(base.join(rel))),
                );
            }
            probes.extend(registry_probes(app.id, registered));
            probes.push(Probe::Command(app.cli));
            Candidate {
                id: app.id,
                label: app.label,
                kind: DetectedAppKind::ScriptEditor,
                probes,
            }
        })
        .collect();
    candidates.extend(art_candidates(local, program_files, registered));
    candidates.extend(media_candidates(local, program_files, registered));
    candidates
}

/// Windows 3D editors install below `%ProgramFiles%` in versioned folders:
/// `Blender Foundation\Blender <version>\blender.exe`,
/// `Autodesk\3ds Max <year>\3dsmax.exe` and
/// `Autodesk\Maya<year>\bin\maya.exe`. A vendor installer that went elsewhere
/// (another drive, a custom folder) is recognised by its Uninstall entry.
#[cfg(target_os = "windows")]
fn art_candidates(
    local: Option<&Path>,
    program_files: Option<&Path>,
    registered: &[RegisteredApp],
) -> Vec<Candidate> {
    let _ = local;
    let program_files = program_files.unwrap_or_else(|| Path::new(""));
    ART_APPS
        .iter()
        .map(|app| {
            let mut probes = Vec::new();
            match app.id {
                "blender" => {
                    for install in
                        versioned_child_dirs(&program_files.join("Blender Foundation"), "Blender")
                    {
                        probes.push(Probe::Path(install.join("blender.exe")));
                    }
                    // Kairos' own Windows installer uses this version-neutral
                    // folder as its default INSTALL_ROOT.
                    probes.push(Probe::Path(
                        program_files
                            .join("Blender Foundation")
                            .join("Blender")
                            .join("blender.exe"),
                    ));
                    probes.extend(registry_probes(app.id, registered));
                    probes.push(Probe::Command("blender"));
                }
                "3dsmax" => {
                    for install in versioned_child_dirs(&program_files.join("Autodesk"), "3ds Max")
                    {
                        probes.push(Probe::Path(install.join("3dsmax.exe")));
                    }
                    probes.extend(registry_probes(app.id, registered));
                    probes.push(Probe::Command("3dsmax"));
                }
                "maya" => {
                    for install in versioned_child_dirs(&program_files.join("Autodesk"), "Maya") {
                        probes.push(Probe::Path(install.join("bin").join("maya.exe")));
                        probes.push(Probe::Path(install.join("bin").join("maya.bat")));
                    }
                    probes.extend(registry_probes(app.id, registered));
                    probes.push(Probe::Command("maya"));
                }
                _ => {}
            }
            Candidate {
                id: app.id,
                label: app.label,
                kind: DetectedAppKind::ArtEditor,
                probes,
            }
        })
        .collect()
}

/// Windows image and audio editors: fixed install folders first, then the
/// Uninstall registry entries, then PATH.
#[cfg(target_os = "windows")]
fn media_candidates(
    local: Option<&Path>,
    program_files: Option<&Path>,
    registered: &[RegisteredApp],
) -> Vec<Candidate> {
    fn join(base: Option<&Path>, relative: &str) -> Option<Probe> {
        base.map(|base| Probe::Path(base.join(relative)))
    }

    let mut krita: Vec<Probe> = Vec::new();
    for relative in [r"Krita (x64)\bin\krita.exe", r"Krita (x86)\bin\krita.exe"] {
        krita.extend(join(program_files, relative));
    }
    for relative in [
        r"Programs\Krita (x64)\bin\krita.exe",
        r"Programs\Krita\bin\krita.exe",
    ] {
        krita.extend(join(local, relative));
    }
    krita.extend(registry_probes("krita", registered));
    krita.push(Probe::Command("krita"));

    let mut audacity: Vec<Probe> = Vec::new();
    audacity.extend(join(program_files, r"Audacity\Audacity.exe"));
    audacity.extend(join(program_files, r"Audacity 4\bin\Audacity4.exe"));
    audacity.extend(join(local, r"Programs\Audacity\Audacity.exe"));
    audacity.extend(registry_probes("audacity", registered));
    audacity.push(Probe::Command("audacity"));

    vec![
        Candidate {
            id: "krita",
            label: "Krita",
            kind: DetectedAppKind::ImageEditor,
            probes: krita,
        },
        Candidate {
            id: "audacity",
            label: "Audacity",
            kind: DetectedAppKind::AudioEditor,
            probes: audacity,
        },
    ]
}

/// Probes for the install folders recorded by Windows' Uninstall registry
/// entries. `id` selects the executable names relative to `InstallLocation`.
/// Standalone installs rank before Steam-managed copies, and the newest
/// `DisplayVersion` first, so a machine with several Blender releases hands
/// files to the standalone/latest one rather than whichever key Windows
/// enumerates first.
#[cfg(target_os = "windows")]
fn registry_probes(id: &str, registered: &[RegisteredApp]) -> Vec<Probe> {
    let executables: &[&str] = match id {
        "cursor" => &[r"Cursor.exe"],
        "code" => &[r"Code.exe"],
        "code-insiders" => &[r"Code - Insiders.exe"],
        "zed" => &[r"Zed.exe"],
        "windsurf" => &[r"Windsurf.exe"],
        "intellij-idea" => &[r"bin\idea64.exe"],
        "fleet" => &[r"bin\fleet64.exe"],
        "rustrover" => &[r"bin\rustrover64.exe"],
        "blender" => &[r"blender.exe"],
        "3dsmax" => &[r"3dsmax.exe"],
        "maya" => &[r"bin\maya.exe"],
        "krita" => &[r"bin\krita.exe", r"krita.exe"],
        "audacity" => &[r"bin\Audacity4.exe", r"Audacity.exe", r"bin\Audacity.exe"],
        _ => return Vec::new(),
    };
    let mut matches: Vec<&RegisteredApp> = registered
        .iter()
        .filter(|app| registry_name_matches(id, &app.display_name))
        .collect();
    matches.sort_by(|left, right| {
        is_steam_managed(left)
            .cmp(&is_steam_managed(right))
            .then_with(|| registry_version(right).cmp(&registry_version(left)))
    });

    let mut probes = Vec::new();
    let mut seen: Vec<&Path> = Vec::new();
    for app in matches {
        let location = app.install_location.as_path();
        if seen.contains(&location) {
            continue;
        }
        seen.push(location);
        for executable in executables {
            probes.push(Probe::Path(location.join(executable)));
        }
    }
    probes
}

/// Whether a `DisplayName` in Apps & features belongs to candidate `id`.
/// Brand names are not localized by Windows; the suffix (version, edition,
/// "(User)") is what varies between installers.
#[cfg(target_os = "windows")]
fn registry_name_matches(id: &str, display_name: &str) -> bool {
    let name = display_name.trim().to_ascii_lowercase();
    match id {
        "cursor" => name == "cursor" || name.starts_with("cursor "),
        "code" => name.contains("visual studio code") && !name.contains("insiders"),
        "code-insiders" => name.contains("visual studio code") && name.contains("insiders"),
        "zed" => name == "zed" || name.starts_with("zed "),
        "windsurf" => name == "windsurf" || name.starts_with("windsurf "),
        "intellij-idea" => name.starts_with("intellij idea"),
        "fleet" => name == "fleet" || name.starts_with("fleet "),
        "rustrover" => name == "rustrover" || name.starts_with("rustrover "),
        "blender" => name == "blender" || name.starts_with("blender "),
        "3dsmax" => name.starts_with("3ds max") || name.starts_with("autodesk 3ds max"),
        "maya" => name.starts_with("autodesk maya") || name.starts_with("maya "),
        "krita" => name == "krita" || name.starts_with("krita "),
        "audacity" => name == "audacity" || name.starts_with("audacity "),
        _ => false,
    }
}

#[cfg(target_os = "windows")]
fn registry_version(app: &RegisteredApp) -> Vec<u32> {
    app.display_version
        .as_deref()
        .map(version_numbers)
        .unwrap_or_default()
}

/// Steam registers the games it manages under the same Uninstall key as the
/// vendor installer (`UninstallString` points at `steam.exe`, the install
/// folder lives under `steamapps`). Those copies are a fallback, not the
/// preferred Blender.
#[cfg(target_os = "windows")]
fn is_steam_managed(app: &RegisteredApp) -> bool {
    let uninstall = app
        .uninstall_string
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    uninstall.contains("steam.exe")
        || app.install_location.components().any(|component| {
            component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("steamapps")
        })
}

// --- Linux ---------------------------------------------------------------

/// Linux: the freedesktop install directories first, then `PATH`.
#[cfg(all(unix, not(target_os = "macos")))]
fn platform_candidates() -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = APPS
        .iter()
        .map(|app| {
            let mut probes = Vec::new();
            for root in ["/usr/bin", "/usr/local/bin", "/snap/bin"] {
                probes.push(Probe::Path(Path::new(root).join(app.cli)));
            }
            for relative in app.linux_paths {
                probes.push(Probe::Path(Path::new("/opt").join(relative)));
            }
            probes.push(Probe::Command(app.cli));
            Candidate {
                id: app.id,
                label: app.label,
                kind: DetectedAppKind::ScriptEditor,
                probes,
            }
        })
        .collect();
    candidates.extend(art_candidates());
    candidates.extend(media_candidates());
    candidates
}

/// Linux 3D editors: Blender from the distro packages, snap, Flatpak or the
/// `/opt` tarball; Maya from Autodesk's `/usr/autodesk` versioned installs.
/// 3ds Max has no Linux build.
#[cfg(all(unix, not(target_os = "macos")))]
fn art_candidates() -> Vec<Candidate> {
    ART_APPS
        .iter()
        .map(|app| {
            let mut probes = Vec::new();
            match app.id {
                "blender" => {
                    for root in ["/usr/bin", "/usr/local/bin", "/snap/bin"] {
                        probes.push(Probe::Path(Path::new(root).join("blender")));
                    }
                    probes.push(Probe::Path(PathBuf::from("/opt/blender/blender")));
                    probes.push(Probe::Path(PathBuf::from(
                        "/var/lib/flatpak/exports/bin/org.blender.Blender",
                    )));
                    probes.push(Probe::Command("blender"));
                }
                "maya" => {
                    for install in versioned_child_dirs(Path::new("/usr/autodesk"), "maya") {
                        probes.push(Probe::Path(install.join("bin").join("maya")));
                    }
                    probes.push(Probe::Command("maya"));
                }
                _ => {}
            }
            Candidate {
                id: app.id,
                label: app.label,
                kind: DetectedAppKind::ArtEditor,
                probes,
            }
        })
        .collect()
}

/// Linux image and audio editors from the distro, snap and Flatpak exports.
#[cfg(all(unix, not(target_os = "macos")))]
fn media_candidates() -> Vec<Candidate> {
    let krita = [
        "/usr/bin/krita",
        "/usr/local/bin/krita",
        "/snap/bin/krita",
        "/var/lib/flatpak/exports/bin/org.kde.krita",
    ]
    .iter()
    .map(|path| Probe::Path(PathBuf::from(path)))
    .chain(std::iter::once(Probe::Command("krita")))
    .collect();
    let audacity = [
        "/usr/bin/audacity",
        "/usr/local/bin/audacity",
        "/snap/bin/audacity",
        "/var/lib/flatpak/exports/bin/org.audacityteam.Audacity",
    ]
    .iter()
    .map(|path| Probe::Path(PathBuf::from(path)))
    .chain(std::iter::once(Probe::Command("audacity")))
    .collect();
    vec![
        Candidate {
            id: "krita",
            label: "Krita",
            kind: DetectedAppKind::ImageEditor,
            probes: krita,
        },
        Candidate {
            id: "audacity",
            label: "Audacity",
            kind: DetectedAppKind::AudioEditor,
            probes: audacity,
        },
    ]
}

// ---------------------------------------------------------------------------
// Validation (the host's existence verdict for configured programs)
// ---------------------------------------------------------------------------

/// Which configured programs the host cannot find, keyed by row. Core reads the
/// map instead of touching the disk; the value is the panel warning text.
pub(crate) fn missing_programs(settings: &LauncherSettings) -> MissingPrograms {
    missing_programs_with(settings, &SearchPaths::from_env())
}

pub(crate) fn missing_programs_with(
    settings: &LauncherSettings,
    search: &SearchPaths,
) -> MissingPrograms {
    let mut missing = MissingPrograms::new();
    for (key, target) in &settings.overrides {
        let LauncherTarget::Program(program) = target else {
            continue;
        };
        if !program_exists(&program.path, search) {
            missing.insert(
                key.clone(),
                format!("configured program not found: {}", program.path.display()),
            );
        }
    }
    missing
}

/// Whether a configured [`LauncherProgram::path`] can be started: an explicit
/// path is checked directly, a bare command name through `PATH`. Kept next to
/// the detector because both answer "is this something we can exec?".
pub(crate) fn program_exists(path: &Path, search: &SearchPaths) -> bool {
    if path.is_absolute() || path.components().count() > 1 {
        is_program_path(path)
    } else {
        search.resolve_command(&path.to_string_lossy()).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use kairos_editor_core::LauncherKey;

    #[cfg(unix)]
    fn executable(path: &Path) -> PathBuf {
        std::fs::write(path, "#!/bin/sh\nexit 0\n").expect("write the stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(path, permissions).expect("make executable");
        }
        path.to_path_buf()
    }

    #[cfg(unix)]
    fn candidate(id: &'static str, label: &'static str, probes: Vec<Probe>) -> Candidate {
        Candidate {
            id,
            label,
            kind: DetectedAppKind::ScriptEditor,
            probes,
        }
    }

    #[test]
    fn the_candidate_order_is_the_plans_priority_order() {
        let detected_order: Vec<&str> = candidates().iter().map(|candidate| candidate.id).collect();
        assert_eq!(detected_order, EXPECTED_ORDER);
        assert!(
            candidates().iter().all(|candidate| candidate.kind
                == match candidate.id {
                    "blender" | "3dsmax" | "maya" => DetectedAppKind::ArtEditor,
                    "krita" => DetectedAppKind::ImageEditor,
                    "audacity" => DetectedAppKind::AudioEditor,
                    _ => DetectedAppKind::ScriptEditor,
                }),
            "each candidate carries the group it is shown in"
        );
    }

    #[test]
    fn a_remembered_install_path_is_probed_before_the_vendor_defaults() {
        let custom = PathBuf::from("/custom/Krita.app");
        let installed = BTreeMap::from([(String::from("krita"), custom.clone())]);
        let candidates = with_installed_paths(candidates(), &installed);
        let krita = candidates
            .iter()
            .find(|candidate| candidate.id == "krita")
            .expect("Krita is a candidate");
        assert!(
            matches!(krita.probes.first(), Some(Probe::Path(path)) if *path == custom),
            "the remembered custom location must win over fixed probes"
        );
    }

    #[test]
    fn versioned_install_folders_sort_newest_first() {
        let dir = tempfile::tempdir().expect("temp dir");
        for name in ["maya2024", "maya2025", "Maya2023", "notes"] {
            std::fs::create_dir(dir.path().join(name)).expect("fixture dir");
        }
        std::fs::write(dir.path().join("maya2026"), "a file, not an install").expect("fixture");

        let installs = versioned_child_dirs(dir.path(), "maya");
        let names: Vec<&str> = installs
            .iter()
            .map(|path| path.file_name().and_then(OsStr::to_str).expect("utf-8"))
            .collect();
        assert_eq!(names, ["maya2025", "maya2024", "Maya2023"]);
    }

    #[test]
    fn numeric_versions_do_not_sort_lexically() {
        let dir = tempfile::tempdir().expect("temp dir");
        for name in ["Blender 4.9", "Blender 4.10"] {
            std::fs::create_dir(dir.path().join(name)).expect("fixture dir");
        }
        let installs = versioned_child_dirs(dir.path(), "Blender");
        assert_eq!(
            installs[0].file_name().and_then(OsStr::to_str),
            Some("Blender 4.10")
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_first_probe_that_exists_wins_and_missing_rows_are_skipped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let installed = executable(&dir.path().join("code"));
        let candidates = vec![
            candidate(
                "cursor",
                "Cursor",
                vec![
                    Probe::Path(dir.path().join("missing.app")),
                    Probe::Path(dir.path().join("missing-bin")),
                ],
            ),
            candidate("code", "VS Code", vec![Probe::Path(installed.clone())]),
        ];
        let detected = detect(&candidates, &SearchPaths::from_dirs(Vec::new()));
        assert_eq!(detected.len(), 1);
        assert_eq!(detected[0].id, "code");
        assert_eq!(detected[0].program.path, installed);
        assert_eq!(detected[0].program.label, "VS Code");
    }

    #[cfg(unix)]
    #[test]
    fn a_fixed_probe_beats_the_path_lookup() {
        let fixed_dir = tempfile::tempdir().expect("fixed dir");
        let path_dir = tempfile::tempdir().expect("path dir");
        let fixed = executable(&fixed_dir.path().join("cursor"));
        let on_path = executable(&path_dir.path().join("cursor"));
        let candidates = vec![candidate(
            "cursor",
            "Cursor",
            vec![Probe::Path(fixed.clone()), Probe::Command("cursor")],
        )];
        let search = SearchPaths::from_dirs(vec![path_dir.path().to_path_buf()]);
        let detected = detect(&candidates, &search);
        assert_eq!(detected[0].program.path, fixed);
        assert_ne!(detected[0].program.path, on_path);
    }

    #[cfg(unix)]
    #[test]
    fn command_probes_resolve_through_the_search_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let expected = executable(&dir.path().join("zed"));
        let candidates = vec![candidate("zed", "Zed", vec![Probe::Command("zed")])];
        let detected = detect(
            &candidates,
            &SearchPaths::from_dirs(vec![dir.path().to_path_buf()]),
        );
        assert_eq!(detected[0].program.path, expected);
    }

    #[test]
    fn a_non_executable_file_is_not_a_program() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("not-executable");
        std::fs::write(&file, "text").expect("write");
        assert!(!is_program_path(&file));
        assert!(!is_program_path(&dir.path().join("missing")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_application_bundle_is_detected_as_an_app() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bundle = dir.path().join("Cursor.app");
        std::fs::create_dir(&bundle).expect("bundle dir");
        assert!(is_app_bundle(&bundle));
        assert!(is_program_path(&bundle));

        let candidates = vec![candidate(
            "cursor",
            "Cursor",
            vec![Probe::Path(bundle.clone())],
        )];
        let detected = detect(&candidates, &SearchPaths::from_dirs(Vec::new()));
        assert_eq!(detected[0].program.path, bundle);
        assert!(detected[0].program.args.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn missing_programs_marks_only_the_configured_program_it_cannot_find() {
        let dir = tempfile::tempdir().expect("temp dir");
        let installed = executable(&dir.path().join("editor"));
        let search = SearchPaths::from_dirs(Vec::new());

        let mut settings = LauncherSettings::default();
        settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(LauncherProgram::new("Editor", installed.clone())),
        );
        settings.overrides.insert(
            LauncherKey::Type("texture"),
            LauncherTarget::Program(LauncherProgram::new("Gone", dir.path().join("gone"))),
        );
        settings
            .overrides
            .insert(LauncherKey::Type("shader"), LauncherTarget::Ask);

        let missing = missing_programs_with(&settings, &search);
        assert_eq!(missing.len(), 1, "{missing:?}");
        let message = missing
            .get(&LauncherKey::Type("texture"))
            .expect("the missing row is reported");
        assert!(
            message.contains("configured program not found"),
            "{message}"
        );
        assert!(message.contains("gone"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn a_bare_command_name_in_the_settings_validates_through_the_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        executable(&dir.path().join("my-editor"));
        let search = SearchPaths::from_dirs(vec![dir.path().to_path_buf()]);

        let mut settings = LauncherSettings::default();
        settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(LauncherProgram::new("My Editor", "my-editor")),
        );
        assert!(missing_programs_with(&settings, &search).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_detected_rows_keep_the_candidate_order_not_the_file_order() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = executable(&dir.path().join("first"));
        let second = executable(&dir.path().join("second"));
        let candidates = vec![
            candidate("second", "Second", vec![Probe::Path(second.clone())]),
            candidate("first", "First", vec![Probe::Path(first.clone())]),
        ];
        let detected = detect(&candidates, &SearchPaths::from_dirs(Vec::new()));
        let ids: Vec<&str> = detected.iter().map(|app| app.id).collect();
        assert_eq!(ids, vec!["second", "first"]);
    }

    #[cfg(target_os = "windows")]
    fn registered(
        display_name: &str,
        display_version: Option<&str>,
        install_location: &str,
        uninstall_string: Option<&str>,
    ) -> RegisteredApp {
        RegisteredApp {
            display_name: display_name.to_owned(),
            display_version: display_version.map(str::to_owned),
            install_location: PathBuf::from(install_location),
            uninstall_string: uninstall_string.map(str::to_owned),
        }
    }

    #[cfg(target_os = "windows")]
    fn path_probes(candidate: &Candidate) -> Vec<&PathBuf> {
        candidate
            .probes
            .iter()
            .filter_map(|probe| match probe {
                Probe::Path(path) => Some(path),
                Probe::Command(_) => None,
            })
            .collect()
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn registry_install_locations_cover_non_default_drives() {
        let registered_apps = vec![
            registered(
                "Krita (x64) 5.3.4.1 (git bd6e8d0)",
                Some("5.3.4.1"),
                r"D:\Krita (x64)",
                Some(r#""D:\Krita (x64)\uninstall.exe""#),
            ),
            registered(
                "Blender",
                None,
                r"D:\steam\steamapps\common\Blender",
                Some(r#""D:\steam\steam.exe" steam://uninstall/365670"#),
            ),
            registered(
                "Blender",
                Some("5.2.2"),
                r"D:\Blender\\",
                Some("MsiExec.exe /X{4B0BC91B-29A6-4B8C-A60B-6154FD3AE3AD}"),
            ),
        ];
        let candidates = platform_candidates_with(None, None, &registered_apps);

        let blender = candidates
            .iter()
            .find(|candidate| candidate.id == "blender")
            .expect("Blender is a candidate");
        let blender_probes = path_probes(blender);
        let standalone = PathBuf::from(r"D:\Blender\blender.exe");
        let steam = PathBuf::from(r"D:\steam\steamapps\common\Blender\blender.exe");
        let standalone_at = blender_probes
            .iter()
            .position(|path| **path == standalone)
            .unwrap_or_else(|| panic!("the standalone install is probed: {blender_probes:?}"));
        let steam_at = blender_probes
            .iter()
            .position(|path| **path == steam)
            .unwrap_or_else(|| panic!("the Steam copy stays as a fallback: {blender_probes:?}"));
        assert!(
            standalone_at < steam_at,
            "the standalone install ranks before the Steam-managed copy: {blender_probes:?}"
        );

        let krita = candidates
            .iter()
            .find(|candidate| candidate.id == "krita")
            .expect("Krita is a candidate");
        let krita_probes = path_probes(krita);
        assert_eq!(
            krita_probes.first().copied(),
            Some(&PathBuf::from(r"D:\Krita (x64)\bin\krita.exe")),
            "{krita_probes:?}"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn registry_versions_order_newest_first() {
        let registered_apps = vec![
            registered("Blender", Some("5.2.2 LTS"), r"D:\Blender 5.2", None),
            registered("Blender", Some("5.10.0"), r"D:\Blender 5.10", None),
        ];
        let probes = registry_probes("blender", &registered_apps);
        assert_eq!(
            probes.first().map(|probe| match probe {
                Probe::Path(path) => path.clone(),
                Probe::Command(name) => PathBuf::from(name),
            }),
            Some(PathBuf::from(r"D:\Blender 5.10\blender.exe"))
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn registry_display_names_keep_stable_and_insiders_apart() {
        assert!(registry_name_matches(
            "code",
            "Microsoft Visual Studio Code (User)"
        ));
        assert!(!registry_name_matches(
            "code",
            "Microsoft Visual Studio Code Insiders"
        ));
        assert!(registry_name_matches(
            "code-insiders",
            "Microsoft Visual Studio Code Insiders"
        ));
        assert!(registry_name_matches(
            "krita",
            "Krita (x64) 5.3.4.1 (git bd6e8d0)"
        ));
        assert!(registry_name_matches("blender", "Blender"));
        assert!(!registry_name_matches("blender", "Audacity"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_program_registered_outside_the_default_folders_is_detected() {
        let dir = tempfile::tempdir().expect("temp dir");
        let install = dir.path().join("Krita (x64)");
        std::fs::create_dir_all(install.join("bin")).expect("install dir");
        std::fs::write(install.join("bin").join("krita.exe"), b"").expect("fixture exe");
        let registered_apps = vec![registered(
            "Krita (x64) 5.3.4.1 (git bd6e8d0)",
            Some("5.3.4.1"),
            install.to_str().expect("utf-8 temp path"),
            None,
        )];
        let candidates = platform_candidates_with(None, None, &registered_apps);
        let detected = detect(&candidates, &SearchPaths::from_dirs(Vec::new()));
        let krita = detected
            .iter()
            .find(|app| app.id == "krita")
            .expect("Krita is detected from its registry install location");
        assert_eq!(krita.program.path, install.join("bin").join("krita.exe"));
    }
}
