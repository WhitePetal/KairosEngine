//! Host side of the Game panel's render target.
//!
//! The Game panel only paints an egui texture id; the texture comes from the
//! legacy "thin playback layer": read the engine's [`GameView`] resource, build
//! one render pass over its draw list, and bind the colour attachment to egui.
//! This module owns that pass and the egui texture handle it produces.
//!
//! The handle cannot outlive its frame: every frame's graph creates a fresh
//! colour attachment, and the bind hands back a fresh egui texture id after
//! present. So a new bind is requested each frame and the previous handle is
//! dropped (which frees the previous egui texture) when the next one arrives.
//! With a non-renderable view (no Game panel open, size `0 × 0`) no pass is
//! built and any handle is dropped.

use egui::TextureId;
use kairos_engine::{
    Engine,
    graphics::{
        attachment::{Attachment, AttachmentLoadAction, AttachmentStoreAction},
        camera::CameraView,
        egui_texture_handle::EguiTextureHandle,
        graphics_graph::{
            GraphicsCommand,
            graphics_node::{ColorAttachmentBind, DepthAttachmentBind},
        },
        view_port::GameView,
    },
    math::float4x4,
};

/// Owns the Game panel's current egui texture and the pending bind request.
#[derive(Default)]
pub(crate) struct GameViewHost {
    /// The texture registered from the previous frame's present.
    texture: Option<EguiTextureHandle>,
    /// The bind request for the frame that is currently presenting.
    pending: Option<tokio::sync::oneshot::Receiver<EguiTextureHandle>>,
}

impl GameViewHost {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The egui texture the Game panel should paint this frame, if any.
    pub(crate) fn texture_id(&self) -> Option<TextureId> {
        self.texture.as_ref().map(EguiTextureHandle::id)
    }

    /// Take the handle the previous frame's present bound, without blocking.
    ///
    /// Called before the UI pass, so the panel paints this frame's texture.
    /// Receiving the new handle drops the old one, which sends its texture id
    /// back to the render pipeline to be freed.
    pub(crate) fn poll(&mut self) {
        let Some(receiver) = self.pending.as_mut() else {
            return;
        };
        match receiver.try_recv() {
            Ok(handle) => {
                self.texture = Some(handle);
                self.pending = None;
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
            // The graph was pruned (or its sender dropped): bind again next
            // frame instead of waiting forever for a handle that cannot come.
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => self.pending = None,
        }
    }

    /// Build this frame's Game view pass, or `None` when the view has no size.
    ///
    /// The command must be pushed before the egui command of the same frame:
    /// its `BindAttachmentToEgui` node registers the texture the next pass
    /// paints. The view projection and draw list are whatever the last
    /// `Extract` stage derived — during a pause they stay at the frame that
    /// was last simulated, which is the frozen image the Game panel shows.
    pub(crate) fn command(&mut self, engine: &Engine) -> Option<GraphicsCommand> {
        let view = engine.world.resource::<GameView>();
        let size = view.size;
        if !size.is_renderable() {
            // No Game panel is asking for a target: drop the handle and any
            // stale bind so reopening starts clean rather than painting a
            // texture from before the panel closed.
            self.texture = None;
            self.pending = None;
            return None;
        }

        let mut graphics_command = GraphicsCommand::new(16, 2, 4, 16);

        let clear_color = view.clear_color;
        let color = Attachment::new(
            Some("Game Panel Attachment"),
            size.width,
            size.height,
            kairos_engine::graphics::texture::TextureFormat::Rgba8Unorm,
        )
        .with_clear_color(clear_color);
        let depth = Attachment::new(
            Some("Game Panel DepthStencil"),
            size.width,
            size.height,
            kairos_engine::graphics::texture::TextureFormat::Depth24PlusStencil8,
        );
        let color_id = graphics_command.create_color_attachment(color);
        let color_bind = ColorAttachmentBind::new(
            color_id,
            AttachmentLoadAction::LoadClear,
            AttachmentStoreAction::Store,
        );
        let depth_id = graphics_command.create_depth_attachment(depth);
        let depth_bind = DepthAttachmentBind::new(
            depth_id,
            Some((
                AttachmentLoadAction::LoadClear,
                AttachmentStoreAction::Store,
            )),
            Some((
                AttachmentLoadAction::LoadClear,
                AttachmentStoreAction::Store,
            )),
        );

        // The view projection lives on the bound camera entity, not on the
        // view resource. `None` means no camera is bound (or the bound entity
        // is gone / derived nothing) — then clear only rather than drawing with
        // a stale matrix.
        let view_projection = view
            .camera
            .and_then(|camera| engine.world.entity(camera).get::<CameraView>())
            .and_then(|derived| derived.view_projection);
        let (view_projection, draws) = match view_projection {
            Some(view_projection) => (view_projection, view.draws.as_slice()),
            None => (float4x4::IDENTITY, &[][..]),
        };
        let view_projection_id = graphics_command.set_view_projection_matrix(view_projection);

        graphics_command.begin_render_pass(
            Some("Game Panel Render Pass"),
            vec![color_bind],
            Some(depth_bind),
            view_projection_id,
            draws.len(),
        );
        for draw in draws {
            graphics_command.draw(
                draw.mesh.clone(),
                draw.material.clone(),
                draw.local_to_world,
            );
        }
        graphics_command.end_render_pass();

        // One bind in flight at a time: the receiver becomes `None` in `poll`
        // once the previous present has delivered its handle.
        if self.pending.is_none() {
            let (sender, receiver) = tokio::sync::oneshot::channel();
            graphics_command.bind_attachment_to_egui(color_id, sender);
            self.pending = Some(receiver);
        }

        Some(graphics_command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_engine::graphics::view_port::ViewportSize;

    #[test]
    fn no_command_is_built_while_the_view_is_closed() {
        let mut host = GameViewHost::new();
        let engine = Engine::headless();

        assert!(host.command(&engine).is_none());
        assert!(host.texture_id().is_none());
    }

    #[test]
    fn a_sized_view_builds_a_render_pass_and_requests_a_bind() {
        let mut host = GameViewHost::new();
        let mut engine = Engine::headless();
        engine.world.resource_mut::<GameView>().size = ViewportSize::new(640, 360);

        let command = host.command(&engine).expect("a renderable view");

        assert!(command.attachments.len() == 1);
        assert_eq!(command.attachments[0].width, 640);
        assert_eq!(command.attachments[0].height, 360);
        assert!(
            command.nodes.iter().any(|node| matches!(
                node,
                kairos_engine::graphics::graphics_graph::graphics_node::GraphNode::BindAttachmentToEgui(_)
            )),
            "the pass binds its colour attachment to egui"
        );
    }
}
