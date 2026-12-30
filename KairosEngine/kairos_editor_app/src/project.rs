//! Host side of the project slice: everything about the project that touches the
//! file system.
//!
//! `EditorState::project` owns the data; this service owns the work. The app hands
//! it every `ProjectEffect` and, in the host phase of each frame
//! (`EditorApp::begin_frame`), takes back what completed as actions — which the app
//! applies through the same reducer that handles the UI's own actions.
//!
//! The pieces are split by responsibility: [`scanner`] reads directories (the only
//! `std::fs` in the slice), [`watcher`] reports that something under the root
//! changed (filtered by the same rules the walk uses), and [`ignore`] reads and
//! seeds `.kairosignore`. This module is the seam that boots them, turns effects
//! into work, and turns completed work back into actions.
//!
//! Nothing here touches `EditorState`: the host owns the file system and the
//! threads, the reducer owns the state. That split is the reason a scan cannot
//! leave the tree half-updated.

pub(crate) mod fs;
pub(crate) mod ignore;
mod references;
pub(crate) mod scanner;
pub(crate) mod tag_io;
pub(crate) mod thumbnail;
pub(crate) mod watcher;

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use kairos_editor_core::project::{
    FileTags, FsOp, FsOpId, FsOpKind, FsOutcome, RelPath, ScanPolicy, ScanReason, TagPath,
};
use kairos_editor_core::{Action, ProjectAction, ProjectEffect};

/// What one host-phase poll produced: actions for the reducer and the
/// project-relative paths of a watcher notification that invalidates previews.
pub(crate) struct ProjectPoll {
    pub actions: Vec<Action>,
    pub changed_paths: Vec<RelPath>,
}

/// The project-relative form of an OS path below the root.
///
/// Components are joined with `/` rather than translating separators: a Unix
/// name may contain `\`, so `replace('\\', "/")` would split `a\b` into two
/// segments. `None` when the path is not below the root, is not UTF-8, or is not
/// lexical (`.`/`..`/a prefix) — the walk could not have produced it.
pub(crate) fn to_rel_path(relative: &Path) -> Option<RelPath> {
    let mut path = String::new();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return None;
        };
        let segment = segment.to_str()?;
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str(segment);
    }
    RelPath::parse(&path).ok()
}

/// How a scan request is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Production: the walk runs on its own thread and completes through `poll`.
    Background,
    /// Unit tests: the same walk runs on the calling thread, so a test can assert
    /// on the completion without waiting for a scheduler.
    #[cfg(test)]
    Inline,
}

/// Owns the project's host work: the scan thread and the watcher (M1), the file
/// operations (M3) and the delete thread.
pub(crate) struct ProjectService {
    mode: Mode,
    watcher: Option<watcher::Watcher>,
    scan: Option<ScanJob>,
    records: Option<references::Job>,
    tag_load: Option<TagLoadJob>,
    tag_write: Option<TagWriteJob>,
    /// Deletes in flight, oldest first.
    ///
    /// A vector rather than the scan's single job: a newer delete must not
    /// cancel an older one (both are user intent, and the file system may
    /// already have half of the first one in the bin), and the worker is cheap
    /// enough that two threads are better than a lost completion.
    trash: Vec<TrashJob>,
}

/// One in-flight background scan.
struct ScanJob {
    generation: u64,
    /// Set when a newer request arrives: the walk stops at its next directory
    /// instead of finishing a result that will be discarded.
    cancel: Arc<AtomicBool>,
    result: Receiver<scanner::ScanResult>,
}

/// One Tag metadata read/write thread. Its worker sends its ready-to-reduce
/// completion through the receiver, exactly like a finished scan sends
/// [`ProjectAction::Scanned`].
struct TagLoadJob {
    generation: u64,
    result: Receiver<(Vec<FileTags>, Vec<String>)>,
}

struct TagWriteJob {
    generation: u64,
    result: Receiver<(Vec<FileTags>, Option<String>)>,
}

/// One delete running on its own thread.
struct TrashJob {
    /// The request this answers; the reducer uses it to attribute the result.
    op: FsOpId,
    result: Receiver<Result<FsOutcome, String>>,
}

impl ProjectService {
    /// Boot the project's host side: read (or seed) `.kairosignore`, start the
    /// watcher, and answer with the actions that begin the first scan.
    ///
    /// The order matters and is the app's, not this module's: `EditorApp::new`
    /// pushes these actions into the inbox in this order, so the reducer has the
    /// policy before anything asks for a walk. The watcher starts after the ignore
    /// file is seeded, so seeding it does not look like an external change.
    pub(crate) fn boot(root: PathBuf) -> (Self, Vec<Action>) {
        let mut policy = ScanPolicy::default();
        policy.ignore = ignore::load_or_seed(&root);

        let watcher = match watcher::Watcher::new(&root, &policy) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                // Watching must degrade, not abort the editor: the tree loses
                // automatic refresh and keeps everything else.
                kairos_log::warn!(
                    target: "kairos_editor",
                    "project watcher: cannot watch {}: {error}",
                    root.display()
                );
                None
            }
        };

        let service = Self {
            mode: Mode::Background,
            watcher,
            scan: None,
            records: None,
            tag_load: None,
            tag_write: None,
            trash: Vec::new(),
        };
        let actions = vec![
            Action::Project(ProjectAction::PolicyLoaded { policy }),
            Action::Project(ProjectAction::ScanRequested {
                reason: ScanReason::Startup,
                focus: None,
            }),
        ];
        (service, actions)
    }

    /// A service that answers scans on the calling thread and watches nothing.
    /// For unit tests: same walk, no scheduler and no filesystem events.
    #[cfg(test)]
    pub(crate) fn inline() -> Self {
        Self {
            mode: Mode::Inline,
            watcher: None,
            scan: None,
            records: None,
            tag_load: None,
            tag_write: None,
            trash: Vec::new(),
        }
    }

    /// Host work that completed since the last frame, as actions plus the
    /// watcher's changed paths for thumbnail invalidation.
    ///
    /// Drained once per frame in `EditorApp::begin_frame`. A scan that is still
    /// running stays in `self.scan`; a finished one becomes its completion, and
    /// the watcher may add a rescan request after it. Completions and requests
    /// travel the same inbox as UI actions, in arrival order. A watcher report
    /// also returns its project-relative paths so only their previews refresh.
    pub(crate) fn poll(&mut self, _now: Instant) -> ProjectPoll {
        let mut actions = Vec::new();

        if let Some(job) = self.scan.take() {
            match job.result.try_recv() {
                Ok(result) => actions.push(completion(result)),
                Err(TryRecvError::Empty) => self.scan = Some(job),
                Err(TryRecvError::Disconnected) => {
                    // The thread died without sending (a panic in the walk).
                    // Answering with a visible failure keeps the slice from being
                    // stuck in `running` forever.
                    actions.push(Action::Project(ProjectAction::Scanned {
                        generation: job.generation,
                        entries: Vec::new(),
                        truncated: false,
                        elapsed_ms: 0,
                        library_nodes: 0,
                        errors: vec![String::from("the scan thread stopped without a result")],
                    }));
                }
            }
        }

        if let Some(job) = self.records.take() {
            match job.poll() {
                Ok(action) => actions.push(action),
                Err(pending) => self.records = Some(pending),
            }
        }
        if let Some(job) = self.tag_load.take() {
            match job.result.try_recv() {
                Ok((files, errors)) => actions.push(Action::Project(ProjectAction::TagsLoaded {
                    generation: job.generation,
                    files,
                    errors,
                })),
                Err(TryRecvError::Empty) => self.tag_load = Some(job),
                Err(TryRecvError::Disconnected) => {
                    actions.push(Action::Project(ProjectAction::TagsLoaded {
                        generation: job.generation,
                        files: Vec::new(),
                        errors: vec![String::from("the tag-load thread stopped without a result")],
                    }));
                }
            }
        }
        if let Some(job) = self.tag_write.take() {
            match job.result.try_recv() {
                Ok((updates, error)) => {
                    actions.push(Action::Project(ProjectAction::TagWriteCompleted {
                        generation: job.generation,
                        updates,
                        error,
                    }))
                }
                Err(TryRecvError::Empty) => self.tag_write = Some(job),
                Err(TryRecvError::Disconnected) => {
                    actions.push(Action::Project(ProjectAction::TagWriteCompleted {
                        generation: job.generation,
                        updates: Vec::new(),
                        error: Some(String::from(
                            "the tag-write thread stopped without a result",
                        )),
                    }));
                }
            }
        }

        // A delete finishes on its own thread; the answer is an ordinary
        // completion, so the reducer cannot tell it from a synchronous one.
        let mut still_running = Vec::with_capacity(self.trash.len());
        for job in self.trash.drain(..) {
            match job.result.try_recv() {
                Ok(result) => actions.push(fs_completion(job.op, result)),
                Err(TryRecvError::Empty) => still_running.push(job),
                Err(TryRecvError::Disconnected) => actions.push(fs_completion(
                    job.op,
                    Err(String::from("the delete thread stopped without a result")),
                )),
            }
        }
        self.trash = still_running;

        let mut changed_paths = Vec::new();
        if let Some(watcher) = &self.watcher
            && let Some(changed) = watcher.take_changes()
        {
            let tag_files = changed
                .iter()
                .filter_map(|path| path.as_str().strip_suffix(".meta"))
                .filter_map(|path| RelPath::parse(path).ok())
                .collect::<Vec<_>>();
            actions.push(Action::Project(ProjectAction::RecordsChanged(
                changed.clone(),
            )));
            changed_paths = changed;
            actions.push(Action::Project(ProjectAction::ScanRequested {
                reason: ScanReason::ExternalChange,
                focus: None,
            }));
            if !tag_files.is_empty() {
                actions.push(Action::Project(ProjectAction::TagFilesChanged {
                    files: tag_files,
                }));
            }
        }

        ProjectPoll {
            actions,
            changed_paths,
        }
    }

    /// Execute one effect, returning the actions it produced immediately.
    ///
    /// A background scan produces nothing here: its completion arrives through
    /// [`Self::poll`] on a later frame. Inline mode answers directly, which is what
    /// keeps the request → effect → completion protocol testable without timing.
    pub(crate) fn execute(&mut self, effect: ProjectEffect, _now: Instant) -> Vec<Action> {
        match effect {
            ProjectEffect::LoadRecords {
                root,
                generation,
                paths,
            } => {
                #[cfg(test)]
                if self.mode == Mode::Inline {
                    return vec![references::inline(&root, generation, paths)];
                }
                match references::Job::start(root, generation, paths) {
                    Ok(job) => {
                        self.records = Some(job);
                        vec![]
                    }
                    Err(action) => vec![action],
                }
            }
            ProjectEffect::Scan {
                root,
                policy,
                generation,
            } => {
                self.records = None;
                // A newer request supersedes the old walk: let it stop early.
                if let Some(previous) = self.scan.take() {
                    previous.cancel.store(true, Ordering::Relaxed);
                }
                match self.mode {
                    #[cfg(test)]
                    Mode::Inline => {
                        let cancel = AtomicBool::new(false);
                        let result = scanner::scan(&root, &policy, generation, &cancel);
                        vec![completion(result)]
                    }
                    Mode::Background => {
                        let cancel = Arc::new(AtomicBool::new(false));
                        let thread_cancel = Arc::clone(&cancel);
                        let (sender, result) = mpsc::channel();
                        let spawned = std::thread::Builder::new()
                            .name(String::from("project-scan"))
                            .spawn(move || {
                                let result =
                                    scanner::scan(&root, &policy, generation, &thread_cancel);
                                // A dropped receiver means the scan was
                                // superseded or the editor exited.
                                let _ = sender.send(result);
                            });
                        match spawned {
                            Ok(_thread) => {
                                self.scan = Some(ScanJob {
                                    generation,
                                    cancel,
                                    result,
                                });
                                Vec::new()
                            }
                            Err(error) => {
                                kairos_log::warn!(
                                    target: "kairos_editor",
                                    "project scan: cannot start the scan thread: {error}"
                                );
                                vec![Action::Project(ProjectAction::Scanned {
                                    generation,
                                    entries: Vec::new(),
                                    truncated: false,
                                    elapsed_ms: 0,
                                    library_nodes: 0,
                                    errors: vec![format!("cannot start the scan thread: {error}",)],
                                })]
                            }
                        }
                    }
                }
            }
            // Opening is not the project's state: the host hands the file to the
            // OS and only reports the failure back. Synchronous on purpose —
            // `that_detached` does not block on the spawned program, and an
            // error means the OS refused to start one at all (M5 replaces this
            // with the typed `OpenWith` dispatch, IDE detection included).
            //
            // Create, rename and move are synchronous: one syscall each, so the
            // completion is ready before the effect returns. Delete is the one
            // operation that gets a worker thread — the OS recycle bin is a COM
            // shell call on Windows and can take hundreds of milliseconds on a
            // big directory, and the `trash` crate initialises the COM apartment
            // of the thread it runs on, which is a mode the host's own thread
            // should not be switched into.
            ProjectEffect::Fs(op) => {
                if matches!(&op.kind, FsOpKind::Trash { .. }) {
                    self.execute_trash(op)
                } else {
                    let result = fs::execute(&op.root, &op.companions, &op.kind);
                    if let Err(error) = &result {
                        kairos_log::warn!(target: "kairos_editor", "project {op_id}: {error}", op_id = op.id);
                    }
                    vec![fs_completion(op.id, result)]
                }
            }
            ProjectEffect::Reveal { root, path } => {
                let absolute = root.join(path.as_str());
                match kairos_editor_platform::shell::reveal_in_file_manager(&absolute) {
                    Ok(()) => Vec::new(),
                    Err(error) => vec![Action::Project(ProjectAction::Failed {
                        message: format!("cannot reveal {}: {error}", absolute.display()),
                    })],
                }
            }
            ProjectEffect::Open {
                root,
                path,
                target,
                intent,
            } => {
                let absolute = root.join(path.as_str());
                crate::external_launchers::launch::open(&absolute, &target, intent)
            }
            ProjectEffect::LoadTags {
                root,
                generation,
                files,
            } => self.execute_tag_load(root, generation, files),
            ProjectEffect::WriteTags {
                root,
                expected,
                generation,
                files,
                tag,
                attach,
            } => self.execute_tag_write(root, generation, files, tag, attach, expected),
            // The drag-out is started by the app's EffectExecutor, which owns
            // the window handle the OS drag session needs; this service is
            // never handed it.
            ProjectEffect::DragOut { .. } => Vec::new(),
        }
    }

    /// Read one batch of `.meta` files, answering through the normal reducer
    /// action. Inline mode is what the ProjectService protocol tests use;
    /// production puts the parse off the frame thread.
    fn execute_tag_load(
        &mut self,
        root: PathBuf,
        generation: u64,
        files: Vec<RelPath>,
    ) -> Vec<Action> {
        match self.mode {
            #[cfg(test)]
            Mode::Inline => {
                let (updates, errors) = tag_io::read_tags(&root, &files);
                vec![Action::Project(ProjectAction::TagsLoaded {
                    generation,
                    files: updates,
                    errors,
                })]
            }
            Mode::Background => {
                let (sender, result) = mpsc::channel();
                let spawned = std::thread::Builder::new()
                    .name(String::from("project-tag-load"))
                    .spawn(move || {
                        let (updates, errors) = tag_io::read_tags(&root, &files);
                        let _ = sender.send((updates, errors));
                    });
                match spawned {
                    Ok(_) => {
                        self.tag_load = Some(TagLoadJob { generation, result });
                        Vec::new()
                    }
                    Err(error) => vec![Action::Project(ProjectAction::TagsLoaded {
                        generation,
                        files: Vec::new(),
                        errors: vec![format!("cannot start the tag-load thread: {error}")],
                    })],
                }
            }
        }
    }

    fn execute_tag_write(
        &mut self,
        root: PathBuf,
        generation: u64,
        files: Vec<RelPath>,
        tag: TagPath,
        attach: bool,
        expected: tag_io::ExpectedAssets,
    ) -> Vec<Action> {
        match self.mode {
            #[cfg(test)]
            Mode::Inline => {
                let (updates, error) =
                    tag_io::write_checked(&root, &files, &tag, attach, &expected);
                vec![Action::Project(ProjectAction::TagWriteCompleted {
                    generation,
                    updates,
                    error,
                })]
            }
            Mode::Background => {
                let (sender, result) = mpsc::channel();
                let spawned = std::thread::Builder::new()
                    .name(String::from("project-tag-write"))
                    .spawn(move || {
                        let (updates, error) =
                            tag_io::write_checked(&root, &files, &tag, attach, &expected);
                        let _ = sender.send((updates, error));
                    });
                match spawned {
                    Ok(_) => {
                        self.tag_write = Some(TagWriteJob { generation, result });
                        Vec::new()
                    }
                    Err(error) => vec![Action::Project(ProjectAction::TagWriteCompleted {
                        generation,
                        updates: Vec::new(),
                        error: Some(format!("cannot start the tag-write thread: {error}")),
                    })],
                }
            }
        }
    }

    /// Start (or, in tests, run) the one operation that leaves the frame thread.
    ///
    /// The worker owns the request and answers with an ordinary
    /// [`ProjectAction::FsCompleted`], so the reducer has one completion shape
    /// whether the host work was a syscall or a thread. The thread name is the
    /// only attribution a crash log gets, so it says what the thread was doing.
    fn execute_trash(&mut self, op: FsOp) -> Vec<Action> {
        match self.mode {
            #[cfg(test)]
            Mode::Inline => {
                let result = fs::execute(&op.root, &op.companions, &op.kind);
                if let Err(error) = &result {
                    kairos_log::warn!(target: "kairos_editor", "project {op_id}: {error}", op_id = op.id);
                }
                vec![fs_completion(op.id, result)]
            }
            Mode::Background => {
                let FsOp {
                    id,
                    root,
                    companions,
                    kind,
                } = op;
                let (sender, result) = mpsc::channel();
                let spawned = std::thread::Builder::new()
                    .name(String::from("project-trash"))
                    .spawn(move || {
                        // The `trash` crate initialises this thread's platform
                        // state (on Windows, a COM apartment) itself, which is
                        // exactly why the call cannot share the host's thread.
                        let outcome = fs::execute(&root, &companions, &kind);
                        let _ = sender.send(outcome);
                    });
                match spawned {
                    Ok(_thread) => {
                        self.trash.push(TrashJob { op: id, result });
                        Vec::new()
                    }
                    Err(error) => {
                        kairos_log::warn!(
                            target: "kairos_editor",
                            "project {id}: cannot start the delete thread: {error}"
                        );
                        vec![fs_completion(
                            id,
                            Err(format!("cannot start the delete thread: {error}")),
                        )]
                    }
                }
            }
        }
    }
}

/// The completion for one file operation, whichever host path ran it.
fn fs_completion(op: FsOpId, result: Result<FsOutcome, String>) -> Action {
    Action::Project(ProjectAction::FsCompleted { op, result })
}

/// Turn a finished walk into the completion the reducer expects.
fn completion(result: scanner::ScanResult) -> Action {
    Action::Project(ProjectAction::Scanned {
        generation: result.generation,
        entries: result.entries,
        truncated: result.truncated,
        elapsed_ms: result.elapsed_ms,
        library_nodes: result.library_nodes,
        errors: result.errors,
    })
}
#[cfg(test)]
mod tag_service_tests {
    use super::*;
    use kairos_editor_core::project::TagPath;
    use std::time::Instant;

    #[test]
    fn inline_tag_service_reads_and_writes_through_the_normal_actions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("combat.rs"), b"fn tick() {}").unwrap();
        std::fs::write(
            root.join("combat.rs.meta"),
            b"(tags: [\"CombatSystem/Buffer\"])",
        )
        .unwrap();
        let mut service = ProjectService::inline();
        let path = RelPath::parse("combat.rs").unwrap();
        let actions = service.execute(
            ProjectEffect::LoadTags {
                root: root.clone(),
                generation: 9,
                files: vec![path.clone()],
            },
            Instant::now(),
        );
        assert!(matches!(
            actions.as_slice(),
            [Action::Project(ProjectAction::TagsLoaded {
                generation: 9,
                files,
                errors,
            })] if files[0].tags == vec![TagPath::parse("CombatSystem/Buffer").unwrap()]
                && errors.is_empty()
        ));

        let actions = service.execute(
            ProjectEffect::WriteTags {
                root,
                generation: 10,
                expected: Default::default(),
                files: vec![path],
                tag: TagPath::parse("CombatSystem/Cooldown").unwrap(),
                attach: true,
            },
            Instant::now(),
        );
        assert!(matches!(
            actions.as_slice(),
            [Action::Project(ProjectAction::TagWriteCompleted {
                generation: 10,
                updates,
                error: None,
            })] if updates[0].tags
                == vec![
                    TagPath::parse("CombatSystem/Buffer").unwrap(),
                    TagPath::parse("CombatSystem/Cooldown").unwrap(),
                ]
        ));
    }
}
