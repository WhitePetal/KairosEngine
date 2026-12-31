//! Declare each format once. The pixel codecs operate on the color subset,
//! so adding a depth target cannot make it selectable in asset settings.
//! Keep flat variant names and the original color order for serialized assets.

use super::{RawPixelType, TextureCompressFeature};
use serde::{Deserialize, Serialize};
use strum::EnumIter;
use wgpu::{AstcBlock, AstcChannel, TextureFormat as Native};

macro_rules! texture_formats {
    (color { $($color:ident => $bytes:literal, $raw:ident, $compression:expr;)* }
     astc { $($astc:ident => $block:ident, $channel:ident;)* }
     depth_stencil { $($depth:ident,)* }) => {
        /// Storage formats shared by graph textures, attachments and the backend.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, EnumIter)]
        pub enum TextureFormat {
            $($color,)* $($astc,)* $($depth,)*
        }

        /// Formats with color pixel data, including compressed images.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, EnumIter)]
        pub enum ColorFormat {
            $($color,)* $($astc,)*
        }

        impl ColorFormat {
            /// Bytes per encoded block, or per texel for uncompressed formats.
            pub fn block_byte_size(&self) -> u32 {
                match self {
                    $(Self::$color => $bytes,)*
                    $(Self::$astc => 16,)*
                }
            }

            /// Element type of the encoded asset data, independent of sampling.
            pub fn raw_pixel_type(&self) -> RawPixelType {
                match self {
                    $(Self::$color => RawPixelType::$raw,)*
                    $(Self::$astc => RawPixelType::U8,)*
                }
            }

            pub fn compression_feature(&self) -> Option<TextureCompressFeature> {
                match self {
                    $(Self::$color => $compression,)*
                    $(Self::$astc => Some(TextureCompressFeature::ASTC),)*
                }
            }
        }

        impl From<ColorFormat> for TextureFormat {
            fn from(value: ColorFormat) -> Self {
                match value {
                    $(ColorFormat::$color => Self::$color,)*
                    $(ColorFormat::$astc => Self::$astc,)*
                }
            }
        }

        impl TryFrom<TextureFormat> for ColorFormat {
            type Error = TextureFormat;

            fn try_from(value: TextureFormat) -> Result<Self, Self::Error> {
                match value {
                    $(TextureFormat::$color => Ok(Self::$color),)*
                    $(TextureFormat::$astc => Ok(Self::$astc),)*
                    $(TextureFormat::$depth => Err(value),)*
                }
            }
        }

        impl From<TextureFormat> for Native {
            fn from(value: TextureFormat) -> Self {
                match value {
                    $(TextureFormat::$color => Self::$color,)*
                    $(TextureFormat::$astc => Self::Astc {
                        block: AstcBlock::$block, channel: AstcChannel::$channel,
                    },)*
                    $(TextureFormat::$depth => Self::$depth,)*
                }
            }
        }

        impl TryFrom<Native> for TextureFormat {
            type Error = Native;

            fn try_from(value: Native) -> Result<Self, Self::Error> {
                match value {
                    $(Native::$color => Ok(Self::$color),)*
                    $(Native::Astc {
                        block: AstcBlock::$block, channel: AstcChannel::$channel,
                    } => Ok(Self::$astc),)*
                    $(Native::$depth => Ok(Self::$depth),)*
                    other => Err(other),
                }
            }
        }
    }
}

impl TextureFormat {
    /// Can this storage ever be used for a color target? Optional device
    /// features (for example RG11B10 rendering) still need backend validation.
    pub fn is_color_target(self) -> bool {
        let Ok(color) = ColorFormat::try_from(self) else {
            return false;
        };
        color.compression_feature().is_none()
            && !matches!(
                color,
                ColorFormat::R8Snorm | ColorFormat::Rg8Snorm | ColorFormat::Rgba8Snorm
            )
    }
}

impl From<ColorFormat> for Native {
    fn from(value: ColorFormat) -> Self {
        TextureFormat::from(value).into()
    }
}

texture_formats! {
    color {
        // Bytes per block, encoded pixel storage, compression family.
        // ---- Uncompressed ----
        R8Unorm => 1, U8, None;
        R8Snorm => 1, S8, None;
        R8Uint => 1, U8, None;
        R8Sint => 1, S8, None;
        R16Uint => 2, U16, None;
        R16Sint => 2, S16, None;
        R16Float => 2, F16, None;
        Rg8Unorm => 2, U8, None;
        Rg8Snorm => 2, S8, None;
        Rg8Uint => 2, U8, None;
        Rg8Sint => 2, S8, None;
        R32Uint => 4, U8, None;
        R32Sint => 4, S8, None;
        R32Float => 4, F32, None;
        Rg16Uint => 4, U16, None;
        Rg16Sint => 4, S16, None;
        Rg16Float => 4, F16, None;
        Rgba8Unorm => 4, U8, None;
        Rgba8UnormSrgb => 4, U8, None;
        Rgba8Snorm => 4, S8, None;
        Rgba8Uint => 4, U8, None;
        Rgba8Sint => 4, S8, None;
        Bgra8Unorm => 4, U8, None;
        Bgra8UnormSrgb => 4, U8, None;
        Rgb10a2Unorm => 4, U8, None;
        Rg11b10Ufloat => 4, U8, None;
        Rg32Uint => 8, U8, None;
        Rg32Sint => 8, S8, None;
        Rg32Float => 8, F32, None;
        Rgba16Uint => 8, U16, None;
        Rgba16Sint => 8, S16, None;
        Rgba16Float => 8, F16, None;
        Rgba32Uint => 16, U8, None;
        Rgba32Sint => 16, S8, None;
        Rgba32Float => 16, F32, None;

        // ---- BC ----
        Bc1RgbaUnorm => 8, U8, Some(TextureCompressFeature::BC);
        Bc1RgbaUnormSrgb => 8, U8, Some(TextureCompressFeature::BC);
        Bc2RgbaUnorm => 16, U8, Some(TextureCompressFeature::BC);
        Bc2RgbaUnormSrgb => 16, U8, Some(TextureCompressFeature::BC);
        Bc3RgbaUnorm => 16, U8, Some(TextureCompressFeature::BC);
        Bc3RgbaUnormSrgb => 16, U8, Some(TextureCompressFeature::BC);
        Bc4RUnorm => 8, U8, Some(TextureCompressFeature::BC);
        Bc4RSnorm => 8, S8, Some(TextureCompressFeature::BC);
        Bc5RgUnorm => 16, U8, Some(TextureCompressFeature::BC);
        Bc5RgSnorm => 16, S8, Some(TextureCompressFeature::BC);
        Bc6hRgbUfloat => 16, F16, Some(TextureCompressFeature::BC);
        Bc6hRgbFloat => 16, F16, Some(TextureCompressFeature::BC);
        Bc7RgbaUnorm => 16, U8, Some(TextureCompressFeature::BC);
        Bc7RgbaUnormSrgb => 16, U8, Some(TextureCompressFeature::BC);

        // ---- ETC2 ----
        Etc2Rgb8Unorm => 8, U8, Some(TextureCompressFeature::ETC2);
        Etc2Rgb8UnormSrgb => 8, U8, Some(TextureCompressFeature::ETC2);
        Etc2Rgb8A1Unorm => 8, U8, Some(TextureCompressFeature::ETC2);
        Etc2Rgb8A1UnormSrgb => 8, U8, Some(TextureCompressFeature::ETC2);
        Etc2Rgba8Unorm => 16, U8, Some(TextureCompressFeature::ETC2);
        Etc2Rgba8UnormSrgb => 16, U8, Some(TextureCompressFeature::ETC2);
        EacR11Unorm => 8, U8, Some(TextureCompressFeature::ETC2);
        EacR11Snorm => 8, S8, Some(TextureCompressFeature::ETC2);
        EacRg11Unorm => 16, U8, Some(TextureCompressFeature::ETC2);
        EacRg11Snorm => 16, S8, Some(TextureCompressFeature::ETC2);
    }
    astc {
        Astc4x4Unorm => B4x4, Unorm;
        Astc4x4UnormSrgb => B4x4, UnormSrgb;
        Astc4x4Hdr => B4x4, Hdr;
        Astc5x4Unorm => B5x4, Unorm;
        Astc5x4UnormSrgb => B5x4, UnormSrgb;
        Astc5x4Hdr => B5x4, Hdr;
        Astc5x5Unorm => B5x5, Unorm;
        Astc5x5UnormSrgb => B5x5, UnormSrgb;
        Astc5x5Hdr => B5x5, Hdr;
        Astc6x5Unorm => B6x5, Unorm;
        Astc6x5UnormSrgb => B6x5, UnormSrgb;
        Astc6x5Hdr => B6x5, Hdr;
        Astc6x6Unorm => B6x6, Unorm;
        Astc6x6UnormSrgb => B6x6, UnormSrgb;
        Astc6x6Hdr => B6x6, Hdr;
        Astc8x5Unorm => B8x5, Unorm;
        Astc8x5UnormSrgb => B8x5, UnormSrgb;
        Astc8x5Hdr => B8x5, Hdr;
        Astc8x6Unorm => B8x6, Unorm;
        Astc8x6UnormSrgb => B8x6, UnormSrgb;
        Astc8x6Hdr => B8x6, Hdr;
        Astc8x8Unorm => B8x8, Unorm;
        Astc8x8UnormSrgb => B8x8, UnormSrgb;
        Astc8x8Hdr => B8x8, Hdr;
        Astc10x5Unorm => B10x5, Unorm;
        Astc10x5UnormSrgb => B10x5, UnormSrgb;
        Astc10x5Hdr => B10x5, Hdr;
        Astc10x6Unorm => B10x6, Unorm;
        Astc10x6UnormSrgb => B10x6, UnormSrgb;
        Astc10x6Hdr => B10x6, Hdr;
        Astc10x8Unorm => B10x8, Unorm;
        Astc10x8UnormSrgb => B10x8, UnormSrgb;
        Astc10x8Hdr => B10x8, Hdr;
        Astc10x10Unorm => B10x10, Unorm;
        Astc10x10UnormSrgb => B10x10, UnormSrgb;
        Astc10x10Hdr => B10x10, Hdr;
        Astc12x10Unorm => B12x10, Unorm;
        Astc12x10UnormSrgb => B12x10, UnormSrgb;
        Astc12x10Hdr => B12x10, Hdr;
        Astc12x12Unorm => B12x12, Unorm;
        Astc12x12UnormSrgb => B12x12, UnormSrgb;
        Astc12x12Hdr => B12x12, Hdr;
    }
    depth_stencil {
        Stencil8,
        Depth16Unorm,
        Depth24Plus,
        Depth24PlusStencil8,
        Depth32Float,
        Depth32FloatStencil8,
    }
}

#[cfg(test)]
mod tests {
    use super::{ColorFormat, TextureFormat};
    use strum::IntoEnumIterator;

    #[test]
    fn asset_format_names_and_depth_targets_cross_different_boundaries() {
        let hdr: ColorFormat = serde_json::from_str(r#""Rgba16Float""#).unwrap();
        assert_eq!(TextureFormat::from(hdr), TextureFormat::Rgba16Float);
        assert_eq!(
            wgpu::TextureFormat::from(hdr),
            wgpu::TextureFormat::Rgba16Float
        );
        let depth = TextureFormat::try_from(wgpu::TextureFormat::Depth24PlusStencil8).unwrap();
        assert_eq!(depth, TextureFormat::Depth24PlusStencil8);
        assert!(ColorFormat::try_from(depth).is_err());
        assert!(serde_json::from_str::<ColorFormat>(r#""Depth24PlusStencil8""#).is_err());
    }

    #[test]
    fn catalog_layout_and_storage_agree_with_the_backend() {
        for color in ColorFormat::iter() {
            let native = wgpu::TextureFormat::from(color);
            assert_eq!(
                native.block_copy_size(None),
                Some(color.block_byte_size()),
                "{color:?}"
            );
            assert_eq!(
                native.is_compressed(),
                color.compression_feature().is_some(),
                "{color:?}"
            );
        }
        for format in TextureFormat::iter() {
            assert_eq!(
                TextureFormat::try_from(wgpu::TextureFormat::from(format)),
                Ok(format)
            );
        }
    }
}
