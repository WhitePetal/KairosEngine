use std::marker::PhantomData;

use super::{ColorLoad, Draw, GraphTexture, GraphicsCommand, Operation, Scope, TextureVersion};

impl<'graph> GraphicsCommand<'graph> {
    /// Declare accesses, then record draws synchronously. Only IDs and
    /// instructions are retained. The closure may borrow local data.
    pub fn render_pass(
        &mut self,
        label: impl Into<String>,
        record: impl for<'pass> FnOnce(RenderPass<'graph, 'pass>) -> RenderCommands<'pass>,
    ) -> GraphTexture<'graph> {
        let commands = record(RenderPass {
            samples: Vec::new(),
            graph: PhantomData,
            pass: PhantomData,
        });
        self.write(
            label.into(),
            commands.target,
            Operation::Render {
                load: commands.load,
                samples: commands.samples,
                draws: commands.draws,
            },
        )
    }
}

/// The declaration phase of one render pass.
pub struct RenderPass<'graph, 'pass> {
    samples: Vec<TextureVersion>,
    graph: Scope<'graph>,
    pass: Scope<'pass>,
}

/// Proof that this pass declared sampling access to a particular version.
///
/// Even an overlapping inner pass cannot use the outer pass's capability.
///
/// ```compile_fail
/// # use kairos_graphics::graphics_graph::recording::{ColorLoad::Load, GraphicsGraph};
/// # use kairos_graphics::graphics_graph::recording::{TextureDesc, TextureUsages};
/// # let desc = TextureDesc::d2([1, 1], kairos_graphics::texture::TextureFormat::Rgba8Unorm).unwrap();
/// GraphicsGraph::scope(|mut graph| {
///     let mut a = graph.create_command("A");
///     let mut b = graph.create_command("B");
///     let src = graph.import_texture("source", desc, TextureUsages::all());
///     let x = graph.import_texture("x", desc, TextureUsages::all());
///     let y = graph.import_texture("y", desc, TextureUsages::all());
///     a.render_pass("outer", |mut outer| {
///         let token = outer.sample(&src);
///         b.render_pass("inner", |inner| inner.color_attachment(y, Load).draw_sampled(token));
///         outer.color_attachment(x, Load)
///     });
/// });
/// ```
#[derive(Clone, Copy)]
pub struct SampledTexture<'pass> {
    version: TextureVersion,
    pass: Scope<'pass>,
}

impl<'graph, 'pass> RenderPass<'graph, 'pass> {
    pub fn sample(&mut self, texture: &GraphTexture<'graph>) -> SampledTexture<'pass> {
        self.samples.push(texture.version);
        SampledTexture {
            version: texture.version,
            pass: PhantomData,
        }
    }

    /// Declaring the single color target closes the access list. The pass
    /// always stores its output.
    pub fn color_attachment(
        self,
        target: GraphTexture<'graph>,
        load: ColorLoad,
    ) -> RenderCommands<'pass> {
        RenderCommands {
            target: target.version,
            load,
            samples: self.samples,
            draws: Vec::new(),
            pass: PhantomData,
        }
    }
}

/// Only capabilities issued during this pass can be used to record its draws.
pub struct RenderCommands<'pass> {
    target: TextureVersion,
    load: ColorLoad,
    samples: Vec<TextureVersion>,
    draws: Vec<Draw>,
    pass: Scope<'pass>,
}

impl<'pass> RenderCommands<'pass> {
    /// A raw texture is not a sampling declaration.
    ///
    /// ```compile_fail,E0308
    /// # use kairos_graphics::graphics_graph::recording::{ColorLoad::Load, GraphicsGraph};
    /// # use kairos_graphics::graphics_graph::recording::{TextureDesc, TextureUsages};
    /// # let desc = TextureDesc::d2([1, 1], kairos_graphics::texture::TextureFormat::Rgba8Unorm).unwrap();
    /// GraphicsGraph::scope(|mut graph| {
    ///     let mut cmd = graph.create_command("UI");
    ///     let color = graph.import_texture("color", desc, TextureUsages::all());
    ///     let atlas = graph.import_texture("atlas", desc, TextureUsages::all());
    ///     cmd.render_pass("UI", |p| p.color_attachment(color, Load).draw_sampled(&atlas));
    /// });
    /// ```
    pub fn draw_sampled(mut self, texture: SampledTexture<'pass>) -> Self {
        self.draws.push(Draw::Sampled(texture.version));
        self
    }
}
