use crate::texture::TextureFormat;
use strum::{EnumCount, EnumIter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, EnumIter, EnumCount)]
#[repr(usize)]
pub enum InternalAttachmentId {
    FrameBufferColorAttachment,
    FrameBufferDepthStencilAttachment,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum AttachmentLoadAction {
    /// Load the existing contents of the attachment.
    Load,
    /// Clear the attachment to a specified value.
    LoadClear,
    /// The contents of the attachment are undefined.
    DontCare,
}
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum AttachmentStoreAction {
    Store,
    /// The contents of the attachment are undefined after the pass.
    Discard,
}

/// The colour a `LoadClear` pass clears to before it starts drawing.
///
/// Linear RGBA, the same numbers `wgpu::Color` takes. The old render pipeline
/// hard-coded `[0.1, 0.2, 0.3, 1.0]` for every view; a view that wants a
/// different backdrop (the Game view's sky) sets its own on the attachment.
pub const DEFAULT_CLEAR_COLOR: [f64; 4] = [0.1, 0.2, 0.3, 1.0];

#[derive(Debug)]
pub struct Attachment {
    pub label: Option<&'static str>,
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub bind_internal_id: Option<InternalAttachmentId>,
    /// Colour a `LoadClear` load action clears to. Ignored by the other load
    /// actions.
    pub clear_color: [f64; 4],
}

impl Default for Attachment {
    fn default() -> Self {
        Self {
            label: None,
            width: 0,
            height: 0,
            format: TextureFormat::Rgba8Unorm,
            bind_internal_id: None,
            clear_color: DEFAULT_CLEAR_COLOR,
        }
    }
}

impl Attachment {
    pub fn new(
        label: Option<&'static str>,
        width: u32,
        height: u32,
        format: TextureFormat,
    ) -> Self {
        Self {
            label,
            width,
            height,
            format,
            bind_internal_id: None,
            clear_color: DEFAULT_CLEAR_COLOR,
        }
    }

    /// Set the colour a `LoadClear` pass clears this attachment to.
    pub fn with_clear_color(mut self, clear_color: [f64; 4]) -> Self {
        self.clear_color = clear_color;
        self
    }

    pub fn from_internal_id(bind_internal_id: InternalAttachmentId) -> Self {
        Self {
            label: None,
            width: 1,
            height: 1,
            format: TextureFormat::Rgba8Unorm,
            bind_internal_id: Some(bind_internal_id),
            clear_color: DEFAULT_CLEAR_COLOR,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_color_defaults_to_the_historical_backdrop_and_can_be_overridden() {
        let attachment = Attachment::new(Some("test"), 64, 64, TextureFormat::Rgba8Unorm);
        assert_eq!(attachment.clear_color, DEFAULT_CLEAR_COLOR);

        let sky = attachment.with_clear_color([0.5, 0.76, 0.96, 1.0]);
        assert_eq!(sky.clear_color, [0.5, 0.76, 0.96, 1.0]);
        assert_eq!(sky.label, Some("test"), "the builder keeps the rest");
    }

    #[test]
    fn internal_attachments_keep_the_default_clear_color() {
        let attachment =
            Attachment::from_internal_id(InternalAttachmentId::FrameBufferColorAttachment);
        assert_eq!(attachment.clear_color, DEFAULT_CLEAR_COLOR);
    }
}
