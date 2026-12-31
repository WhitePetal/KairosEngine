use super::{ColorLoad, Operation, RecordedGraph, RecordedPass, TextureSource, TextureVersion};

/// A use site, including the consuming pass label when applicable.
#[derive(Debug, PartialEq)]
pub enum TextureUse {
    Sample(String),
    ColorAttachment { pass: String, load: ColorLoad },
    CopySource(String),
    CopyDestination(String),
    Export,
    Present,
    SideEffect,
    Before(TextureVersion),
    After(TextureVersion),
}

/// A required ordering inside a cyclic component, with both access sites.
#[derive(Debug, PartialEq)]
pub enum CycleConstraint {
    Explicit {
        before: String,
        after: String,
    },
    Texture {
        texture: String,
        version: TextureVersion,
        before: TextureUse,
        after: TextureUse,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum RecordingError {
    #[error("{usage:?} requires a renderable color format, but {texture:?} uses {format:?}")]
    InvalidColorTarget {
        texture: String,
        format: crate::texture::TextureFormat,
        usage: TextureUse,
    },
    #[error("cannot load {version:?} in {pass:?} before its other readers finish")]
    LoadConflict {
        pass: String,
        version: TextureVersion,
    },
    #[error(
        "{usage:?} of imported {texture:?} {version:?} requires {required:?}, available {available:?}"
    )]
    MissingTextureUsage {
        texture: String,
        version: TextureVersion,
        usage: TextureUse,
        required: super::TextureUsages,
        available: super::TextureUsages,
    },
    #[error("whole-texture copy {pass:?} requires equal specifications, got {from:?} and {to:?}")]
    IncompatibleCopy {
        pass: String,
        from: super::TextureDesc,
        to: super::TextureDesc,
    },
    #[error("{usage:?} reads uninitialized {texture:?} {version:?}")]
    UninitializedRead {
        texture: String,
        version: TextureVersion,
        usage: TextureUse,
    },
    #[error(
        "pass {pass:?} samples {texture:?} {version:?} while writing it as a color attachment ({load:?}). Use an explicit copy or a separate target"
    )]
    AccessConflict {
        pass: String,
        texture: String,
        version: TextureVersion,
        load: ColorLoad,
    },
    #[error("{usage:?} references {texture:?} {version:?} from an unsubmitted command")]
    MissingProducer {
        texture: String,
        version: TextureVersion,
        usage: TextureUse,
    },
    #[error(
        "cyclic pass order: {constraints:?}. Change the order or preserve old contents with an explicit copy or a separate target"
    )]
    Cycle { constraints: Vec<CycleConstraint> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadAccess {
    Sample,
    Load,
    CopySource,
}

impl RecordedPass {
    /// Only accesses that consume existing contents. This list drives
    /// validation, retention, ordering and lifetime calculation.
    pub fn reads(&self) -> impl Iterator<Item = (TextureVersion, ReadAccess)> + '_ {
        let (samples, extra): (&[_], _) = match &self.operation {
            Operation::Render { load, samples, .. } => (
                samples,
                match load {
                    ColorLoad::Load => Some((self.previous, ReadAccess::Load)),
                    ColorLoad::Clear(_) => None,
                },
            ),
            Operation::Copy { source } => (&[], Some((*source, ReadAccess::CopySource))),
        };
        samples
            .iter()
            .map(|&sample| (sample, ReadAccess::Sample))
            .chain(extra)
    }

    pub(super) fn read_site(&self, access: ReadAccess) -> TextureUse {
        match access {
            ReadAccess::Sample => TextureUse::Sample(self.label.clone()),
            ReadAccess::Load => self.write_site(),
            ReadAccess::CopySource => TextureUse::CopySource(self.label.clone()),
        }
    }

    pub(super) fn write_site(&self) -> TextureUse {
        match self.operation {
            Operation::Render { load, .. } => TextureUse::ColorAttachment {
                pass: self.label.clone(),
                load,
            },
            Operation::Copy { .. } => TextureUse::CopyDestination(self.label.clone()),
        }
    }
}

impl RecordedGraph {
    // Check the complete recording, including declared but unused samples.
    // Overwrites also reference their predecessor for storage ordering.
    pub(super) fn check_references(&self) -> Result<(), RecordingError> {
        for pass in self.commands().flat_map(|command| &command.passes) {
            for (input, access) in pass.reads() {
                if access == ReadAccess::Sample
                    && input.texture == pass.output.texture
                    && let Operation::Render { load, .. } = pass.operation
                {
                    return Err(RecordingError::AccessConflict {
                        pass: pass.label.clone(),
                        texture: self.textures[input.texture.index].label.clone(),
                        version: input,
                        load,
                    });
                }
                self.check_read(input, || pass.read_site(access))?;
            }
            self.check_version(pass.previous, || pass.write_site())?;
            if let Operation::Copy { source } = pass.operation {
                let from = self.textures[source.texture.index].desc;
                let to = self.textures[pass.output.texture.index].desc;
                if from != to {
                    return Err(RecordingError::IncompatibleCopy {
                        pass: pass.label.clone(),
                        from,
                        to,
                    });
                }
            }
        }
        for &output in self.exports() {
            self.check_read(output, || TextureUse::Export)?;
        }
        for &output in self.presents() {
            self.check_read(output, || TextureUse::Present)?;
        }
        for &output in &self.side_effects {
            self.check_version(output, || TextureUse::SideEffect)?;
        }
        for &(before, after) in &self.orders {
            self.check_version(before, || TextureUse::Before(after))?;
            self.check_version(after, || TextureUse::After(before))?;
        }
        Ok(())
    }

    fn check_read(
        &self,
        version: TextureVersion,
        usage: impl FnOnce() -> TextureUse,
    ) -> Result<(), RecordingError> {
        if version.source == TextureSource::Uninitialized {
            return Err(RecordingError::UninitializedRead {
                texture: self.textures[version.texture.index].label.clone(),
                version,
                usage: usage(),
            });
        }
        self.check_version(version, usage)
    }

    fn check_version(
        &self,
        version: TextureVersion,
        usage: impl FnOnce() -> TextureUse,
    ) -> Result<(), RecordingError> {
        if matches!(version.source, TextureSource::Pass(_)) && self.producer(version).is_none() {
            return Err(RecordingError::MissingProducer {
                texture: self.textures[version.texture.index].label.clone(),
                version,
                usage: usage(),
            });
        }
        Ok(())
    }
}
