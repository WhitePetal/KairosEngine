//! The project tree's watcher: "something under the root changed, rescan".
//!
//! Moved from the legacy editor's `project_watcher.rs` (ADR 0006 deviation 8):
//! the same `notify-debouncer-full` backend and the same 300 ms window as the
//! asset source's watcher, so a change made by another program is reported once,
//! after it has landed.
//!
//! The one thing this version adds is a filter: the backend reports every path
//! under the root, including the ones the walk will never enter. That matters —
//! a `cargo build` touches tens of thousands of files under `target/`, and a
//! rescan per debounce window would keep the UI recalculating a tree that did not
//! change. Events are therefore dropped when their path is ignored by the same
//! rules the walk uses, or when it lives in a system directory (the editor's own
//! logs and caches write there continuously).

#[cfg(test)]
mod test;

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use kairos_editor_core::project::{IgnoreRules, RelPath, ScanPolicy};
use notify_debouncer_full::{
    DebounceEventResult, Debouncer, NoCache, new_debouncer_opt,
    notify::{RecommendedWatcher, RecursiveMode},
};

/// The debounce window handed to the backend, matching the asset watcher.
const DEBOUNCE_WAIT: Duration = Duration::from_millis(300);

/// Watches the project root for changes made outside the editor.
///
/// Dropping the watcher stops the watching; the notifications arrive on the
/// bundled channel and are drained by [`Watcher::take_changes`].
pub(crate) struct Watcher {
    _backend: Debouncer<RecommendedWatcher, NoCache>,
    changed: Receiver<Vec<RelPath>>,
}

impl Watcher {
    /// Start watching `root`. A failure degrades to "no automatic refresh" — the
    /// caller logs it and the tree then only follows the editor's own edits.
    pub(crate) fn new(root: &Path, policy: &ScanPolicy) -> Result<Self, String> {
        let (sender, changed) = std::sync::mpsc::channel();
        // Resolve symlinks once so the filter can compare event paths with the
        // watched root. macOS reports FSEvents paths under /private/var while
        // TempDir hands out /var, and Windows canonical paths carry a \\?\
        // prefix; strip_prefix on the unresolved forms would classify every
        // event as "outside the root" and rescan even ignored directories.
        let watched_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let filter_root = watched_root.clone();
        let ignore = policy.ignore.clone();
        let system_dirs = policy.system_dirs.clone();
        // A rescan needs changed paths, not rename pairing. FileIdMap
        // would walk even ignored build directories before the first frame.
        let mut backend = new_debouncer_opt(
            DEBOUNCE_WAIT,
            // `None` lets the backend pick its own tick rate (the debounce
            // window divided by four), as the asset watcher does.
            None,
            move |result: DebounceEventResult| match result {
                Ok(events) => {
                    // One notification per batch that contains at least one path
                    // worth rescanning. A batch of only ignored changes is not.
                    let mut full = events.iter().any(|event| event.need_rescan());
                    let mut changed = Vec::new();
                    for event in &events {
                        for path in &event.paths {
                            if !worth_a_rescan(path, &filter_root, &ignore, &system_dirs) {
                                continue;
                            }

                            if let Some(relative) =
                                watched_relative(path, &filter_root, &ignore, &system_dirs)
                            {
                                changed.push(relative);
                            } else {
                                full = true;
                            }
                        }
                    }
                    if full {
                        let _ = sender.send(Vec::new());
                    } else if !changed.is_empty() {
                        changed.sort();
                        changed.dedup();
                        // `send` cannot block (unbounded) and a failure only means
                        // the watcher was dropped.
                        let _ = sender.send(changed);
                    }
                }
                Err(errors) => {
                    // Events may have been lost. Request an unfiltered rebuild.
                    let _ = sender.send(Vec::new());
                    for error in errors {
                        kairos_log::warn!(target: "kairos_editor", "project watcher: {error}");
                    }
                }
            },
            NoCache,
            Default::default(),
        )
        .map_err(|error| error.to_string())?;
        backend
            .watch(&watched_root, RecursiveMode::Recursive)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            _backend: backend,
            changed,
        })
    }

    /// Drain pending notifications, with the project-relative paths that caused
    /// them. `Some` means at least one batch was worth a rescan even when the
    /// paths are empty (an unclassifiable path outside the root).
    pub(crate) fn take_changes(&self) -> Option<Vec<RelPath>> {
        merge_changes(self.changed.try_iter())
    }
}

/// An empty batch means events were lost. Named paths in another batch
/// must never narrow that request. Drain everything to avoid a second scan.
fn merge_changes(batches: impl Iterator<Item = Vec<RelPath>>) -> Option<Vec<RelPath>> {
    let mut paths = std::collections::BTreeSet::new();
    let mut full = false;
    for batch in batches {
        full |= batch.is_empty();
        if !full {
            paths.extend(batch);
        }
    }
    if full {
        Some(Vec::new())
    } else if paths.is_empty() {
        None
    } else {
        Some(paths.into_iter().collect())
    }
}

/// Whether an event path is worth a rescan.
///
/// Unfamiliar paths rescan: a change the editor cannot classify is still a change
/// it cannot rule out. Only paths it can prove irrelevant are dropped.
fn worth_a_rescan(path: &Path, root: &Path, ignore: &IgnoreRules, system_dirs: &[String]) -> bool {
    let Some(relative) = relative_to_root(path, root) else {
        return true;
    };
    // One conversion for both kinds of host path: `components()` is the only
    // place that knows a Windows `\` is a separator and a Unix `\` is a name
    // character. A path the walk could not have produced is conservatively
    // worth a rescan.
    let Some(relative) = super::to_rel_path(&relative) else {
        return true;
    };
    if relative.is_root() {
        // The root path is the directory's own metadata event, emitted by
        // FSEvents alongside the child that actually changed. The child is
        // what classifies the batch; a root-only metadata change cannot alter
        // the tree.
        return false;
    }
    if ignore.is_ignored_path(&relative) {
        return false;
    }
    if is_in_system(&relative, system_dirs) {
        return false;
    }
    true
}

/// The project-relative path of an event that is worth acting on.
///
/// The same filters as [`worth_a_rescan`], returning `None` for the paths that
/// are deliberately ignored. An event outside the root can still force a rescan
/// without having a project-relative path to invalidate.
fn watched_relative(
    path: &Path,
    root: &Path,
    ignore: &IgnoreRules,
    system_dirs: &[String],
) -> Option<RelPath> {
    let relative = relative_to_root(path, root)?;
    let relative = super::to_rel_path(&relative)?;
    if relative.is_root() || ignore.is_ignored_path(&relative) {
        return None;
    }
    if is_in_system(&relative, system_dirs) {
        return None;
    }
    Some(relative)
}

/// The event path relative to the watched root.
///
/// The direct strip is the common case: the root was canonicalized once and the
/// backend reports paths in the same form. The fallback resolves the event path
/// when a backend hands out the watched form for one and a canonical form for
/// the other; if that fails too, the change is conservatively worth a rescan.
fn relative_to_root(path: &Path, root: &Path) -> Option<std::path::PathBuf> {
    if let Ok(relative) = path.strip_prefix(root) {
        return Some(relative.to_path_buf());
    }
    let path = std::fs::canonicalize(path).ok()?;
    path.strip_prefix(root).ok().map(Path::to_path_buf)
}

/// First path segment names a system directory.
fn is_in_system(rel: &RelPath, system_dirs: &[String]) -> bool {
    let first = rel.as_str().split('/').next().unwrap_or_default();
    system_dirs
        .iter()
        .any(|system| system.eq_ignore_ascii_case(first))
}
