//! Exercise the production scanner, typed contracts, reducer and tag IO on
//! temporary assets. Holding a completion simulates an out-of-order worker.
use super::*;
use kairos_editor_core::inspector::InspectorAction;
use kairos_editor_core::project::SelectMode;
use kairos_editor_core::{
    EditorState, Effect, LayoutAction, PanelId, PanelInstanceId, ProjectState, reduce,
};
use std::fs;

fn rel(path: &str) -> RelPath {
    RelPath::parse(path).unwrap()
}

struct Fixture {
    root: tempfile::TempDir,
    state: EditorState,
    host: ProjectService,
    first: PanelInstanceId,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for (dir, name) in [
            ("materials", "demo_floor.mat"),
            ("textures", "demo_floor.png"),
            ("shaders", "demo.wgsl"),
            ("audios", "pad.audio"),
            ("audios", "pad.ogg"),
        ] {
            let base = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../res")
                .join(dir);
            for ext in ["", ".meta"] {
                let file = format!("{name}{ext}");
                fs::copy(base.join(&file), root.path().join(&file)).unwrap();
            }
        }
        fs::create_dir(root.path().join("dest")).unwrap();
        fs::write(root.path().join("note.unknown"), "test").unwrap();
        let mut state = EditorState::new();
        state.project = ProjectState::at(root.path());
        let first = state.layout.open(PanelId::INSPECTOR);
        let mut fixture = Self {
            root,
            state,
            host: ProjectService::inline(),
            first,
        };
        fixture.refresh(&[]);
        fixture
    }

    fn start(&mut self, changes: &[&str]) -> (Action, Vec<RelPath>) {
        let reason = if changes.is_empty() {
            ScanReason::Manual
        } else {
            reduce(
                &mut self.state,
                Action::Project(ProjectAction::RecordsChanged(
                    changes.iter().map(|s| rel(s)).collect(),
                )),
            );
            ScanReason::ExternalChange
        };
        let effects = reduce(
            &mut self.state,
            Action::Project(ProjectAction::ScanRequested {
                reason,
                focus: None,
            }),
        );
        let mut answer = None;
        for effect in effects {
            let Effect::Project(scan) = effect else {
                panic!()
            };
            for event in self.host.execute(scan, Instant::now()) {
                for request in reduce(&mut self.state, event) {
                    let Effect::Project(job) = request else {
                        panic!()
                    };
                    if let ProjectEffect::LoadRecords { paths, .. } = &job {
                        let files = paths.iter().map(|(p, _)| p.clone()).collect();
                        answer =
                            Some((self.host.execute(job, Instant::now()).pop().unwrap(), files));
                    } else {
                        for done in self.host.execute(job, Instant::now()) {
                            reduce(&mut self.state, done);
                        }
                    }
                }
            }
        }
        answer.expect("fixture changed files")
    }

    fn refresh(&mut self, changes: &[&str]) {
        let (done, _) = self.start(changes);
        reduce(&mut self.state, done);
        assert!(self.state.project.references.ready());
    }
    fn select(&mut self, paths: &[&str]) {
        reduce(
            &mut self.state,
            Action::Project(ProjectAction::SelectContent {
                paths: paths.iter().map(|path| rel(path)).collect(),
                mode: SelectMode::Replace,
            }),
        );
    }
    fn toggle(&mut self) {
        let b = self
            .state
            .inspector
            .binding(self.first, &self.state.project);
        reduce(
            &mut self.state,
            Action::Inspector(InspectorAction::ToggleLock(b)),
        );
    }
    fn key(&self, path: &str) -> AssetKey {
        self.state
            .project
            .references
            .facts(&rel(path))
            .unwrap()
            .asset
            .clone()
            .unwrap()
    }
    fn locked(&self) -> Result<&RelPath, String> {
        self.state
            .inspector
            .paths(self.first, &self.state.project)
            .remove(0)
    }
}

#[test]
fn stored_edges_are_bidirectional_and_location_keeps_selection() {
    let mut f = Fixture::new();
    let mat = rel("demo_floor.mat");
    let index = &f.state.project.references;
    assert_eq!(index.diagnostics, 0, "{index:?}");
    let tex = f.key("demo_floor.png");
    let shader = f.key("demo.wgsl");
    let audio = f.key("pad.ogg");
    assert_eq!(
        index.facts(&mat).unwrap().dependencies,
        [tex.clone(), shader].into()
    );
    assert_eq!(index.referenced_by(tex.guid).collect::<Vec<_>>(), [&mat]);
    assert_eq!(
        index.referenced_by(audio.guid).collect::<Vec<_>>(),
        [&rel("pad.audio")]
    );
    assert!(index.facts(&rel("note.unknown")).unwrap().asset.is_none());
    f.select(&["demo_floor.mat"]);
    f.toggle();
    f.select(&["note.unknown"]);
    let binding = f.state.inspector.binding(f.first, &f.state.project);
    let effects = reduce(
        &mut f.state,
        Action::Inspector(InspectorAction::Locate {
            binding,
            target: tex,
        }),
    );
    assert!(matches!(effects.as_slice(), [Effect::Layout(_)]));
    assert_eq!(
        f.state.inspector.reveal.as_ref().unwrap().1,
        rel("demo_floor.png")
    );
    assert_eq!(f.state.project.view.selection, [rel("note.unknown")].into());
    assert_eq!(f.locked().unwrap(), &mat);
    f.toggle();
    assert_eq!(f.locked().unwrap(), &rel("note.unknown"));
}

#[test]
fn locked_guid_survives_move_duplicate_deletion_and_recovery() {
    let mut f = Fixture::new();
    f.select(&["demo_floor.png"]);
    f.toggle();
    f.select(&["pad.audio"]);
    let root = f.root.path().to_owned();
    let meta = root.join("demo_floor.png.meta");
    let moved = root.join("dest/a.png.meta");
    let bytes = fs::read(&meta).unwrap();
    let key = f.key("demo_floor.png");
    fs::copy(root.join("demo_floor.png"), root.join("dest/a.png")).unwrap();
    fs::copy(&meta, &moved).unwrap();
    f.refresh(&["dest/a.png"]);
    assert!(f.locked().unwrap_err().contains("Duplicate"));
    fs::remove_file(&meta).unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    assert_eq!(f.locked().unwrap(), &rel("dest/a.png"));
    fs::write(
        &moved,
        String::from_utf8(bytes.clone())
            .unwrap()
            .replace("asset_type: \"texture\"", "asset_type: \"shader\""),
    )
    .unwrap();
    f.refresh(&["dest/a.png.meta"]);
    assert!(f.locked().unwrap_err().contains("found shader"));
    fs::remove_file(&moved).unwrap();
    f.refresh(&["dest/a.png.meta"]);
    assert!(f.locked().unwrap_err().contains("Missing"));
    fs::write(&meta, bytes).unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    assert_eq!(f.locked().unwrap(), &rel("demo_floor.png"));
    assert_eq!(
        f.state.project.references.referenced_by(key.guid).count(),
        1
    );
}

#[test]
fn late_result_cannot_restore_removed_edges_or_hide_new_errors() {
    let mut f = Fixture::new();
    let tex = f.key("demo_floor.png");
    let (late, files) = f.start(&["demo_floor.mat"]);
    assert_eq!(files, [rel("demo_floor.mat")]);
    assert!(f.state.project.references.resolve(&tex).is_err());
    fs::write(f.root.path().join("demo_floor.mat"), "broken[").unwrap();
    fs::write(f.root.path().join("pad.audio.meta"), "(").unwrap();
    f.refresh(&["pad.audio.meta"]);
    reduce(&mut f.state, late);
    let index = &f.state.project.references;
    assert_eq!(index.referenced_by(tex.guid).count(), 0);
    assert_eq!(index.diagnostics, 2);
    assert!(index.facts(&rel("demo_floor.mat")).unwrap().error.is_some());
    assert!(index.facts(&rel("pad.audio.meta")).unwrap().asset.is_none());
    let (done, _) = f.start(&["demo_floor.mat"]);
    let Action::Project(ProjectAction::RecordsLoaded { generation, .. }) = done else {
        panic!()
    };
    reduce(
        &mut f.state,
        Action::Project(ProjectAction::RecordsLoaded {
            generation,
            result: Err("worker unavailable".into()),
        }),
    );
    assert!(!f.state.project.references.ready());
    assert!(f.state.project.references.error.is_some());
    f.refresh(&[]);
}

#[test]
fn locked_batch_tags_skip_folders_and_reject_a_replacement_before_write() {
    let mut f = Fixture::new();
    f.select(&["dest", "demo_floor.png", "pad.audio"]);
    f.toggle();
    reduce(&mut f.state, Action::Layout(LayoutAction::NewInspector));
    f.select(&["note.unknown"]);
    let binding = f.state.inspector.binding(f.first, &f.state.project);
    let mut effects = reduce(
        &mut f.state,
        Action::Inspector(InspectorAction::SetTag {
            binding,
            tag: TagPath::parse("Scene/Ground").unwrap(),
            attach: true,
        }),
    );
    let Some(Effect::Project(write)) = effects.pop() else {
        panic!()
    };
    let ProjectEffect::WriteTags { files, .. } = &write else {
        panic!()
    };
    assert_eq!(files, &[rel("demo_floor.png"), rel("pad.audio")]);
    let replaced = f.root.path().join("pad.audio.meta");
    fs::copy(f.root.path().join("demo.wgsl.meta"), &replaced).unwrap();
    let before = fs::read(&replaced).unwrap();
    for event in f.host.execute(write, Instant::now()) {
        reduce(&mut f.state, event);
    }
    assert!(f.state.project.error.is_some());
    assert_eq!(before, fs::read(replaced).unwrap());
    assert!(!f.root.path().join("note.unknown.meta").exists());
    assert!(!f.root.path().join("dest.meta").exists());
    assert!(f.state.project.tags.index.contains(
        &rel("demo_floor.png"),
        &TagPath::parse("Scene/Ground").unwrap()
    ));
}

#[test]
fn stored_library_origin_tracks_external_move_and_removal() {
    use crate::asset_library::provenance::with_library_provenance;
    use kairos_engine::asset::project::LibraryProvenance;
    let mut f = Fixture::new();
    let root = f.root.path().to_owned();
    let asset = f.key("demo_floor.png");
    let library = kairos_editor_asset_library::LibraryId::new();
    let origin = LibraryProvenance {
        library: library.to_string(),
        library_name: "Fixture".into(),
        entry: asset.guid,
        base: "original".into(),
        revision: "v1".into(),
        source_base: None,
    };
    let meta = root.join("demo_floor.png.meta");
    let original = fs::read(&meta).unwrap();
    fs::write(&meta, with_library_provenance(&original, &origin).unwrap()).unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    let revision = f.state.asset_libraries.imported_assets.revision();
    assert_eq!(
        f.state
            .asset_libraries
            .provenance_for_path("demo_floor.png")
            .unwrap()
            .library,
        library
    );
    f.refresh(&["note.unknown"]);
    assert_eq!(f.state.asset_libraries.imported_assets.revision(), revision);
    fs::rename(root.join("demo_floor.png"), root.join("dest/brick.png")).unwrap();
    let moved = root.join("dest/brick.png.meta");
    fs::rename(&meta, &moved).unwrap();
    f.refresh(&["dest/brick.png"]);
    assert!(
        f.state
            .asset_libraries
            .provenance_for_path("demo_floor.png")
            .is_none()
    );
    assert_eq!(
        f.state
            .asset_libraries
            .provenance_for_path("dest/brick.png")
            .unwrap()
            .entry,
        asset.guid
    );
    fs::write(moved, original).unwrap();
    f.refresh(&["dest/brick.png.meta"]);
    assert!(f.state.asset_libraries.imported_assets.is_empty());
}

#[test]
fn relocking_rejects_tag_intents_from_the_previous_target() {
    let mut f = Fixture::new();
    f.select(&["demo_floor.png"]);
    f.toggle();
    let binding = f.state.inspector.binding(f.first, &f.state.project);
    f.toggle();
    f.select(&["pad.audio"]);
    f.toggle();
    assert!(
        reduce(
            &mut f.state,
            Action::Inspector(InspectorAction::SetTag {
                binding,
                tag: TagPath::parse("Old").unwrap(),
                attach: true
            })
        )
        .is_empty()
    );
    assert!(!f.state.project.tags.writing);
}
