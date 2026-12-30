use super::{AssetDatabase, Workspace};
use crate::project::{FileTags, ProjectError, RelPath, TagPath};
use crate::{Effect, ProjectEffect};

pub(crate) fn set_tag_requested(
    project: &mut Workspace,
    db: &mut AssetDatabase,
    paths: Vec<RelPath>,
    tag: TagPath,
    attach: bool,
) -> Vec<Effect> {
    if !db.tags.ready || db.tags.loading {
        return project.fail("the Tag index is still loading; try again when it is ready");
    }
    if db.tags.writing() {
        return project.fail("a Tag update is already in progress");
    }
    let tag = db.tags.index.canonical(&tag);
    let mut targets = super::TagTargets::new();
    for path in paths {
        if !project.taggable(&path) {
            continue;
        }
        if !db.records.valid(&path) {
            return project.fail(format!("{path}: asset record is unavailable or ambiguous"));
        }
        if db.tags.index.contains(&path, &tag) == attach {
            continue;
        }
        let Some(facts) = db.records.facts(&path) else {
            return vec![];
        };
        targets.insert(path, facts.asset.clone());
    }
    if targets.is_empty() {
        return Vec::new();
    }
    db.tags.write_generation = db.tags.write_generation.wrapping_add(1);
    db.tags.targets = targets.clone();
    vec![Effect::Project(ProjectEffect::WriteTags {
        targets,
        root: project.root.to_owned(),
        generation: db.tags.write_generation,
        tag,
        attach,
    })]
}

pub(crate) fn tag_write_completed(
    project: &mut Workspace,
    db: &mut AssetDatabase,
    generation: u64,
    updates: Vec<FileTags>,
    error: Option<String>,
) -> Vec<Effect> {
    if !db.tags.writing() || generation != db.tags.write_generation {
        return Vec::new();
    }
    let targets = std::mem::take(&mut db.tags.targets);
    for file in updates {
        let Some(expected) = targets.get(&file.path) else {
            continue;
        };
        if db.records.facts(&file.path).map(|f| &f.asset) != Some(expected) {
            continue;
        }

        if db.tags.loading {
            db.refresh.written(&file.path, expected.clone());
        }
        db.tags.index.set_file_tags(file.path, file.tags);
    }
    if let Some(message) = error {
        *project.error = Some(ProjectError::new(format!("Tag update: {message}")));
    }
    Vec::new()
}
