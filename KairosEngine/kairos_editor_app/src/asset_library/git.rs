//! Git-backed Asset Library source.
//!
//! A Git library is read straight from a bare, blobless cache repository below
//! `Library/asset_libraries/git/<LibraryId>/`. Fetching resolves the requested
//! branch, tag or commit and downloads commits and trees only; the manifest and
//! `kairos.library.index` are read with `git show`, which lazily fetches just
//! those two blobs from the promisor remote. Asset bytes are never checked out
//! or fetched during binding/refresh. Content is fetched later for one file at
//! a time, verified against the index's exact-byte digest and kept in the
//! content-addressed blob cache under `Library/asset_libraries/blobs/`.
//!
//! Git handles authentication (SSH keys, credential helpers). The editor runs
//! Git non-interactively on a worker thread and never writes credentials into a
//! binding. Binding, Refresh and Update are reads; Publish is the only writer,
//! creating one normal commit on the bound branch and pushing it without force.

use std::env;
#[cfg(any(test, windows))]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use kairos_editor_asset_library::{
    AssetTypeRegistry, FileDigest, LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE, LibraryFile,
    LibraryId, LibraryIndex, LibraryManifest, LibraryPath, LibraryRevision, LibrarySnapshot,
    snapshot_from_index, validate_git_reference, validate_git_url,
};
use serde::{Deserialize, Serialize};

const GIT_CACHE_DIR: &str = "Library/asset_libraries/git";
const SNAPSHOT_CACHE_FILE: &str = "snapshot.ron";
const SNAPSHOT_CACHE_VERSION: u32 = 1;
const BLOB_CACHE_DIR: &str = "Library/asset_libraries/blobs";

/// A resolved Git executable.
#[derive(Clone, Debug)]
pub(crate) struct GitCli {
    program: OsString,
}

impl GitCli {
    /// Wraps an executable path or name. Mainly useful for tests and tooling.
    pub(crate) fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// The executable this handle runs; test fixtures use the same resolved
    /// executable as production.
    #[cfg(test)]
    pub(crate) fn program(&self) -> &OsStr {
        &self.program
    }

    /// Finds a usable Git executable: `KAIROS_GIT`, then `git` on `PATH`, then
    /// the common Git-for-Windows install locations (including the copy
    /// bundled with GitHub Desktop). Authentication stays with Git itself.
    pub(crate) fn discover() -> Result<Self, String> {
        let mut candidates = Vec::new();
        if let Some(path) = env::var_os("KAIROS_GIT")
            && !path.is_empty()
        {
            candidates.push(path);
        }
        candidates.push(OsString::from("git"));
        #[cfg(windows)]
        candidates.extend(windows_git_candidates());

        for candidate in candidates {
            let git = Self::new(candidate);
            if git.is_usable() {
                return Ok(git);
            }
        }
        Err(String::from(
            "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git executable",
        ))
    }

    fn is_usable(&self) -> bool {
        Command::new(&self.program)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

/// Why a Git library could not be read. The service maps these to the core's
/// failure states and decides whether a cached snapshot may be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitSnapshotError {
    /// The repository's manifest names another LibraryId. The old snapshot
    /// must be dropped instead of posing as the binding's library.
    IdentityMismatch(String),
    /// The source could not be reached or its metadata is unusable now.
    Unavailable(String),
}

impl GitSnapshotError {
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::IdentityMismatch(message) | Self::Unavailable(message) => message,
        }
    }
}

/// The branches advertised by a remote repository for the Add Git dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteBranches {
    /// Branch names, with the default branch first when it is known.
    pub branches: Vec<String>,
    /// The remote HEAD branch, if the host advertised its symref.
    pub default_branch: Option<String>,
}

/// Lists heads from `url` without fetching any objects. Called when the user
/// submits the URL step of the Add Git dialog; binding still requires a second
/// explicit confirmation after choosing a branch.
pub(crate) fn list_branches(git: &GitCli, url: &str) -> Result<RemoteBranches, String> {
    validate_git_url(url)?;
    let mut command = Command::new(&git.program);
    command
        .args(["ls-remote", "--symref", url, "HEAD", "refs/heads/*"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "Never")
        .stdin(Stdio::null());
    let output = command
        .output()
        .map_err(|error| format!("cannot run Git: {error}"))?;
    if !output.status.success() {
        return Err(command_failure(
            &format!("cannot list branches from {url}"),
            &output,
        ));
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut branches = Vec::new();
    let mut default_branch = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("ref: ") {
            let mut parts = rest.split('\t');
            let target = parts.next().unwrap_or_default();
            let name = parts.next().unwrap_or_default();
            if name == "HEAD"
                && let Some(branch) = target.strip_prefix("refs/heads/")
                && validate_git_reference(branch).is_ok()
            {
                default_branch = Some(branch.to_owned());
            }
            continue;
        }
        let mut parts = line.split('\t');
        let _object = parts.next();
        let Some(branch) = parts
            .next()
            .and_then(|reference| reference.strip_prefix("refs/heads/"))
        else {
            continue;
        };
        if validate_git_reference(branch).is_ok() {
            branches.push(branch.to_owned());
        }
    }
    branches.sort();
    branches.dedup();
    if let Some(default) = &default_branch {
        if let Some(position) = branches.iter().position(|branch| branch == default) {
            let default = branches.remove(position);
            branches.insert(0, default);
        } else {
            default_branch = None;
        }
    }
    if branches.is_empty() {
        return Err(String::from(
            "the repository has no branches to choose from",
        ));
    }
    Ok(RemoteBranches {
        branches,
        default_branch,
    })
}

/// Session cache directory for one bound Git library.
pub(crate) fn cache_dir(project_root: &Path, library: LibraryId) -> PathBuf {
    cache_base(project_root).join(library.to_string())
}

/// Parent of all Git library caches; also hosts an Add transaction's staging
/// directory so a failed add can be discarded without touching an existing
/// library's cache.
pub(crate) fn cache_base(project_root: &Path) -> PathBuf {
    project_root.join(GIT_CACHE_DIR)
}

/// Git can silently downgrade a filtered fetch to a full fetch. ls-remote
/// negotiates capabilities without requesting a pack. Check every refresh:
/// the server configuration may have changed since the last successful bind.
fn require_blob_filter(git: &GitCli, repo: &Path, url: &str) -> Result<(), GitSnapshotError> {
    let output = git_command(git, repo)
        .args([
            "-c",
            "protocol.version=2",
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=20",
            "ls-remote",
            "--",
            url,
            "HEAD",
        ])
        .env("GIT_TRACE_PACKET", "1")
        .stdout(Stdio::null())
        .output()
        .map_err(|error| GitSnapshotError::Unavailable(format!("cannot run Git: {error}")))?;
    // Keep negotiation traces private. Do not forward them to diagnostics or logs.
    if !output.status.success() {
        return Err(GitSnapshotError::Unavailable(
            "Cannot contact the Git library to check partial fetch support. Check the repository URL, access and network connection.".into(),
        ));
    }
    if !advertises_filter(&String::from_utf8_lossy(&output.stderr)) {
        return Err(GitSnapshotError::Unavailable(
            "Git did not advertise the 'filter' capability. Fetch stopped to avoid downloading every asset. Use a Git server with partial clone support (uploadpack.allowFilter).".into(),
        ));
    }
    Ok(())
}

fn advertises_filter(trace: &str) -> bool {
    trace.lines().any(|line| {
        let Some((_, packet)) = line.split_once("packet:") else {
            return false;
        };
        let Some((client, payload)) = packet.trim_start().split_once("< ") else {
            return false;
        };
        if client.is_empty() || client.contains(char::is_whitespace) {
            return false;
        }
        // v2 advertises fetch options. With a v0/v1 fallback the first
        // advertised ref carries the options after a traced NUL separator.
        let options = payload.strip_prefix("fetch=").or_else(|| {
            let (first_ref, options) = payload.split_once(r"\0")?;
            let (id, _) = first_ref.split_once(' ')?;
            (matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then_some(options)
        });
        options.is_some_and(|options| {
            options
                .split_ascii_whitespace()
                .any(|word| word == "filter")
        })
    })
}

/// Fetches the manifest and index for `url` at `reference` into `cache_dir`
/// and returns the validated metadata snapshot. The index is not trusted
/// verbatim: [`snapshot_from_index`] recomputes importability and closure facts.
pub(crate) fn fetch_snapshot_at(
    cache_dir: &Path,
    expected_library: Option<LibraryId>,
    url: &str,
    reference: Option<&str>,
    contracts: &AssetTypeRegistry,
    git: &GitCli,
) -> Result<LibrarySnapshot, GitSnapshotError> {
    validate_git_url(url).map_err(GitSnapshotError::Unavailable)?;
    let reference = reference.map(str::trim).filter(|value| !value.is_empty());
    if let Some(reference) = reference {
        validate_git_reference(reference).map_err(GitSnapshotError::Unavailable)?;
    }

    let repo = repo_dir(cache_dir);
    if repo.exists() && !repo.join("HEAD").is_file() {
        // A cache left half-created by a killed process is disposable. Rebuild
        // it instead of failing every refresh until the user deletes Library/.
        fs::remove_dir_all(&repo).map_err(|error| {
            GitSnapshotError::Unavailable(format!(
                "cannot replace the broken Git Asset Library cache {}: {error}",
                repo.display()
            ))
        })?;
    }
    if !repo.is_dir() {
        fs::create_dir_all(cache_dir).map_err(|error| {
            GitSnapshotError::Unavailable(format!(
                "cannot create Git Asset Library cache {}: {error}",
                cache_dir.display()
            ))
        })?;
        let mut init = bare_command(git);
        init.args(["init", "--bare", "--quiet"]).arg(&repo);
        run_checked(init, "cannot initialise the Git Asset Library cache")?;
    }

    require_blob_filter(git, &repo, url)?;
    configure_remote(git, &repo, url)?;
    let fetch_target = reference.unwrap_or("HEAD");
    let mut fetch = git_command(git, &repo);
    fetch
        .args([
            "-c",
            "protocol.version=2",
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=20",
        ])
        .args([
            "fetch",
            "--filter=blob:none",
            "--no-tags",
            "--depth=1",
            "origin",
        ])
        .arg(fetch_target);
    run_checked(fetch, &format!("cannot fetch Git Asset Library {url}"))?;

    let commit = rev_parse_fetch_head(git, &repo)?;
    let manifest_bytes =
        show_file(git, &repo, &commit, LIBRARY_MANIFEST_FILE).map_err(|error| {
            GitSnapshotError::Unavailable(format!(
                "the repository at {commit} has no readable {LIBRARY_MANIFEST_FILE}: {error}"
            ))
        })?;
    let manifest_text = String::from_utf8(manifest_bytes).map_err(|error| {
        GitSnapshotError::Unavailable(format!(
            "{LIBRARY_MANIFEST_FILE} at {commit} is not UTF-8: {error}"
        ))
    })?;
    let manifest = LibraryManifest::parse(&manifest_text).map_err(|error| {
        GitSnapshotError::Unavailable(format!(
            "{LIBRARY_MANIFEST_FILE} at {commit} is invalid: {error}"
        ))
    })?;
    if let Some(expected) = expected_library
        && manifest.id != expected
    {
        return Err(GitSnapshotError::IdentityMismatch(format!(
            "library id mismatch: the binding expects {expected}, but the repository manifest at \
             {commit} names {}",
            manifest.id
        )));
    }

    let index_bytes = show_file(git, &repo, &commit, LIBRARY_INDEX_FILE).map_err(|error| {
        GitSnapshotError::Unavailable(format!(
            "the repository at {commit} has no readable {LIBRARY_INDEX_FILE}: {error}; regenerate \
             and push the library index"
        ))
    })?;
    let index = LibraryIndex::parse(&index_bytes, manifest.id).map_err(|error| {
        GitSnapshotError::Unavailable(format!(
            "{LIBRARY_INDEX_FILE} at {commit} is invalid: {error}"
        ))
    })?;
    let snapshot = snapshot_from_index(manifest, LibraryRevision::new(commit), index, contracts)
        .map_err(|error| {
            GitSnapshotError::Unavailable(format!(
                "{LIBRARY_INDEX_FILE} at the fetched commit is invalid: {error}"
            ))
        })?;
    if let Err(error) = save_cached_snapshot(cache_dir, &snapshot) {
        kairos_log::warn!(
            target: "kairos_editor",
            "asset libraries: cannot cache Git snapshot in {}: {error}",
            cache_dir.display()
        );
    }
    Ok(snapshot)
}

/// Loads the last successful Git metadata snapshot from the disposable cache.
///
/// The cache is validated again through [`snapshot_from_index`] and must name
/// the expected library; a corrupt or foreign cache entry is ignored rather
/// than displayed.
pub(crate) fn load_cached_snapshot(
    cache_dir: &Path,
    expected_library: LibraryId,
    contracts: &AssetTypeRegistry,
) -> Option<LibrarySnapshot> {
    let bytes = fs::read(cache_dir.join(SNAPSHOT_CACHE_FILE)).ok()?;
    let cached: CachedGitSnapshot = ron::de::from_bytes(&bytes).ok()?;
    if cached.format_version != SNAPSHOT_CACHE_VERSION {
        return None;
    }
    if cached.manifest.id != expected_library {
        return None;
    }
    let snapshot =
        snapshot_from_index(cached.manifest, cached.revision, cached.index, contracts).ok()?;
    (snapshot.manifest.id == expected_library).then_some(snapshot)
}

/// Saves the metadata snapshot used as the offline fallback.
pub(crate) fn save_cached_snapshot(
    cache_dir: &Path,
    snapshot: &LibrarySnapshot,
) -> Result<(), String> {
    fs::create_dir_all(cache_dir)
        .map_err(|error| format!("cannot create {}: {error}", cache_dir.display()))?;
    let cached = CachedGitSnapshot {
        format_version: SNAPSHOT_CACHE_VERSION,
        manifest: snapshot.manifest.clone(),
        revision: snapshot.revision.clone(),
        index: snapshot.to_index(),
    };
    let text = ron::ser::to_string_pretty(&cached, ron::ser::PrettyConfig::default())
        .map_err(|error| format!("cannot serialize the Git library cache: {error}"))?;
    let path = cache_dir.join(SNAPSHOT_CACHE_FILE);
    fs::write(&path, text).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Moves a completed Add transaction's staging cache into the library's cache
/// slot. Called only after the binding has been committed to disk.
pub(crate) fn persist_cache(
    project_root: &Path,
    library: LibraryId,
    staging: &Path,
) -> Result<PathBuf, String> {
    let destination = cache_dir(project_root, library);
    if destination.exists() {
        fs::remove_dir_all(&destination).map_err(|error| {
            format!(
                "cannot replace the old Git Asset Library cache {}: {error}",
                destination.display()
            )
        })?;
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    fs::rename(staging, &destination).map_err(|error| {
        format!(
            "cannot move the Git Asset Library cache to {}: {error}",
            destination.display()
        )
    })?;
    Ok(destination)
}

/// Removes the disposable Git cache for one binding after the binding itself
/// has been removed. Content-addressed blobs are shared by digest and are left
/// for an explicit cache cleanup rather than deleted under another library.
pub(crate) fn remove_cache(project_root: &Path, library: LibraryId) {
    let dir = cache_dir(project_root, library);
    if dir.exists()
        && let Err(error) = fs::remove_dir_all(&dir)
    {
        kairos_log::warn!(
            target: "kairos_editor",
            "asset libraries: cannot remove Git cache {}: {error}",
            dir.display()
        );
    }
}

/// Reads a content blob that an earlier fetch already put in the digest
/// cache. Used by planning where no network request may happen.
pub(crate) fn load_cached_blob(project_root: &Path, file: &LibraryFile) -> Option<Vec<u8>> {
    let path = project_root
        .join(BLOB_CACHE_DIR)
        .join(file.digest.to_string());
    let bytes = fs::read(path).ok()?;
    (FileDigest::from_bytes(&bytes) == file.digest).then_some(bytes)
}

/// Resolves whether a Git binding names a branch that may be written.
///
/// A pinned tag or commit is deliberately read-only. `None` means the binding
/// uses the remote default branch, whose name is resolved through the same
/// advertised symref the Add Git dialog shows.
pub(crate) fn writable_branch(
    git: &GitCli,
    url: &str,
    reference: Option<&str>,
) -> Result<Option<String>, String> {
    validate_git_url(url)?;
    let reference = reference.map(str::trim).filter(|value| !value.is_empty());
    if let Some(reference) = reference {
        validate_git_reference(reference)?;
    }
    let mut command = bare_command(git);
    command.args(["ls-remote", "--symref", url, "HEAD", "refs/heads/*"]);
    let output = command
        .output()
        .map_err(|error| format!("cannot inspect Git branches of {url}: {error}"))?;
    if !output.status.success() {
        return Err(command_failure(
            &format!("cannot inspect Git branches of {url}"),
            &output,
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut branches = Vec::new();
    let mut default_branch = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("ref: ") {
            let mut parts = rest.split('\t');
            let target = parts.next().unwrap_or_default();
            let name = parts.next().unwrap_or_default();
            if name == "HEAD"
                && let Some(branch) = target.strip_prefix("refs/heads/")
                && validate_git_reference(branch).is_ok()
            {
                default_branch = Some(branch.to_owned());
            }
            continue;
        }
        let mut parts = line.split('\t');
        let _object = parts.next();
        let Some(branch) = parts
            .next()
            .and_then(|name| name.strip_prefix("refs/heads/"))
        else {
            continue;
        };
        if validate_git_reference(branch).is_ok() {
            branches.push(branch.to_owned());
        }
    }
    match reference {
        Some(reference) => Ok(branches
            .iter()
            .any(|branch| branch == reference)
            .then(|| reference.to_owned())),
        None => Ok(default_branch),
    }
}

/// Creates a commit on top of `base_commit` that replaces/creates only the
/// files named by `files` plus `kairos.library.index`.
///
/// The cache repository is bare and blobless: `read-tree` + a temporary index
/// preserve every untouched tree entry without fetching its blob. Only the
/// published bytes are hashed into new blobs. The commit is not pushed yet so
/// the caller can verify the index and project state first.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_publish_commit(
    project_root: &Path,
    library: LibraryId,
    base_commit: &str,
    content_root: &LibraryPath,
    files: &[(LibraryPath, Vec<u8>)],
    index_bytes: &[u8],
    message: &str,
    git: &GitCli,
) -> Result<String, String> {
    let repo = repo_dir(&cache_dir(project_root, library));
    if !repo.is_dir() {
        return Err(format!(
            "the Git cache for library {library} is missing; refresh the library first"
        ));
    }
    if message.trim().is_empty() {
        return Err(String::from("the publish commit message cannot be empty"));
    }
    let temp = tempfile::tempdir()
        .map_err(|error| format!("cannot create a temporary Git index: {error}"))?;
    let index_file = temp.path().join("index");

    let mut read_tree = git_command(git, &repo);
    read_tree
        .env("GIT_INDEX_FILE", &index_file)
        .args(["read-tree", base_commit]);
    run_git_checked(
        read_tree,
        "cannot start the publish tree from the library revision",
    )?;

    let mut entries = String::new();
    for (target, bytes) in files {
        let blob = hash_object(git, &repo, bytes)?;
        let path = format!(
            "{}/{}",
            content_root.as_str().trim_matches('/'),
            target.as_str()
        );
        entries.push_str(&format!("100644 {blob}\t{path}\n"));
    }
    let index_blob = hash_object(git, &repo, index_bytes)?;
    entries.push_str(&format!("100644 {index_blob}\t{LIBRARY_INDEX_FILE}\n"));

    let mut update_index = git_command(git, &repo);
    update_index
        .env("GIT_INDEX_FILE", &index_file)
        .args(["update-index", "--add", "--index-info"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = update_index
        .spawn()
        .map_err(|error| format!("cannot run Git update-index: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(entries.as_bytes())
            .map_err(|error| format!("cannot write the publish index entries: {error}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("cannot run Git update-index: {error}"))?;
    if !output.status.success() {
        return Err(command_failure("cannot update the publish tree", &output));
    }

    let mut write_tree = git_command(git, &repo);
    write_tree
        .env("GIT_INDEX_FILE", &index_file)
        .arg("write-tree");
    let output = run_git_checked(write_tree, "cannot write the publish tree")?;
    let tree = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if tree.is_empty() {
        return Err(String::from("Git returned an empty publish tree id"));
    }

    let mut commit = git_command(git, &repo);
    commit.args(["commit-tree", &tree, "-p", base_commit, "-m", message]);
    let author_name = git_config_value(git, &repo, "user.name");
    let author_email = git_config_value(git, &repo, "user.email");
    if author_name.is_none() {
        commit.env("GIT_AUTHOR_NAME", "Kairos Editor");
        commit.env("GIT_COMMITTER_NAME", "Kairos Editor");
    }
    if author_email.is_none() {
        commit.env("GIT_AUTHOR_EMAIL", "kairos-editor@localhost");
        commit.env("GIT_COMMITTER_EMAIL", "kairos-editor@localhost");
    }
    let output = run_git_checked(commit, "cannot create the library publish commit")?;
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if commit.is_empty() {
        return Err(String::from("Git returned an empty publish commit id"));
    }
    Ok(commit)
}

/// Git can lose the server response after a successful push. Probe the
/// exact branch without advancing the cache or downloading any blobs.
pub(crate) fn published_tip(
    root: &Path,
    library: LibraryId,
    branch: &str,
    git: &GitCli,
) -> Option<String> {
    validate_git_reference(branch).ok()?;
    let reference = format!("refs/heads/{branch}");
    let output = git_command(git, &repo_dir(&cache_dir(root, library)))
        .args([
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=20",
            "ls-remote",
            "--refs",
            "origin",
            &reference,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    text.lines().find_map(|line| {
        let (id, name) = line.split_once('\t')?;
        (name == reference && !id.is_empty()).then(|| id.to_owned())
    })
}

/// Pushes a publish commit to the bound branch. This is never forced: a moved
/// branch, protected branch or unavailable credential is an explicit failure,
/// and the remote is left untouched.
pub(crate) fn push_publish_commit(
    project_root: &Path,
    library: LibraryId,
    branch: &str,
    commit: &str,
    git: &GitCli,
) -> Result<(), String> {
    validate_git_reference(branch)?;
    let repo = repo_dir(&cache_dir(project_root, library));
    if !repo.is_dir() {
        return Err(format!(
            "the Git cache for library {library} is missing; refresh the library first"
        ));
    }
    let mut push = git_command(git, &repo);
    push.args([
        "-c",
        "push.force=false",
        "push",
        "origin",
        &format!("{commit}:refs/heads/{branch}"),
    ]);
    let output = push
        .output()
        .map_err(|error| format!("cannot run Git push: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_failure(
            &format!("cannot push the published commit to branch {branch}"),
            &output,
        ))
    }
}

/// Fetches one content file at the pinned revision, verifies its exact-byte
/// digest against the snapshot/index, and caches it under its digest.
///
/// Import (M3) will call this for the files in an entry's closure. Making it a
/// separate operation keeps binding/refresh/search from ever downloading asset
/// bytes. A corrupt cache entry is replaced and a mismatching remote blob is
/// rejected, never cached or returned.
pub(crate) fn fetch_file(
    project_root: &Path,
    library: LibraryId,
    revision: &LibraryRevision,
    content_root: &LibraryPath,
    file: &LibraryFile,
    git: &GitCli,
) -> Result<Vec<u8>, String> {
    let blob_path = project_root
        .join(BLOB_CACHE_DIR)
        .join(file.digest.to_string());
    if let Ok(bytes) = fs::read(&blob_path) {
        if FileDigest::from_bytes(&bytes) == file.digest {
            return Ok(bytes);
        }
        let _ = fs::remove_file(&blob_path);
    }

    let repo = repo_dir(&cache_dir(project_root, library));
    if !repo.is_dir() {
        return Err(format!(
            "the Git cache for library {library} is missing; refresh the library first"
        ));
    }
    let spec = format!(
        "{}:{}/{}",
        revision.as_str(),
        content_root.as_str(),
        file.path.as_str()
    );
    let fetched = show_revision_spec(git, &repo, &spec)
        .map_err(|error| format!("cannot fetch {} from Git: {error}", file.path))?;
    let actual = FileDigest::from_bytes(&fetched);
    if actual != file.digest {
        return Err(format!(
            "the Git content for {} does not match the library index: expected {}, got {actual}",
            file.path, file.digest
        ));
    }
    if let Some(parent) = blob_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    fs::write(&blob_path, &fetched)
        .map_err(|error| format!("cannot write {}: {error}", blob_path.display()))?;
    Ok(fetched)
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedGitSnapshot {
    format_version: u32,
    manifest: LibraryManifest,
    revision: LibraryRevision,
    index: LibraryIndex,
}

fn repo_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("repo.git")
}

fn bare_command(git: &GitCli) -> Command {
    let mut command = Command::new(&git.program);
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "Never")
        .stdin(Stdio::null());
    command
}

fn git_command(git: &GitCli, repo: &Path) -> Command {
    let mut command = Command::new(&git.program);
    command
        .arg("--git-dir")
        .arg(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "Never")
        .stdin(Stdio::null());
    command
}

fn configure_remote(git: &GitCli, repo: &Path, url: &str) -> Result<(), GitSnapshotError> {
    let existing = git_command(git, repo)
        .args(["remote", "get-url", "origin"])
        .output()
        .map_err(|error| GitSnapshotError::Unavailable(format!("cannot run Git: {error}")))?;
    let remote_action = if existing.status.success() {
        let current = String::from_utf8_lossy(&existing.stdout);
        if current.trim() == url {
            None
        } else {
            Some("set-url")
        }
    } else {
        Some("add")
    };
    if let Some(action) = remote_action {
        let mut remote = git_command(git, repo);
        remote.args(["remote", action, "origin", url]);
        run_checked(
            remote,
            &format!("cannot configure Git Asset Library remote {url}"),
        )?;
    }
    for (key, value) in [
        ("remote.origin.promisor", "true"),
        ("remote.origin.partialclonefilter", "blob:none"),
        ("gc.auto", "0"),
    ] {
        let mut config = git_command(git, repo);
        config.args(["config", key, value]);
        run_checked(
            config,
            &format!("cannot configure Git Asset Library cache ({key})"),
        )?;
    }
    Ok(())
}

fn rev_parse_fetch_head(git: &GitCli, repo: &Path) -> Result<String, GitSnapshotError> {
    let mut command = git_command(git, repo);
    command.args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"]);
    let output = command
        .output()
        .map_err(|error| GitSnapshotError::Unavailable(format!("cannot run Git: {error}")))?;
    if !output.status.success() {
        return Err(GitSnapshotError::Unavailable(command_failure(
            "the fetched Git revision is not a commit",
            &output,
        )));
    }
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if commit.is_empty() {
        return Err(GitSnapshotError::Unavailable(String::from(
            "Git resolved the fetched revision to an empty commit id",
        )));
    }
    Ok(commit)
}

fn show_file(git: &GitCli, repo: &Path, commit: &str, path: &str) -> Result<Vec<u8>, String> {
    let mut command = git_command(git, repo);
    command.arg("show").arg(format!("{commit}:{path}"));
    let output = command
        .output()
        .map_err(|error| format!("cannot run Git: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(command_failure(&format!("cannot read {path}"), &output))
    }
}

fn show_revision_spec(git: &GitCli, repo: &Path, spec: &str) -> Result<Vec<u8>, String> {
    let mut command = git_command(git, repo);
    command.arg("show").arg(spec);
    let output = command
        .output()
        .map_err(|error| format!("cannot run Git: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(command_failure(&format!("cannot read {spec}"), &output))
    }
}

fn run_checked(mut command: Command, what: &str) -> Result<Output, GitSnapshotError> {
    let output = command.output().map_err(|error| {
        GitSnapshotError::Unavailable(format!("{what}: cannot run Git: {error}"))
    })?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(GitSnapshotError::Unavailable(command_failure(
            what, &output,
        )))
    }
}

fn run_git_checked(mut command: Command, what: &str) -> Result<Output, String> {
    let output = command
        .output()
        .map_err(|error| format!("{what}: cannot run Git: {error}"))?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(command_failure(what, &output))
    }
}

fn hash_object(git: &GitCli, repo: &Path, bytes: &[u8]) -> Result<String, String> {
    let mut hash = git_command(git, repo);
    hash.args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = hash
        .spawn()
        .map_err(|error| format!("cannot run Git hash-object: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(bytes)
            .map_err(|error| format!("cannot write a library blob: {error}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("cannot run Git hash-object: {error}"))?;
    if !output.status.success() {
        return Err(command_failure("cannot store a library file", &output));
    }
    let object = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if object.is_empty() {
        return Err(String::from(
            "Git returned an empty blob id for a published file",
        ));
    }
    Ok(object)
}

fn git_config_value(git: &GitCli, repo: &Path, key: &str) -> Option<String> {
    let output = git_command(git, repo)
        .args(["config", "--get", key])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn command_failure(what: &str, output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() > 4 {
        lines = lines.split_off(lines.len() - 4);
    }
    if lines.is_empty() {
        format!("{what} (git exited with {})", output.status)
    } else {
        format!("{what}: {}", lines.join(" | "))
    }
}

#[cfg(windows)]
fn windows_git_candidates() -> Vec<OsString> {
    let mut candidates = Vec::new();

    fn add_desktop(root: &Path, candidates: &mut Vec<OsString>) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|name| name.starts_with("app-"))
            })
            .collect();
        versions.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
        for version in versions {
            candidates.push(
                version
                    .join("resources/app/git/cmd/git.exe")
                    .into_os_string(),
            );
        }
    }

    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        add_desktop(&local.join("GitHubDesktop"), &mut candidates);
        candidates.push(local.join("Programs/Git/cmd/git.exe").into_os_string());
    }
    if let Some(program_data) = env::var_os("PROGRAMDATA") {
        let root = PathBuf::from(program_data);
        add_desktop(&root.join("GitHubDesktop"), &mut candidates);
        add_desktop(&root.join("ASUS/GitHubDesktop"), &mut candidates);
    }
    for variable in ["PROGRAMFILES", "PROGRAMFILES(X86)"] {
        if let Some(program_files) = env::var_os(variable) {
            candidates.push(
                PathBuf::from(program_files)
                    .join("Git/cmd/git.exe")
                    .into_os_string(),
            );
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_library::contracts::builtin_contracts;
    use crate::asset_library::scan;
    use kairos_engine::asset::import::AssetGuid;
    use std::process::Command;

    fn test_git() -> Option<GitCli> {
        GitCli::discover().ok()
    }

    fn git_in(cwd: &Path, args: &[&str]) -> Output {
        let cli = test_git().expect("Git is required for the Git Asset Library tests");
        Command::new(&cli.program)
            .current_dir(cwd)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "Never")
            .output()
            .expect("run git")
    }

    fn git_in_ok(cwd: &Path, args: &[&str]) -> String {
        let output = git_in(cwd, args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn git_dir_ok(repo: &Path, args: &[&str]) -> String {
        let cli = test_git().expect("Git is required for the Git Asset Library tests");
        let output = Command::new(&cli.program)
            .arg("--git-dir")
            .arg(repo)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "Never")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// A small library with one material -> shader dependency, a source-only
    /// blob that must not be fetched during binding/refresh, and a fresh index.
    struct Fixture {
        _temp: tempfile::TempDir,
        remote: PathBuf,
        project: PathBuf,
        id: LibraryId,
        material_guid: AssetGuid,
        shader_guid: AssetGuid,
        secret_blob: String,
    }

    impl Fixture {
        fn new() -> Option<Self> {
            test_git()?;
            let temp = tempfile::tempdir().unwrap();
            let remote = temp.path().join("remote");
            let project = temp.path().join("project");
            fs::create_dir_all(remote.join("assets/materials")).unwrap();
            fs::create_dir_all(remote.join("assets/shaders")).unwrap();
            fs::create_dir_all(project.join("Library")).unwrap();

            let id = LibraryId::new();
            fs::write(
                remote.join(LIBRARY_MANIFEST_FILE),
                format!(
                    "format_version = 1\nid = \"{id}\"\nname = \"Remote Mini\"\ncontent_root = \"assets\"\n"
                ),
            )
            .unwrap();
            let shader_guid = AssetGuid::new();
            let material_guid = AssetGuid::new();
            fs::write(remote.join("assets/shaders/light.wgsl"), "// light shader").unwrap();
            for (path, guid, ty, loader) in [
                (
                    "shaders/light.wgsl.meta",
                    shader_guid,
                    "shader",
                    "kairos_graphics::shader::ShaderLoader",
                ),
                (
                    "materials/brick.mat.meta",
                    material_guid,
                    "material",
                    "kairos_graphics::material::MaterialLoader",
                ),
            ] {
                let meta = format!(
                    "(\n    meta_format_version: \"1.0\",\n    project: Some((\n        format_version: 1,\n        asset: Some((\n            guid: \"{guid}\",\n            asset_type: \"{ty}\",\n        )),\n    )),\n    asset: Load(\n        loader: \"{loader}\",\n        settings: (),\n    ),\n)\n"
                );
                fs::write(remote.join("assets").join(path), meta).unwrap();
            }
            fs::write(
                remote.join("assets/materials/brick.mat"),
                format!(
                    "shader = \"{shader_guid}\"\n\n[render_state]\ndepth_test = \"LessEqual\"\ndepth_write = true\ncull_mod = \"Back\"\ntopology = \"TriangleList\"\n"
                ),
            )
            .unwrap();
            let secret_path = remote.join("assets/models/not-fetched.bin");
            fs::create_dir_all(secret_path.parent().unwrap()).unwrap();
            fs::write(&secret_path, vec![0x5Au8; 256 * 1024]).unwrap();

            let contracts = builtin_contracts();
            let snapshot =
                scan::scan_local_library(&project, &remote, Some(id), &contracts).unwrap();
            fs::write(
                remote.join(LIBRARY_INDEX_FILE),
                snapshot.to_index().serialize(),
            )
            .unwrap();
            // The index is generated from the content, then the local scan is
            // guaranteed Fresh once the generated index is on disk.
            assert_eq!(
                scan::scan_local_library(&project, &remote, Some(id), &contracts)
                    .unwrap()
                    .index_state,
                kairos_editor_asset_library::IndexState::Fresh
            );

            git_in_ok(&remote, &["init", "-q", "-b", "main"]);
            git_in_ok(&remote, &["config", "user.name", "Kairos Test"]);
            git_in_ok(&remote, &["config", "user.email", "kairos@example.invalid"]);
            git_in_ok(&remote, &["config", "uploadpack.allowFilter", "true"]);
            git_in_ok(
                &remote,
                &["config", "uploadpack.allowAnySHA1InWant", "true"],
            );
            git_in_ok(&remote, &["add", "-A"]);
            git_in_ok(&remote, &["commit", "-q", "-m", "initial"]);
            git_in_ok(&remote, &["tag", "v1"]);
            let secret_blob = git_in_ok(
                &remote,
                &["rev-parse", "HEAD:assets/models/not-fetched.bin"],
            );
            Some(Self {
                _temp: temp,
                remote,
                project,
                id,
                material_guid,
                shader_guid,
                secret_blob,
            })
        }

        fn rewrite_index(&self) {
            let contracts = builtin_contracts();
            let snapshot =
                scan::scan_local_library(&self.project, &self.remote, Some(self.id), &contracts)
                    .unwrap();
            fs::write(
                self.remote.join(LIBRARY_INDEX_FILE),
                snapshot.to_index().serialize(),
            )
            .unwrap();
        }

        fn commit_all(&self, message: &str) {
            git_in_ok(&self.remote, &["add", "-A"]);
            git_in_ok(&self.remote, &["commit", "-q", "-m", message]);
        }
    }

    #[test]
    fn validation_rejects_empty_urls_credentials_and_bad_references() {
        assert!(validate_git_url("   ").is_err());
        assert!(validate_git_url("--upload-pack=evil").is_err());
        assert!(validate_git_url("https://user:secret@example.com/lib.git").is_err());
        assert!(validate_git_url("https://example.com/lib.git").is_ok());
        assert!(validate_git_url("git@github.com:WhitePetal/Kairos-Harbor-Kit.git").is_ok());
        assert!(validate_git_url("file:///tmp/lib").is_ok());

        assert!(validate_git_reference("").is_ok());
        assert!(validate_git_reference("main").is_ok());
        assert!(validate_git_reference("release/1.0").is_ok());
        assert!(validate_git_reference("--upload-pack=evil").is_err());
        assert!(validate_git_reference("bad ref").is_err());
        assert!(validate_git_reference("main..other").is_err());
        assert!(validate_git_reference("refs/heads/main.lock").is_err());
    }

    #[test]
    fn filter_capability_requires_an_exact_incoming_fetch_option() {
        assert!(advertises_filter(
            "pkt-line.c:85 packet: ls-remote< fetch=shallow filter wait-for-done"
        ));
        assert!(advertises_filter(&format!(
            r"packet: git< {} HEAD\0multi_ack filter",
            "1".repeat(40)
        )));
        for text in [
            "packet: ls-remote> fetch=shallow filter",
            "packet: ls-remote< fetch=shallow filter-other",
            "packet: ls-remote< agent=filter",
            "packet: ls-remote< 1111 refs/heads/filter",
            "packet: ls-remote< fetch=shallow",
            "cannot connect",
        ] {
            assert!(!advertises_filter(text), "{text}");
        }
    }

    #[test]
    fn a_binding_and_refresh_refuse_unfiltered_transfers_before_downloading_any_assets() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let git = test_git().unwrap();
        let contracts = builtin_contracts();
        let remote = fixture.remote.to_string_lossy().replace('\\', "/");
        let url = format!("file:///{}", remote.trim_start_matches('/'));
        let cache = cache_dir(&fixture.project, fixture.id);
        let repo = repo_dir(&cache);
        let objects = || {
            if !repo.join("HEAD").exists() {
                return String::new();
            }
            git_dir_ok(
                &repo,
                &[
                    "cat-file",
                    "--batch-all-objects",
                    "--batch-check=%(objectname)",
                ],
            )
        };
        let fetch = || {
            fetch_snapshot_at(
                &cache,
                Some(fixture.id),
                &url,
                Some("main"),
                &contracts,
                &git,
            )
        };
        git_in_ok(
            &fixture.remote,
            &["config", "uploadpack.allowFilter", "false"],
        );
        let rejected = fetch();
        assert!(
            objects().is_empty(),
            "even the initial bind downloaded objects before confirming filter support"
        );
        assert!(
            matches!(rejected, Err(GitSnapshotError::Unavailable(reason)) if reason.contains("filter"))
        );
        assert!(!cache.join(SNAPSHOT_CACHE_FILE).exists());

        git_in_ok(
            &fixture.remote,
            &["config", "uploadpack.allowFilter", "true"],
        );
        let previous = fetch().unwrap();
        let before = objects();
        assert!(!before.is_empty());
        assert!(!before.lines().any(|hash| hash == fixture.secret_blob));
        git_in_ok(
            &fixture.remote,
            &["config", "uploadpack.allowFilter", "false"],
        );
        fs::write(
            fixture.remote.join("assets/models/not-fetched.bin"),
            vec![7; 1024],
        )
        .unwrap();
        fixture.rewrite_index();
        fixture.commit_all("server configuration changed");
        let rejected = fetch();
        assert_eq!(
            objects(),
            before,
            "a refused refresh must leave the Git object store unchanged"
        );
        assert!(
            matches!(rejected, Err(GitSnapshotError::Unavailable(reason)) if reason.contains("filter"))
        );
        assert_eq!(
            load_cached_snapshot(&cache, fixture.id, &contracts)
                .unwrap()
                .revision,
            previous.revision
        );
    }

    #[test]
    fn a_git_binding_fetches_only_metadata_and_lazy_content_is_verified() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let contracts = builtin_contracts();
        let git = test_git().unwrap();
        let cache = cache_dir(&fixture.project, fixture.id);
        let url = fixture.remote.to_string_lossy().into_owned();

        let snapshot = fetch_snapshot_at(
            &cache,
            Some(fixture.id),
            &url,
            Some("main"),
            &contracts,
            &git,
        )
        .unwrap();
        assert_eq!(snapshot.manifest.id, fixture.id);
        assert_eq!(snapshot.entries.len(), 2);
        assert!(snapshot.entries.iter().all(|entry| entry.importable));
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        assert_eq!(snapshot.revision.as_str().len(), 40);
        assert!(
            snapshot
                .entries
                .iter()
                .any(|entry| entry.guid == fixture.material_guid && entry.importable),
            "the material closure is importable"
        );
        assert!(
            snapshot
                .entries
                .iter()
                .any(|entry| entry.guid == fixture.shader_guid)
        );
        assert!(cache.join(SNAPSHOT_CACHE_FILE).is_file());
        assert!(load_cached_snapshot(&cache, fixture.id, &contracts).is_some());

        // No checkout exists, and the large non-metadata blob was not fetched.
        let repo = repo_dir(&cache);
        assert!(!cache.join("repo.git/assets").exists());
        let present = git_dir_ok(
            &repo,
            &[
                "cat-file",
                "--batch-all-objects",
                "--batch-check=%(objectname)",
            ],
        );
        assert!(
            !present.lines().any(|hash| hash == fixture.secret_blob),
            "binding/refresh must not fetch content blobs"
        );

        // Content is fetched one file at a time and verified against the index.
        let material = snapshot
            .files
            .iter()
            .find(|file| file.path.as_str() == "materials/brick.mat")
            .unwrap();
        let bytes = fetch_file(
            &fixture.project,
            fixture.id,
            &snapshot.revision,
            &snapshot.manifest.content_root,
            material,
            &git,
        )
        .unwrap();
        assert_eq!(
            bytes,
            fs::read(fixture.remote.join("assets/materials/brick.mat")).unwrap()
        );
        assert!(
            fixture
                .project
                .join(BLOB_CACHE_DIR)
                .join(material.digest.to_string())
                .is_file()
        );
        let present = git_dir_ok(
            &repo,
            &[
                "cat-file",
                "--batch-all-objects",
                "--batch-check=%(objectname)",
            ],
        );
        assert!(
            !present.lines().any(|hash| hash == fixture.secret_blob),
            "fetching one material must not fetch unrelated content"
        );

        // A tampered index digest makes the content fetch fail, not return it.
        let mut forged = material.clone();
        forged.digest = FileDigest::from_digest([9; 32]);
        let error = fetch_file(
            &fixture.project,
            fixture.id,
            &snapshot.revision,
            &snapshot.manifest.content_root,
            &forged,
            &git,
        )
        .unwrap_err();
        assert!(error.contains("does not match"), "{error}");
    }

    #[test]
    fn refresh_resolves_tag_and_default_branch_and_updates_the_revision() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let contracts = builtin_contracts();
        let git = test_git().unwrap();
        let cache = cache_dir(&fixture.project, fixture.id);
        let url = fixture.remote.to_string_lossy().into_owned();

        let default =
            fetch_snapshot_at(&cache, Some(fixture.id), &url, None, &contracts, &git).unwrap();
        let tagged =
            fetch_snapshot_at(&cache, Some(fixture.id), &url, Some("v1"), &contracts, &git)
                .unwrap();
        assert_eq!(default.revision, tagged.revision);

        fs::write(
            fixture.remote.join("assets/materials/brick.mat"),
            format!(
                "shader = \"{}\"\n\n[render_state]\ndepth_test = \"Always\"\ndepth_write = false\ncull_mod = \"Front\"\ntopology = \"TriangleList\"\n",
                fixture.shader_guid
            ),
        )
        .unwrap();
        fixture.rewrite_index();
        fixture.commit_all("change material");
        let refreshed = fetch_snapshot_at(
            &cache,
            Some(fixture.id),
            &url,
            Some("main"),
            &contracts,
            &git,
        )
        .unwrap();
        assert_ne!(refreshed.revision, default.revision);
        let changed_guid = refreshed
            .entries
            .iter()
            .find(|entry| entry.guid == fixture.material_guid)
            .unwrap();
        assert_eq!(changed_guid.path.as_str(), "materials/brick.mat");
        assert!(changed_guid.importable);

        // A pinned commit stays on its original metadata revision.
        let pinned = fetch_snapshot_at(
            &cache,
            Some(fixture.id),
            &url,
            Some(default.revision.as_str()),
            &contracts,
            &git,
        )
        .unwrap();
        assert_eq!(pinned.revision, default.revision);
    }

    #[test]
    fn identity_mismatch_and_missing_metadata_are_distinct_failures() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let contracts = builtin_contracts();
        let git = test_git().unwrap();
        let cache = cache_dir(&fixture.project, fixture.id);
        let url = fixture.remote.to_string_lossy().into_owned();
        let other = LibraryId::new();

        let error = fetch_snapshot_at(&cache, Some(other), &url, Some("main"), &contracts, &git)
            .unwrap_err();
        assert!(matches!(error, GitSnapshotError::IdentityMismatch(_)));

        fs::remove_file(fixture.remote.join(LIBRARY_INDEX_FILE)).unwrap();
        fixture.commit_all("remove index");
        let error = fetch_snapshot_at(
            &cache,
            Some(fixture.id),
            &url,
            Some("main"),
            &contracts,
            &git,
        )
        .unwrap_err();
        assert!(
            matches!(error, GitSnapshotError::Unavailable(message) if message.contains("kairos.library.index"))
        );
    }

    #[test]
    fn the_cached_snapshot_survives_a_moved_or_offline_remote() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let contracts = builtin_contracts();
        let git = test_git().unwrap();
        let cache = cache_dir(&fixture.project, fixture.id);
        let url = fixture.remote.to_string_lossy().into_owned();
        let original = fetch_snapshot_at(
            &cache,
            Some(fixture.id),
            &url,
            Some("main"),
            &contracts,
            &git,
        )
        .unwrap();
        let moved = fixture.remote.with_extension("offline");
        fs::rename(&fixture.remote, &moved).unwrap();

        let fetched = fetch_snapshot_at(
            &cache,
            Some(fixture.id),
            &url,
            Some("main"),
            &contracts,
            &git,
        );
        assert!(matches!(fetched, Err(GitSnapshotError::Unavailable(_))));
        let cached = load_cached_snapshot(&cache, fixture.id, &contracts)
            .expect("the last successful metadata snapshot is kept offline");
        assert_eq!(cached.revision, original.revision);
        assert_eq!(cached.entries, original.entries);
    }

    #[test]
    fn git_discovery_returns_a_usable_executable_when_git_is_installed() {
        if let Ok(git) = GitCli::discover() {
            assert!(git.is_usable());
        }
    }
}
