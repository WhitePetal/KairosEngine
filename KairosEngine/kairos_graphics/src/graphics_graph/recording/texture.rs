//! Logical texture declarations. No device objects or allocation policy.

use crate::texture::{ColorFormat, TextureFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TextureDescError {
    #[error("texture dimensions must be nonzero, got {0:?}")]
    Empty([u32; 2]),
    #[error("the graph currently supports only color textures, got {0:?}")]
    NotColor(TextureFormat),
}

/// Concrete, single-sample, single-mip 2D storage. A label, the chosen
/// load operation and how a pass samples a texture are not storage properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureDesc {
    size: [u32; 2],
    format: ColorFormat,
}

impl TextureDesc {
    pub fn d2(size: [u32; 2], format: impl Into<TextureFormat>) -> Result<Self, TextureDescError> {
        if size.contains(&0) {
            return Err(TextureDescError::Empty(size));
        }
        let format = ColorFormat::try_from(format.into()).map_err(TextureDescError::NotColor)?;
        Ok(Self { size, format })
    }

    pub fn size(self) -> [u32; 2] {
        self.size
    }

    pub fn format(self) -> TextureFormat {
        self.format.into()
    }

    /// Round up so an odd final row or column keeps a destination texel.
    pub fn half_resolution(self) -> Self {
        Self {
            size: self.size.map(|n| n.div_ceil(2)),
            ..self
        }
    }

    /// Size of the payload, with partial blocks rounded up. A u32 extent
    /// in both axes can exceed 64 bits once the texel size is included.
    pub fn estimated_bytes(self) -> u128 {
        self.format.payload_bytes(self.size)
    }

    pub fn with_format(self, format: impl Into<TextureFormat>) -> Result<Self, TextureDescError> {
        Self::d2(self.size, format)
    }
}

bitflags::bitflags! {
    /// Access requirements inferred from retained work, or supplied by a host
    /// when declaring the capabilities of an existing texture.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct TextureUsages: u8 {
        const COLOR_ATTACHMENT = 1;
        const SAMPLE = 2;
        const COPY_SRC = 4;
        const COPY_DST = 8;
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Origin {
    Transient,
    Imported(TextureUsages),
}

#[derive(Debug)]
pub(super) struct Declaration {
    pub label: String,
    pub desc: TextureDesc,
    pub origin: Origin,
    pub export_usages: TextureUsages,
}
