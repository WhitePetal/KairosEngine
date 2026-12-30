//! Exercise the production scanner, typed contracts, reducer and tag IO on
//! temporary assets. Holding a completion simulates an out-of-order worker.
use super::*;
use crate::project::ProjectService;
use kairos_editor_core::asset_database::{AssetAction, AssetIdentity};
use kairos_editor_core::inspector::InspectorAction;
use kairos_editor_core::project::SelectMode;
use kairos_editor_core::{
    EditorState, Effect, LayoutAction, PanelId, PanelInstanceId, ProjectState, reduce,
};
use kairos_editor_core::{
    ProjectAction, ProjectEffect,
    project::{ScanReason, TagPath},
};
use std::fs;
use std::time::Instant;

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
        self.scan(changes).expect("expected a record worker")
    }

    fn scan(&mut self, changes: &[&str]) -> Option<(Action, Vec<RelPath>)> {
        let reason = if changes.is_empty() {
            ScanReason::Manual
        } else {
            reduce(
                &mut self.state,
                Action::Assets(AssetAction::RecordsChanged(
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
                        let files = paths.iter().map(|request| request.path.clone()).collect();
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
        answer
    }

    fn refresh(&mut self, changes: &[&str]) {
        if let Some((done, _)) = self.scan(changes) {
            reduce(&mut self.state, done);
        }
        assert!(self.state.assets.records.ready());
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
        let b = self.state.inspector.binding(self.first, &self.state);
        reduce(
            &mut self.state,
            Action::Inspector(InspectorAction::ToggleLock(b)),
        );
    }
    fn key(&self, path: &str) -> AssetIdentity {
        self.state
            .assets
            .records
            .facts(&rel(path))
            .unwrap()
            .asset
            .clone()
            .unwrap()
    }
    fn locked(&self) -> Result<&RelPath, String> {
        self.state
            .inspector
            .paths(self.first, &self.state)
            .remove(0)
    }
}

#[test]
fn stored_edges_are_bidirectional_and_location_keeps_selection() {
    let mut f = Fixture::new();
    let mat = rel("demo_floor.mat");
    let index = &f.state.assets.records;
    assert_eq!(index.diagnostics, 0, "{index:?}");
    let tex = f.key("demo_floor.png");
    let shader = f.key("demo.wgsl");
    let audio = f.key("pad.ogg");
    assert_eq!(
        index.facts(&mat).unwrap().dependencies,
        vec![shader, tex.clone()]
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
    let binding = f.state.inspector.binding(f.first, &f.state);
    let effects = reduce(
        &mut f.state,
        Action::Inspector(InspectorAction::Locate {
            binding,
            target: tex,
        }),
    );
    assert!(matches!(effects.as_slice(), [Effect::Layout(_)]));
    assert_eq!(
        f.state.project.ping.as_ref().unwrap().1,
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
    assert_eq!(f.state.assets.records.referenced_by(key.guid).count(), 1);
}

#[test]
fn late_result_cannot_restore_removed_edges_or_hide_new_errors() {
    let mut f = Fixture::new();
    let tex = f.key("demo_floor.png");
    let (late, files) = f.start(&["demo_floor.mat"]);
    assert_eq!(files, [rel("demo_floor.mat")]);
    assert!(f.state.assets.records.resolve(&tex).is_err());
    fs::write(f.root.path().join("demo_floor.mat"), "broken[").unwrap();
    fs::write(f.root.path().join("pad.audio.meta"), "(").unwrap();
    f.refresh(&["pad.audio.meta"]);
    reduce(&mut f.state, late);
    let index = &f.state.assets.records;
    assert_eq!(index.referenced_by(tex.guid).count(), 0);
    assert_eq!(index.diagnostics, 2);
    assert!(index.facts(&rel("demo_floor.mat")).unwrap().error.is_some());
    assert!(index.facts(&rel("pad.audio.meta")).unwrap().asset.is_none());
    let (done, _) = f.start(&["demo_floor.mat"]);
    let Action::Assets(AssetAction::RecordsLoaded { generation, .. }) = done else {
        panic!()
    };
    reduce(
        &mut f.state,
        Action::Assets(AssetAction::RecordsLoaded {
            generation,
            result: Err("worker unavailable".into()),
        }),
    );
    assert!(!f.state.assets.records.ready());
    assert!(f.state.assets.records.error.is_some());
    f.refresh(&[]);
}

#[test]
fn locked_batch_tags_skip_folders_and_reject_a_replacement_before_write() {
    let mut f = Fixture::new();
    f.select(&["dest", "demo_floor.png", "pad.audio"]);
    f.toggle();
    reduce(&mut f.state, Action::Layout(LayoutAction::NewInspector));
    f.select(&["note.unknown"]);
    let binding = f.state.inspector.binding(f.first, &f.state);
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
    let ProjectEffect::WriteTags { targets, .. } = &write else {
        panic!()
    };
    assert_eq!(
        targets.keys().cloned().collect::<Vec<_>>(),
        [rel("demo_floor.png"), rel("pad.audio")]
    );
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
    assert!(f.state.assets.tags.index.contains(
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
    let binding = f.state.inspector.binding(f.first, &f.state);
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
    assert!(!f.state.assets.tags.writing());
}

#[test]
fn command_and_project_share_targets_but_ping_only_changes_navigation() {
    use kairos_editor_core::selection::{Identity, SelectionAction, Source};
    let mut f = Fixture::new();
    f.select(&["pad.audio", "note.unknown", "dest", "note.unknown"]);
    assert_eq!(f.state.selection.targets().len(), 3);
    assert_eq!(
        f.state.selection.primary().unwrap().identity,
        Identity::File
    );
    assert_eq!(f.state.selection.source(), Source::Project);
    let anchor = f.state.project.view.anchor.clone();
    let revision = f.state.selection.revision();
    for serial in 1..=2 {
        reduce(
            &mut f.state,
            Action::Project(ProjectAction::Ping {
                path: rel("pad.audio"),
            }),
        );
        assert_eq!(f.state.project.ping, Some((serial, rel("pad.audio"))));
        assert_eq!(f.state.project.view.anchor, anchor);
        assert_eq!(f.state.selection.revision(), revision);
    }
    f.toggle();
    let key = f.key("demo_floor.png");
    reduce(
        &mut f.state,
        Action::Selection(SelectionAction::SelectAsset(key.clone())),
    );
    assert_eq!(f.state.selection.source(), Source::Command);
    assert_eq!(
        f.state.selection.primary().unwrap().identity,
        Identity::Asset(key)
    );
    assert_eq!(
        f.state.project.view.selection,
        [rel("demo_floor.png")].into()
    );
    assert_eq!(f.state.inspector.paths(f.first, &f.state).len(), 3);
    f.toggle();
    assert_eq!(f.locked().unwrap(), &rel("demo_floor.png"));
    reduce(&mut f.state, Action::Selection(SelectionAction::Clear));
    assert!(f.state.selection.targets().is_empty());
    assert!(f.state.project.view.selection.is_empty());
    assert!(f.state.inspector.paths(f.first, &f.state).is_empty());
}

#[test]
fn following_a_guid_survives_an_external_move_but_not_replacement() {
    let mut f = Fixture::new();
    f.select(&["demo_floor.png"]);
    let root = f.root.path().to_owned();
    for ext in ["", ".meta"] {
        fs::rename(
            root.join(format!("demo_floor.png{ext}")),
            root.join(format!("dest/a.png{ext}")),
        )
        .unwrap();
    }
    f.refresh(&["dest/a.png"]);
    assert_eq!(f.locked().unwrap(), &rel("dest/a.png"));
    assert_eq!(f.state.project.view.selection, [rel("dest/a.png")].into());
    fs::copy(root.join("demo.wgsl.meta"), root.join("dest/a.png.meta")).unwrap();
    f.refresh(&["dest/a.png.meta"]);
    assert!(f.state.selection.targets().is_empty());
    assert!(f.state.project.view.selection.is_empty());
}

#[test]
fn delayed_records_promote_pending_files_and_drop_stale_bindings() {
    use kairos_editor_core::selection::Identity;
    let mut f = Fixture::new();
    let (done, _) = f.start(&["pad.audio"]);
    f.select(&["pad.audio"]);
    assert_eq!(
        f.state.selection.primary().unwrap().identity,
        Identity::PendingFile
    );
    let previous = f.state.inspector.binding(f.first, &f.state);
    f.toggle();
    assert!(!f.state.inspector.locked(f.first));
    reduce(&mut f.state, done);
    assert_eq!(
        f.state.selection.primary().unwrap().identity,
        Identity::Asset(f.key("pad.audio"))
    );
    reduce(
        &mut f.state,
        Action::Inspector(InspectorAction::ToggleLock(previous)),
    );
    assert!(!f.state.inspector.locked(f.first));
    let previous = f.state.inspector.binding(f.first, &f.state);
    f.toggle();
    f.toggle();
    reduce(
        &mut f.state,
        Action::Inspector(InspectorAction::ToggleLock(previous)),
    );
    assert!(!f.state.inspector.locked(f.first));
}

#[test]
fn one_sidecar_response_updates_identity_tags_and_edges_and_handles_removal() {
    let mut f = Fixture::new();
    let meta = f.root.path().join("note.unknown.meta");
    fs::write(&meta, r#"(tags:["Test/Name"])"#).unwrap();
    let (done, paths) = f.start(&["note.unknown.meta"]);
    assert_eq!(paths, [rel("note.unknown"), rel("note.unknown.meta")]);
    reduce(&mut f.state, done);
    let tag = TagPath::parse("Test/Name").unwrap();
    assert!(
        f.state
            .assets
            .tags
            .index
            .contains(&rel("note.unknown"), &tag)
    );
    fs::remove_file(meta).unwrap();
    f.refresh(&["note.unknown.meta"]);
    assert!(
        !f.state
            .assets
            .tags
            .index
            .contains(&rel("note.unknown"), &tag)
    );
    let key = f.key("demo_floor.png");
    let file = f.root.path().join("demo_floor.png.meta");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        file,
        text.replace("asset_type: \"texture\"", "asset_type: \"studio_texture\""),
    )
    .unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    let facts = f
        .state
        .assets
        .records
        .facts(&rel("demo_floor.png"))
        .unwrap();
    assert_eq!(facts.asset.as_ref().unwrap().guid, key.guid);
    assert!(
        facts
            .error
            .as_deref()
            .unwrap()
            .contains("Unknown asset type")
    );
    assert!(!f.state.assets.records.valid(&rel("demo_floor.png")));
}

#[test]
fn earlier_record_worker_cannot_revert_a_completed_tag_edit() {
    let mut f = Fixture::new();
    let tag = TagPath::parse("New").unwrap();
    let path = rel("note.unknown");
    let effects = reduce(
        &mut f.state,
        Action::Assets(AssetAction::SetTagRequested {
            paths: vec![path.clone()],
            tag: tag.clone(),
            attach: true,
        }),
    );
    let (old, _) = f.start(&["note.unknown"]);
    let [Effect::Project(write)] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    for action in f.host.execute(write.clone(), Instant::now()) {
        reduce(&mut f.state, action);
    }
    reduce(&mut f.state, old);
    assert!(f.state.assets.tags.index.contains(&path, &tag));
}

#[test]
fn resolving_duplicate_rows_deduplicates_inspector_and_preserves_primary() {
    let mut f = Fixture::new();
    let root = f.root.path().to_owned();
    for suffix in ["", ".meta"] {
        fs::copy(
            root.join(format!("demo_floor.png{suffix}")),
            root.join(format!("dest/other.png{suffix}")),
        )
        .unwrap();
    }
    f.refresh(&["dest/other.png"]);
    f.select(&["demo_floor.png", "dest/other.png"]);
    f.toggle();
    assert!(!f.state.inspector.locked(f.first));
    fs::remove_file(root.join("dest/other.png")).unwrap();
    fs::remove_file(root.join("dest/other.png.meta")).unwrap();
    f.refresh(&["dest/other.png"]);
    let path = rel("demo_floor.png");
    assert_eq!(f.state.selection.primary().unwrap().path, path);
    assert_eq!(f.state.project.view.anchor, Some(path.clone()));
    assert_eq!(f.state.inspector.paths(f.first, &f.state), [Ok(&path)]);
    f.toggle();
    assert_eq!(f.state.inspector.paths(f.first, &f.state), [Ok(&path)]);
}

#[test]
fn a_partial_tree_cannot_rebind_a_locked_guid_or_authorize_edits() {
    use kairos_editor_core::project::{NodeKind, ScanEntry};
    let mut f = Fixture::new();
    let key = f.key("demo_floor.png");
    f.select(&["demo_floor.png"]);
    f.toggle();
    let path = rel("copy.png");
    for suffix in ["", ".meta"] {
        fs::copy(
            f.root.path().join(format!("demo_floor.png{suffix}")),
            f.root.path().join(format!("copy.png{suffix}")),
        )
        .unwrap();
    }
    reduce(
        &mut f.state,
        Action::Project(ProjectAction::ScanRequested {
            reason: ScanReason::Manual,
            focus: None,
        }),
    );
    let generation = f.state.project.scan.generation;
    let effects = reduce(
        &mut f.state,
        Action::Project(ProjectAction::Scanned {
            generation,
            entries: vec![ScanEntry {
                path: path.clone(),
                kind: NodeKind::File,
            }],
            truncated: true,
            elapsed_ms: 1,
            library_nodes: 0,
            errors: vec![],
        }),
    );
    for effect in effects {
        let Effect::Project(job) = effect else {
            panic!()
        };
        for done in f.host.execute(job, Instant::now()) {
            reduce(&mut f.state, done);
        }
    }
    assert!(f.state.assets.records.resolve(&key).is_err());
    assert!(f.locked().unwrap_err().contains("Incomplete"));
    let effects = reduce(
        &mut f.state,
        Action::Assets(AssetAction::SetTagRequested {
            paths: vec![path],
            tag: TagPath::parse("ShouldNotWrite").unwrap(),
            attach: true,
        }),
    );
    assert!(effects.is_empty());
    // A full directory scan still cannot discard an identity it cannot read.
    let meta = f.root.path().join("demo_floor.png.meta");
    fs::write(&meta, "(").unwrap();
    f.refresh(&[]);
    assert!(f.locked().is_err());
    fs::remove_file(&meta).unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    assert_eq!(f.locked(), Ok(&rel("copy.png")));
}

#[test]
fn replacement_rejects_a_late_tag_acknowledgment_in_either_delivery_order() {
    for write_first in [false, true] {
        let mut f = Fixture::new();
        let path = rel("demo_floor.png");
        let tag = TagPath::parse("Old").unwrap();
        let effects = reduce(
            &mut f.state,
            Action::Assets(AssetAction::SetTagRequested {
                paths: vec![path.clone()],
                tag: tag.clone(),
                attach: true,
            }),
        );
        let [Effect::Project(write)] = effects.as_slice() else {
            panic!()
        };
        let ack = f.host.execute(write.clone(), Instant::now()).pop().unwrap();
        let root = f.root.path();
        fs::rename(
            root.join("demo.wgsl.meta"),
            root.join("demo_floor.png.meta"),
        )
        .unwrap();
        let (records, _) = f.start(&["demo_floor.png.meta", "demo.wgsl.meta"]);
        let actions = if write_first {
            [ack, records]
        } else {
            [records, ack]
        };
        for action in actions {
            reduce(&mut f.state, action);
        }
        assert!(!f.state.assets.tags.index.contains(&path, &tag));
        assert!(!f.state.assets.tags.writing());
    }
}

#[test]
fn a_transient_metadata_error_preserves_selection_and_tags_until_recovery_or_removal() {
    let mut f = Fixture::new();
    let path = rel("demo_floor.png");
    let meta = f.root.path().join("demo_floor.png.meta");
    let tag = TagPath::parse("Kept").unwrap();
    let effects = reduce(
        &mut f.state,
        Action::Assets(AssetAction::SetTagRequested {
            paths: vec![path.clone()],
            tag: tag.clone(),
            attach: true,
        }),
    );
    let [Effect::Project(write)] = effects.as_slice() else {
        panic!()
    };
    for action in f.host.execute(write.clone(), Instant::now()) {
        reduce(&mut f.state, action);
    }
    let original = fs::read(&meta).unwrap();
    f.select(&["demo_floor.png"]);
    let target = f.state.selection.primary().unwrap().clone();
    fs::write(&meta, "(").unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    assert_eq!(f.state.selection.primary(), Some(&target));
    assert!(f.state.assets.tags.index.contains(&path, &tag));
    assert!(!f.state.assets.records.valid(&path));
    fs::write(&meta, original).unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    assert_eq!(f.state.selection.primary(), Some(&target));
    assert!(f.state.assets.records.valid(&path));
    fs::remove_file(meta).unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    assert!(f.state.selection.targets().is_empty());
    assert!(!f.state.assets.tags.index.contains(&path, &tag));
}

#[test]
fn an_externally_renamed_range_anchor_follows_the_guid() {
    let mut f = Fixture::new();
    f.select(&["pad.audio"]);
    f.select(&["pad.audio", "demo_floor.png"]);
    assert_eq!(f.state.project.view.anchor, Some(rel("pad.audio")));
    let root = f.root.path();
    for suffix in ["", ".meta"] {
        fs::rename(
            root.join(format!("pad.audio{suffix}")),
            root.join(format!("dest/new.audio{suffix}")),
        )
        .unwrap();
    }
    f.refresh(&["dest/new.audio"]);
    assert_eq!(f.state.project.view.anchor, Some(rel("dest/new.audio")));
    assert_eq!(
        f.state.selection.primary().unwrap().path,
        rel("demo_floor.png")
    );
}

#[test]
fn adding_to_a_selection_during_a_sidecar_error_never_adopts_a_replacement() {
    let mut f = Fixture::new();
    let root = f.root.path().to_owned();
    f.select(&["demo_floor.png"]);
    let key = f.key("demo_floor.png");
    let sidecar = root.join("demo_floor.png.meta");
    fs::write(&sidecar, "(").unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    reduce(
        &mut f.state,
        Action::Project(ProjectAction::SelectContent {
            mode: SelectMode::Toggle,
            paths: vec![rel("note.unknown")],
        }),
    );
    assert!(
        f.state
            .selection
            .targets()
            .iter()
            .any(|t| t.identity == kairos_editor_core::selection::Identity::Asset(key.clone()))
    );
    fs::rename(root.join("demo.wgsl.meta"), sidecar).unwrap();
    f.refresh(&["demo_floor.png.meta", "demo.wgsl.meta"]);
    assert_eq!(
        f.state.inspector.paths(f.first, &f.state),
        [Ok(&rel("note.unknown"))]
    );
}

#[test]
fn unreadable_original_blocks_rebinding_to_an_apparent_unique_copy() {
    let mut f = Fixture::new();
    let root = f.root.path().to_owned();
    f.select(&["demo_floor.png"]);
    f.toggle();
    let meta = root.join("demo_floor.png.meta");
    fs::copy(&meta, root.join("copy.png.meta")).unwrap();
    fs::copy(root.join("demo_floor.png"), root.join("copy.png")).unwrap();
    fs::write(&meta, "(").unwrap();
    for _ in 0..2 {
        f.refresh(&["demo_floor.png.meta", "copy.png"]);
        assert!(f.locked().is_err());
        assert!(!f.state.assets.records.valid(&rel("copy.png")));
    }
    fs::remove_file(meta).unwrap();
    f.refresh(&["demo_floor.png.meta"]);
    assert_eq!(f.locked(), Ok(&rel("copy.png")));
}
