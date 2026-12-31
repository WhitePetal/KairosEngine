//! CPU recording and compilation for the versioned graphics graph. The
//! legacy graph and its wgpu executor still use the types in the parent module.
//!
//! [Finish](GraphicsGraph::finish) to inspect the original commands or
//! [compile](GraphicsGraph::compile) directly to an ordered, culled plan.
//!
//! ```
//! use kairos_graphics::graphics_graph::recording::{ColorLoad::Load, GraphicsGraph, TextureDesc, TextureUsages};
//! use kairos_graphics::texture::TextureFormat;
//!
//! let desc = TextureDesc::d2([1280, 720], TextureFormat::Rgba8Unorm).unwrap();
//!
//! let plan = GraphicsGraph::scope(|mut graph| {
//!     let mut ui = graph.create_command("UI");
//!     let color = graph.import_texture("scene color", desc, TextureUsages::COLOR_ATTACHMENT);
//!     let atlas = graph.import_texture("atlas", desc, TextureUsages::SAMPLE);
//!     let color = ui.render_pass("Overlay", |mut pass| {
//!         let glyphs = pass.sample(&atlas);
//!         pass.color_attachment(color, Load).draw_sampled(glyphs)
//!     });
//!     graph.submit(ui);
//!     graph.export(color);
//!     graph.compile()
//! }).unwrap();
//! let overlay = plan.producer(plan.exports()[0]).unwrap();
//! assert_eq!(overlay.label, "Overlay");
//! ```

use std::{
    marker::PhantomData,
    sync::atomic::{AtomicU64, Ordering},
};

use kairos_color::Color;

mod allocation;
mod compile;
mod pass;
mod texture;
mod validation;
pub use allocation::{PhysicalTexture, PhysicalTextureId, TextureBinding, TextureMemory};
pub use compile::{CompiledGraph, UseInterval};
pub use pass::{RenderCommands, RenderPass, SampledTexture};
use texture::{Declaration, Origin};
pub use texture::{TextureDesc, TextureDescError, TextureUsages};
pub use validation::{CycleConstraint, ReadAccess, RecordingError, TextureUse};

#[cfg(test)]
mod allocation_test;
#[cfg(test)]
mod compile_test;
#[cfg(test)]
mod test;

// Each higher-ranked callback chooses a fresh lifetime. Invariance prevents
// shortening two different scopes to a common lifetime, even in nested calls.
type Scope<'id> = PhantomData<fn(&'id ()) -> &'id ()>;

/// The only writable handle to the current version of one logical texture.
///
/// A second update must take the handle returned by the first update.
///
/// ```compile_fail,E0382
/// # use kairos_graphics::graphics_graph::recording::{ColorLoad::Load, GraphicsGraph};
/// # use kairos_graphics::graphics_graph::recording::{TextureDesc, TextureUsages};
/// # let desc = TextureDesc::d2([1, 1], kairos_graphics::texture::TextureFormat::Rgba8Unorm).unwrap();
/// GraphicsGraph::scope(|mut graph| {
///     let mut cmd = graph.create_command("layers");
///     let color = graph.import_texture("color", desc, TextureUsages::all());
///     let first = cmd.render_pass("first", |p| p.color_attachment(color, Load));
///     cmd.render_pass("second", |p| p.color_attachment(color, Load));
/// });
/// ```
#[derive(Debug)]
pub struct GraphTexture<'graph> {
    version: TextureVersion,
    graph: Scope<'graph>,
}

/// Names a recorded pass for ordering and side effects, without preserving
/// write access to the version it produced.
///
/// ```compile_fail,E0521
/// # use kairos_graphics::graphics_graph::recording::{ColorLoad::Load, GraphicsGraph};
/// # use kairos_graphics::graphics_graph::recording::{TextureDesc, TextureUsages};
/// # let desc = TextureDesc::d2([1, 1], kairos_graphics::texture::TextureFormat::Rgba8Unorm).unwrap();
/// GraphicsGraph::scope(|mut outer| {
///     let mut cmd = outer.create_command("UI");
///     let color = outer.import_texture("color", desc, TextureUsages::all());
///     let color = cmd.render_pass("UI", |p| p.color_attachment(color, Load));
///     let pass = color.producer().unwrap();
///     GraphicsGraph::scope(|mut inner| inner.mark_side_effect(pass));
/// });
/// ```
#[derive(Clone, Copy, Debug)]
pub struct PassHandle<'graph> {
    output: TextureVersion,
    graph: Scope<'graph>,
}

impl<'graph> GraphTexture<'graph> {
    /// Initial contents do not have a producer in this graph.
    pub fn producer(&self) -> Option<PassHandle<'graph>> {
        match self.version.source {
            TextureSource::Pass(_) => Some(PassHandle {
                output: self.version,
                graph: PhantomData,
            }),
            TextureSource::Imported | TextureSource::Uninitialized => None,
        }
    }
}

// Inspection outlives the scope. Distinguish identical slot layouts when
// comparing owned recordings, with one atomic increment per graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RecordingId(u64);

impl RecordingId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("exhausted graphics recording IDs"),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureId {
    recording: RecordingId,
    index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct CommandId(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PassId {
    command: CommandId,
    index: usize,
}

/// Read-only metadata local to a recording. Cannot be used as a handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureVersion {
    pub texture: TextureId,
    pub source: TextureSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureSource {
    Uninitialized,
    Imported,
    Pass(PassId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorLoad {
    Load,
    Clear(Color),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Draw {
    Sampled(TextureVersion),
}

#[derive(Debug)]
pub enum Operation {
    Render {
        load: ColorLoad,
        samples: Vec<TextureVersion>,
        draws: Vec<Draw>,
    },
    Copy {
        source: TextureVersion,
    },
}

/// Every operation writes one version. Clear still advances the same texture
/// chain, even though it has no content dependency on the previous version.
/// In a compiled plan that predecessor may have been culled. Use
/// [reads](Self::reads) to enumerate the required inputs.
#[derive(Debug)]
pub struct RecordedPass {
    pub label: String,
    pub previous: TextureVersion,
    pub output: TextureVersion,
    pub operation: Operation,
}

#[derive(Debug)]
pub struct RecordedCommand {
    pub label: String,
    pub passes: Vec<RecordedPass>,
}

/// Owned recording. Command creation order carries no scheduling constraints.
#[derive(Debug)]
pub struct RecordedGraph {
    id: RecordingId,
    textures: Vec<Declaration>,
    commands: Vec<Option<RecordedCommand>>,
    exports: Vec<TextureVersion>,
    presents: Vec<TextureVersion>,
    side_effects: Vec<TextureVersion>,
    orders: Vec<(TextureVersion, TextureVersion)>,
}

impl RecordedGraph {
    fn pass(&self, id: PassId) -> &RecordedPass {
        &self.commands[id.command.0]
            .as_ref()
            .expect("validated command")
            .passes[id.index]
    }

    pub fn commands(&self) -> impl Iterator<Item = &RecordedCommand> + Clone {
        self.commands.iter().flatten()
    }

    pub fn exports(&self) -> &[TextureVersion] {
        &self.exports
    }

    pub fn presents(&self) -> &[TextureVersion] {
        &self.presents
    }

    pub fn texture_label(&self, texture: TextureId) -> Option<&str> {
        if texture.recording != self.id {
            return None;
        }
        self.textures.get(texture.index).map(|t| t.label.as_str())
    }

    pub fn producer(&self, version: TextureVersion) -> Option<&RecordedPass> {
        let TextureSource::Pass(id) = version.source else {
            return None;
        };
        let command = self.commands.get(id.command.0)?.as_ref()?;
        command
            .passes
            .get(id.index)
            .filter(|pass| pass.output == version)
    }
}

/// Frame-local namespace. Only the owned recording survives the scope.
pub struct GraphicsGraph<'graph> {
    recording: RecordedGraph,
    graph: Scope<'graph>,
}

impl<'graph> GraphicsGraph<'graph> {
    /// Each scope owns a distinct namespace, even if all slot numbers match.
    ///
    /// ```compile_fail,E0521
    /// # use kairos_graphics::graphics_graph::recording::GraphicsGraph;
    /// # use kairos_graphics::graphics_graph::recording::{TextureDesc, TextureUsages};
    /// # let desc = TextureDesc::d2([1, 1], kairos_graphics::texture::TextureFormat::Rgba8Unorm).unwrap();
    /// GraphicsGraph::scope(|mut outer| {
    ///     let color = outer.import_texture("color", desc, TextureUsages::all());
    ///     GraphicsGraph::scope(|mut inner| inner.export(color));
    /// });
    /// ```
    pub fn scope<R>(record: impl for<'g> FnOnce(GraphicsGraph<'g>) -> R) -> R {
        record(GraphicsGraph {
            recording: RecordedGraph {
                id: RecordingId::next(),
                textures: Vec::new(),
                commands: Vec::new(),
                exports: Vec::new(),
                presents: Vec::new(),
                side_effects: Vec::new(),
                orders: Vec::new(),
            },
            graph: PhantomData,
        })
    }

    /// Declare an uninitialized texture. Its first writer must clear it or
    /// overwrite it with a copy before the contents can be read.
    pub fn create_texture(
        &mut self,
        label: impl Into<String>,
        desc: TextureDesc,
    ) -> GraphTexture<'graph> {
        self.texture(label.into(), desc, Origin::Transient)
    }

    /// The host owns the storage across all updates, including full overwrites.
    /// Declare the actual capabilities of that storage, not the intended reads.
    pub fn import_texture(
        &mut self,
        label: impl Into<String>,
        desc: TextureDesc,
        available: TextureUsages,
    ) -> GraphTexture<'graph> {
        self.texture(label.into(), desc, Origin::Imported(available))
    }

    /// Derivation copies concrete values and creates no scheduling dependency.
    pub fn texture_desc(&self, texture: &GraphTexture<'graph>) -> TextureDesc {
        self.recording.textures[texture.version.texture.index].desc
    }

    fn texture(
        &mut self,
        label: String,
        desc: TextureDesc,
        origin: Origin,
    ) -> GraphTexture<'graph> {
        let texture = TextureId {
            recording: self.recording.id,
            index: self.recording.textures.len(),
        };
        let source = match origin {
            Origin::Transient => TextureSource::Uninitialized,
            Origin::Imported(_) => TextureSource::Imported,
        };
        self.recording.textures.push(Declaration {
            label,
            desc,
            origin,
            export_usages: TextureUsages::empty(),
        });
        GraphTexture {
            version: TextureVersion { texture, source },
            graph: PhantomData,
        }
    }

    pub fn create_command(&mut self, label: impl Into<String>) -> GraphicsCommand<'graph> {
        // Reserve the slot now so a consumer can refer to a pass before
        // its command is submitted. Unused commands may be dropped.
        let id = CommandId(self.recording.commands.len());
        self.recording.commands.push(None);
        GraphicsCommand {
            id,
            recording: RecordedCommand {
                label: label.into(),
                passes: Vec::new(),
            },
            graph: PhantomData,
        }
    }

    /// Submit once, to the graph that created this command.
    ///
    /// ```compile_fail,E0382
    /// # use kairos_graphics::graphics_graph::recording::GraphicsGraph;
    /// GraphicsGraph::scope(|mut graph| {
    ///     let cmd = graph.create_command("main");
    ///     graph.submit(cmd);
    ///     graph.submit(cmd);
    /// });
    /// ```
    ///
    /// ```compile_fail,E0521
    /// # use kairos_graphics::graphics_graph::recording::GraphicsGraph;
    /// GraphicsGraph::scope(|mut outer| {
    ///     let cmd = outer.create_command("main");
    ///     GraphicsGraph::scope(|mut inner| inner.submit(cmd));
    /// });
    /// ```
    pub fn submit(&mut self, command: GraphicsCommand<'graph>) {
        self.recording.commands[command.id.0] = Some(command.recording);
    }

    pub fn export(&mut self, texture: GraphTexture<'graph>) {
        self.export_for(texture, TextureUsages::empty());
    }

    /// Preserve the result through handoff and include the host's subsequent
    /// accesses in the storage requirements. This never inserts a copy.
    pub fn export_for(&mut self, texture: GraphTexture<'graph>, required: TextureUsages) {
        self.recording.textures[texture.version.texture.index].export_usages = required;
        self.recording.exports.push(texture.version);
    }

    /// Declare the final contents needed by the host for presentation.
    pub fn present(&mut self, texture: GraphTexture<'graph>) {
        self.recording.presents.push(texture.version);
    }

    /// Keep this pass for its external effect even if its texture is never read.
    pub fn mark_side_effect(&mut self, pass: PassHandle<'graph>) {
        self.recording.side_effects.push(pass.output);
    }

    /// Enforce this order only when both passes survive content culling.
    pub fn order_before(&mut self, before: PassHandle<'graph>, after: PassHandle<'graph>) {
        self.recording.orders.push((before.output, after.output));
    }

    /// Inspect the original commands before culling or scheduling.
    pub fn finish(self) -> Result<RecordedGraph, RecordingError> {
        self.recording.check_references()?;
        Ok(self.recording)
    }

    /// Consume the recording and produce an ordered single-queue plan.
    ///
    /// ```compile_fail,E0382
    /// # use kairos_graphics::graphics_graph::recording::GraphicsGraph;
    /// GraphicsGraph::scope(|mut graph| {
    ///     let cmd = graph.create_command("late");
    ///     graph.compile().unwrap();
    ///     graph.submit(cmd);
    /// });
    /// ```
    pub fn compile(self) -> Result<CompiledGraph, RecordingError> {
        self.finish()?.compile()
    }
}

/// A one-shot command, independent of the borrow used to create it.
pub struct GraphicsCommand<'graph> {
    id: CommandId,
    recording: RecordedCommand,
    graph: Scope<'graph>,
}

impl<'graph> GraphicsCommand<'graph> {
    /// One explicit whole-texture copy. The destination is fully overwritten.
    pub fn copy_texture(
        &mut self,
        label: impl Into<String>,
        source: &GraphTexture<'graph>,
        destination: GraphTexture<'graph>,
    ) -> GraphTexture<'graph> {
        self.write(
            label.into(),
            destination.version,
            Operation::Copy {
                source: source.version,
            },
        )
    }

    fn write(
        &mut self,
        label: String,
        previous: TextureVersion,
        operation: Operation,
    ) -> GraphTexture<'graph> {
        let id = PassId {
            command: self.id,
            index: self.recording.passes.len(),
        };
        let output = TextureVersion {
            texture: previous.texture,
            source: TextureSource::Pass(id),
        };
        self.recording.passes.push(RecordedPass {
            label,
            previous,
            output,
            operation,
        });
        GraphTexture {
            version: output,
            graph: PhantomData,
        }
    }
}
