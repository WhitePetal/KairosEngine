//! Physical storage for one scheduled queue. Assign only retained outputs.
//! Input lifetimes include their consuming task, even when it is their last use.

use std::collections::HashMap;

use super::{
    ColorLoad, Declaration, Operation, Origin, ReadAccess, RecordedPass, RecordingError,
    RecordingId, TextureDesc, TextureId, TextureUsages, TextureUse, TextureVersion, UseInterval,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PhysicalTextureId {
    recording: RecordingId,
    pub(super) index: usize,
}

/// Imports retain their original identity even after full overwrites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureBinding {
    Imported(TextureId),
    Transient(PhysicalTextureId),
}

/// One temporary object and the union of all its uses, including host needs.
#[derive(Debug)]
pub struct PhysicalTexture {
    pub id: PhysicalTextureId,
    pub desc: TextureDesc,
    pub usages: TextureUsages,
}

/// Estimates for graph-owned textures only. The sum of all planned objects
/// may exceed the simultaneous peak when unrelated formats are needed.
/// Byte counts exclude driver padding, tiling and allocator overhead.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextureMemory {
    pub allocated_bytes: u128,
    pub peak_textures: usize,
    pub peak_bytes: u128,
}

#[derive(Debug, Default)]
pub(super) struct AllocationPlan {
    pub physical: Vec<PhysicalTexture>,
    pub memory: TextureMemory,
    transient: HashMap<TextureVersion, PhysicalTextureId>,
}

/// Scratch state discarded after a single linear scan. Only completely
/// retired storage can appear in a free list.
#[derive(Default)]
struct Pool {
    free: HashMap<TextureDesc, Vec<PhysicalTextureId>>,
    active_bytes: u128,
    active_count: usize,
}

impl Pool {
    fn acquire(
        &mut self,
        plan: &mut AllocationPlan,
        recording: RecordingId,
        desc: TextureDesc,
    ) -> PhysicalTextureId {
        let bytes = desc.estimated_bytes();
        self.active_bytes += bytes;
        self.active_count += 1;
        plan.memory.peak_bytes = plan.memory.peak_bytes.max(self.active_bytes);
        plan.memory.peak_textures = plan.memory.peak_textures.max(self.active_count);
        if let Some(id) = self.free.get_mut(&desc).and_then(Vec::pop) {
            return id;
        }
        plan.memory.allocated_bytes += bytes;
        let id = PhysicalTextureId {
            recording,
            index: plan.physical.len(),
        };
        plan.physical.push(PhysicalTexture {
            id,
            desc,
            usages: TextureUsages::empty(),
        });
        id
    }

    fn release(&mut self, texture: &PhysicalTexture) {
        self.free.entry(texture.desc).or_default().push(texture.id);
        self.active_bytes -= texture.desc.estimated_bytes();
        self.active_count -= 1;
    }
}

impl AllocationPlan {
    pub fn binding(&self, version: TextureVersion, declaration: &Declaration) -> TextureBinding {
        match declaration.origin {
            Origin::Imported(_) => TextureBinding::Imported(version.texture),
            Origin::Transient => TextureBinding::Transient(self.transient[&version]),
        }
    }

    pub fn build(
        tasks: &[RecordedPass],
        intervals: &HashMap<TextureVersion, UseInterval>,
        textures: &[Declaration],
        exports: &[TextureVersion],
    ) -> Result<Self, RecordingError> {
        let mut plan = Self::default();
        let mut pool = Pool::default();
        let mut retire = vec![Vec::new(); tasks.len() + 1];
        for (position, task) in tasks.iter().enumerate() {
            let output = task.output;
            let declaration = &textures[output.texture.index];
            let load = matches!(
                task.operation,
                Operation::Render {
                    load: ColorLoad::Load,
                    ..
                }
            );
            if load && intervals[&task.previous].last != position {
                return Err(RecordingError::LoadConflict {
                    pass: task.label.clone(),
                    version: task.previous,
                });
            }
            if let Origin::Transient = declaration.origin {
                let id = if load {
                    // The legal attachment read is the old version's final use.
                    // The same object remains active throughout the transition.
                    plan.transient[&task.previous]
                } else {
                    pool.acquire(&mut plan, output.texture.recording, declaration.desc)
                };
                plan.transient.insert(output, id);
                retire[intervals[&output].last].push(output);
            }

            for (input, read) in task.reads() {
                let required = match read {
                    ReadAccess::Sample => TextureUsages::SAMPLE,
                    ReadAccess::Load => TextureUsages::COLOR_ATTACHMENT,
                    ReadAccess::CopySource => TextureUsages::COPY_SRC,
                };
                plan.require(textures, input, required, || task.read_site(read))?;
            }
            let write = match task.operation {
                Operation::Render { .. } => TextureUsages::COLOR_ATTACHMENT,
                Operation::Copy { .. } => TextureUsages::COPY_DST,
            };
            plan.require(textures, output, write, || task.write_site())?;

            // Retire only after all reads AND writes at this position. The
            // extra handoff bucket is deliberately never returned to the pool.
            for &version in &retire[position] {
                if load && version == task.previous {
                    continue;
                }
                let id = plan.transient[&version];
                pool.release(&plan.physical[id.index]);
            }
        }
        for &version in exports {
            let required = textures[version.texture.index].export_usages;
            plan.require(textures, version, required, || TextureUse::Export)?;
        }
        Ok(plan)
    }

    fn require(
        &mut self,
        textures: &[Declaration],
        version: TextureVersion,
        required: TextureUsages,
        site: impl FnOnce() -> TextureUse,
    ) -> Result<(), RecordingError> {
        let declaration = &textures[version.texture.index];
        if required.contains(TextureUsages::COLOR_ATTACHMENT)
            && !declaration.desc.format().is_color_target()
        {
            return Err(RecordingError::InvalidColorTarget {
                texture: declaration.label.clone(),
                format: declaration.desc.format(),
                usage: site(),
            });
        }
        match declaration.origin {
            Origin::Transient => {
                let id = self.transient[&version];
                self.physical[id.index].usages |= required;
            }
            Origin::Imported(available) => {
                if !available.contains(required) {
                    return Err(RecordingError::MissingTextureUsage {
                        texture: declaration.label.clone(),
                        version,
                        usage: site(),
                        required,
                        available,
                    });
                }
            }
        }
        Ok(())
    }
}
