use std::collections::BTreeMap;

use half::f16;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

mod catalog;
pub use catalog::{ColorFormat, TextureFormat};

mod astc;
mod bc;
mod bc6h;
mod bc7;
mod etc;
mod srgb;
mod uncompressed;

// ============================================================
// PixelDatas — universal pixel container
// ============================================================

/// Convert a [0..1] f32 to SNORM u16.
#[inline(always)]
fn f32_to_u16(v: f32) -> u16 {
    if v <= 0.0 {
        0u16
    } else if v >= 1.0 {
        65535u16
    } else {
        (v * 65535.0).round() as u16
    }
}
/// Convert a [-1..1] f16 to SNORM u16.
#[inline(always)]
fn f16_to_u16(v: f16) -> u16 {
    f32_to_u16(v.to_f32())
}
/// Convert a [0..1] f32 to UNORM u8 (0..255).
#[inline(always)]
fn f32_to_u8(v: f32) -> u8 {
    if v <= 0.0 {
        0
    } else if v >= 1.0 {
        255
    } else {
        (v * 255.0).round() as u8
    }
}
/// Convert a [0..1] f16 to UNORM u8 (0..255).
#[inline(always)]
fn f16_to_u8(v: f16) -> u8 {
    f32_to_u8(v.to_f32())
}
#[inline(always)]
fn i8_to_u8(v: i8) -> u8 {
    (v as i16 + 128) as u8
}
#[inline(always)]
fn i16_to_u8(v: i16) -> u8 {
    i8_to_u8(v as i8)
}
#[inline(always)]
fn i8_to_u16(v: i8) -> u16 {
    (v as i16 + 128) as u16
}
#[inline(always)]
fn i16_to_u16(v: i16) -> u16 {
    (v as i32 + 32768) as u16
}
#[inline(always)]
fn u16_to_i16(v: u16) -> i16 {
    (v as i32 - 32768) as i16
}
#[inline(always)]
fn u8_to_i16(v: u8) -> i16 {
    (v as i16 - 128) as i16
}
#[inline(always)]
fn f32_to_i16(v: f32) -> i16 {
    if v <= 0.0 {
        -32768
    } else if v >= 1.0 {
        32767
    } else {
        (v * 32767.0).round() as i16
    }
}
#[inline(always)]
fn f16_to_i16(v: f16) -> i16 {
    f32_to_i16(v.to_f32())
}
#[inline(always)]
fn u8_to_f32(v: u8) -> f32 {
    (v as f32) / 255.0
}
#[inline(always)]
fn u8_to_f16(v: u8) -> f16 {
    f16::from_f32(u8_to_f32(v))
}
#[inline(always)]
fn u16_to_f32(v: u16) -> f32 {
    (v as f32) / 65535.0
}
#[inline(always)]
fn u16_to_f16(v: u16) -> f16 {
    f16::from_f32(u16_to_f32(v))
}
#[inline(always)]
fn s8_to_f32(v: i8) -> f32 {
    (v as f32) / 128.0
}
#[inline(always)]
fn s8_to_f16(v: i8) -> f16 {
    f16::from_f32(s8_to_f32(v))
}
#[inline(always)]
fn s16_to_f32(v: i16) -> f32 {
    (v as f32) / 32767.0
}
#[inline(always)]
fn s16_to_f16(v: i16) -> f16 {
    f16::from_f32(s16_to_f32(v))
}

/// How raw encoded bytes should be interpreted per-pixel (or per-block).
///
/// Each `ColorFormat` variant maps to exactly one of these.
/// The mapping is defined in [`ColorFormat::raw_pixel_type`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawPixelType {
    /// Raw bytes are u8 — SDR uncompressed, BC/ETC/EAC/ASTC block-compressed.
    U8,
    S8,
    /// Raw bytes are u16 — wide integer formats (R16Uint, Rg16Uint, etc.).
    U16,
    S16,
    /// Raw bytes should be reinterpreted as `half::f16` slices.
    F16,
    /// Raw bytes should be reinterpreted as `f32` slices.
    F32,
}

/// Pixel data for a single mip level.
///
/// The variant is chosen by the texture format's bit depth:
/// - `U8` for 8-bit/channel SDR formats and BC compression
/// - `S8` for 8-bit/channel Signed formats
/// - 'U16' for 16-bit/channel formats
/// - 'I16' for 16-bit/channel Signed formats
/// - `F16` for half-float HDR formats (BC6h, ASTC HDR, R16F, etc.)
/// - `F32` for native 32-bit float formats (R32F, Rg32F, Rgba32F)
///
/// Never mixed within a single mip level.
#[derive(Debug, Clone)]
pub enum PixelDatas {
    /// 8-bit unsigned integer pixel data (e.g. RGBA8, BC compressed).
    U8(Vec<u8>),
    S8(Vec<i8>),
    /// 16-bit unsigned integer pixel data (e.g. R16Uint, Rg16Uint encoded).
    U16(Vec<u16>),
    S16(Vec<i16>),
    /// 16-bit half-float pixel data.
    F16(Vec<half::f16>),
    /// 32-bit full-float pixel data.
    F32(Vec<f32>),
}

impl PixelDatas {
    pub fn raw_pixel_type(&self) -> RawPixelType {
        match self {
            Self::U8(_) => RawPixelType::U8,
            Self::S8(_) => RawPixelType::S8,
            Self::U16(_) => RawPixelType::U16,
            Self::S16(_) => RawPixelType::S16,
            Self::F16(_) => RawPixelType::F16,
            Self::F32(_) => RawPixelType::F32,
        }
    }

    /// View the inner storage as raw bytes (`&[u8]`), regardless of variant.
    /// Pure — never panics.
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            PixelDatas::U8(data) => data.as_slice(),
            PixelDatas::U16(data) => bytemuck::cast_slice(data),
            PixelDatas::F16(data) => bytemuck::cast_slice(data),
            PixelDatas::F32(data) => bytemuck::cast_slice(data),
            PixelDatas::S8(data) => bytemuck::cast_slice(data),
            PixelDatas::S16(data) => bytemuck::cast_slice(data),
        }
    }

    /// View inner storage as `&[u8]` when the variant is known to be U8.
    /// Returns `None` for non-U8 variants — pure, never panics.
    pub fn try_u8_bytes(&self) -> Option<&[u8]> {
        match self {
            PixelDatas::U8(data) => Some(data.as_slice()),
            _ => None,
        }
    }

    /// Return the byte length of the inner storage.
    pub fn byte_len(&self) -> usize {
        self.as_bytes().len()
    }

    /// Convert this pixel data to `U8` variant.
    pub fn convert_to_u8(&self) -> Self {
        PixelDatas::U8(self.convert_to_u8_bytes())
    }

    /// Convert to u8 pixel data bytes in parallel.
    pub fn convert_to_u8_bytes(&self) -> Vec<u8> {
        const CHUNK: usize = 4096;
        match self {
            PixelDatas::U8(data) => data.clone(),
            PixelDatas::U16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = data[base + j] as u8;
                        }
                    });
                out
            }
            PixelDatas::F16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f16_to_u8(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::F32(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f32_to_u8(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::S8(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = i8_to_u8(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::S16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = i16_to_u8(data[base + j]);
                        }
                    });
                out
            }
        }
    }

    /// Convert this pixel data to `S8` variant.
    pub fn convert_to_s8(&self) -> Self {
        PixelDatas::S8(self.convert_to_s8_bytes())
    }

    /// Convert to s8 pixel data bytes in parallel.
    pub fn convert_to_s8_bytes(&self) -> Vec<i8> {
        const CHUNK: usize = 4096;
        match self {
            PixelDatas::U8(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = data[base + j] as i8;
                        }
                    });
                out
            }
            PixelDatas::U16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = data[base + j] as i8;
                        }
                    });
                out
            }
            PixelDatas::F16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f16_to_u8(data[base + j]) as i8;
                        }
                    });
                out
            }
            PixelDatas::F32(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f32_to_u8(data[base + j]) as i8;
                        }
                    });
                out
            }
            PixelDatas::S8(data) => data.clone(),
            PixelDatas::S16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i8; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = data[base + j] as i8;
                        }
                    });
                out
            }
        }
    }

    /// Convert this pixel data to `U16` variant.
    pub fn convert_to_u16(&self) -> Self {
        PixelDatas::U16(self.convert_to_u16_bytes())
    }

    /// Convert to u16 pixel data bytes in parallel.
    pub fn convert_to_u16_bytes(&self) -> Vec<u16> {
        const CHUNK: usize = 4096;
        match self {
            PixelDatas::U8(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = data[base + j] as u16;
                        }
                    });
                out
            }
            PixelDatas::U16(data) => data.clone(),
            PixelDatas::F16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f16_to_u16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::F32(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f32_to_u16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::S8(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = i8_to_u16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::S16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0u16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = i16_to_u16(data[base + j]);
                        }
                    });
                out
            }
        }
    }

    /// Convert this pixel data to `S16` variant.
    pub fn convert_to_s16(&self) -> Self {
        PixelDatas::S16(self.convert_to_s16_bytes())
    }

    /// Convert to s16 pixel data bytes in parallel.
    pub fn convert_to_s16_bytes(&self) -> Vec<i16> {
        const CHUNK: usize = 4096;
        match self {
            PixelDatas::U8(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = u8_to_i16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::U16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = u16_to_i16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::F16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f16_to_i16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::F32(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f32_to_i16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::S8(data) => {
                let pixel_count = data.len();
                let mut out = vec![0i16; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = data[base + j] as i16;
                        }
                    });
                out
            }
            PixelDatas::S16(data) => data.clone(),
        }
    }

    /// Convert this pixel data to `S16` variant.
    pub fn convert_to_f16(&self) -> Self {
        PixelDatas::F16(self.convert_to_f16_bytes())
    }

    /// Convert this pixel data to `F32` variant.
    pub fn convert_to_f32(&self) -> Self {
        PixelDatas::F32(self.convert_to_f32_bytes())
    }

    /// Convert to f32 pixel data in parallel.
    pub fn convert_to_f32_bytes(&self) -> Vec<f32> {
        const CHUNK: usize = 4096;
        match self {
            PixelDatas::U8(data) => {
                let pixel_count = data.len();
                let mut out = vec![0.0f32; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = (data[base + j] as f32) / 255.0;
                        }
                    });
                out
            }
            PixelDatas::U16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0.0f32; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = (data[base + j] as f32) / 65535.0;
                        }
                    });
                out
            }
            PixelDatas::F16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0.0f32; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = data[base + j].to_f32();
                        }
                    });
                out
            }
            PixelDatas::F32(data) => data.clone(),
            PixelDatas::S8(data) => {
                let pixel_count = data.len();
                let mut out = vec![0.0f32; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = (data[base + j] as f32) / 128.0;
                        }
                    });
                out
            }
            PixelDatas::S16(data) => {
                let pixel_count = data.len();
                let mut out = vec![0.0f32; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = (data[base + j] as f32) / 32767.0;
                        }
                    });
                out
            }
        }
    }

    /// Convert to s16 pixel data bytes in parallel.
    pub fn convert_to_f16_bytes(&self) -> Vec<f16> {
        const CHUNK: usize = 4096;
        match self {
            PixelDatas::U8(data) => {
                let pixel_count = data.len();
                let mut out = vec![f16::ZERO; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = u8_to_f16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::U16(data) => {
                let pixel_count = data.len();
                let mut out = vec![f16::ZERO; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = u16_to_f16(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::F16(data) => data.clone(),
            PixelDatas::F32(data) => {
                let pixel_count = data.len();
                let mut out = vec![f16::ZERO; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = f16::from_f32(data[base + j]);
                        }
                    });
                out
            }
            PixelDatas::S8(data) => {
                let pixel_count = data.len();
                let mut out = vec![f16::ZERO; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = s8_to_f16(data[base + j])
                        }
                    });
                out
            }
            PixelDatas::S16(data) => {
                let pixel_count = data.len();
                let mut out = vec![f16::ZERO; pixel_count];
                out.par_chunks_mut(CHUNK)
                    .enumerate()
                    .for_each(|(chunk_idx, chunk)| {
                        let base = chunk_idx * CHUNK;
                        for (j, dst) in chunk.iter_mut().enumerate() {
                            *dst = s16_to_f16(data[base + j])
                        }
                    });
                out
            }
        }
    }
}

/// Dimensions and byte-size of a compression block.
#[derive(Debug, Clone, Copy)]
pub struct BlockLayout {
    pub w: usize,
    pub h: usize,
    pub bytes: usize,
}

impl BlockLayout {
    pub const BC: BlockLayout = BlockLayout {
        w: 4,
        h: 4,
        bytes: 0,
    };

    pub const fn new(w: usize, h: usize, bytes: usize) -> Self {
        Self { w, h, bytes }
    }
}

/// Extract a rectangular block of RGBA8 pixels from a full image.
/// Out-of-bounds pixels are filled with zeros.
pub fn extract_block(
    rgba: &[u8],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    block_w: usize,
    block_h: usize,
) -> Vec<[u8; 4]> {
    let mut block = Vec::with_capacity(block_w * block_h);
    for py in 0..block_h {
        for px in 0..block_w {
            let sx = x + px;
            let sy = y + py;
            if sx < w && sy < h {
                let i = (sy * w + sx) * 4;
                block.push([rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]);
            } else {
                block.push([0u8; 4]);
            }
        }
    }
    block
}

/// Extract a block of F16 RGBA pixels from a full image.
/// Half-float pixels are packed as `[f16; 4]` per pixel.
/// Out-of-bounds pixels are filled with zero.
pub fn extract_block_f16(
    rgba: &[half::f16],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    block_w: usize,
    block_h: usize,
) -> Vec<[half::f16; 4]> {
    let mut block = Vec::with_capacity(block_w * block_h);
    for py in 0..block_h {
        for px in 0..block_w {
            let sx = x + px;
            let sy = y + py;
            if sx < w && sy < h {
                let i = (sy * w + sx) * 4;
                block.push([rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]);
            } else {
                block.push([half::f16::ZERO; 4]);
            }
        }
    }
    block
}

/// Shared block-parallel encoding macro for compressed formats.
///
/// Accepts any `PixelDatas` variant. Non-matching variants are converted
/// to the required pixel type before block encoding (U8 via
/// [`PixelDatas::to_rgba8_bytes`], F16 via per-channel normalization).
/// This ensures the encoder never panics on variant mismatch.
///
/// The variant name (`U8`, `F16`) selects the correct inner-pixel type
/// for `extract_block` / `extract_block_f16` and output wrapping.
///
/// # Panics
/// Panics at compile time if the variant is not recognized.
#[macro_export]
macro_rules! encode_blocks {
    // U8 variant: for BC1-5, BC7, ETC2, ASTC LDR
    ($name:ident, U8, $block_w:expr, $block_h:expr, $block_size:expr, $block_fn:ident) => {
        pub fn $name(
            pixels: &$crate::texture::format::PixelDatas,
            width: usize,
            height: usize,
        ) -> $crate::texture::format::PixelDatas {
            // Zero-alloc fast path: borrow U8 slice directly.
            // Non-U8 variants convert via to_rgba8_bytes() which allocates.
            let rgba: std::borrow::Cow<'_, [u8]> = match pixels {
                $crate::texture::format::PixelDatas::U8(data) => {
                    std::borrow::Cow::Borrowed(data.as_slice())
                }
                other => std::borrow::Cow::Owned(other.convert_to_u8_bytes()),
            };
            let bx = (width + $block_w - 1) / $block_w;
            let by = (height + $block_h - 1) / $block_h;
            let mut out = vec![0u8; bx * by * $block_size];
            out.par_chunks_mut($block_size).enumerate().for_each(
                |(i, chunk): (usize, &mut [u8])| {
                    let bx_i = i % bx;
                    let by_i = i / bx;
                    let block = $crate::texture::format::extract_block(
                        rgba.as_ref(),
                        width,
                        height,
                        bx_i * $block_w,
                        by_i * $block_h,
                        $block_w,
                        $block_h,
                    );
                    let encoded = $block_fn(&block);
                    chunk.copy_from_slice(&encoded);
                },
            );
            $crate::texture::format::PixelDatas::U8(out)
        }
    };
    // F16 variant: for BC6h, ASTC HDR
    ($name:ident, F16, $block_w:expr, $block_h:expr, $block_size:expr, $block_fn:ident) => {
        pub fn $name(
            pixels: &$crate::texture::format::PixelDatas,
            width: usize,
            height: usize,
        ) -> $crate::texture::format::PixelDatas {
            // Zero-alloc fast path: borrow F16 slice directly.
            // Non-F16 variants convert via per-channel normalization.
            let rgba: std::borrow::Cow<'_, [half::f16]> = match pixels {
                $crate::texture::format::PixelDatas::F16(data) => {
                    std::borrow::Cow::Borrowed(data.as_slice())
                }
                $crate::texture::format::PixelDatas::U8(data) => {
                    const CHUNK: usize = 4096;
                    let n = data.len();
                    let mut out = vec![half::f16::ZERO; n];
                    out.par_chunks_mut(CHUNK)
                        .enumerate()
                        .for_each(|(chunk_idx, chunk)| {
                            let base = chunk_idx * CHUNK;
                            for (j, dst) in chunk.iter_mut().enumerate() {
                                *dst = half::f16::from_f32(data[base + j] as f32 / 255.0);
                            }
                        });
                    std::borrow::Cow::Owned(out)
                }
                $crate::texture::format::PixelDatas::U16(data) => {
                    const CHUNK: usize = 4096;
                    let n = data.len();
                    let mut out = vec![half::f16::ZERO; n];
                    out.par_chunks_mut(CHUNK)
                        .enumerate()
                        .for_each(|(chunk_idx, chunk)| {
                            let base = chunk_idx * CHUNK;
                            for (j, dst) in chunk.iter_mut().enumerate() {
                                *dst = half::f16::from_f32(data[base + j] as f32 / 65535.0);
                            }
                        });
                    std::borrow::Cow::Owned(out)
                }
                $crate::texture::format::PixelDatas::F32(data) => {
                    const CHUNK: usize = 4096;
                    let n = data.len();
                    let mut out = vec![half::f16::ZERO; n];
                    out.par_chunks_mut(CHUNK)
                        .enumerate()
                        .for_each(|(chunk_idx, chunk)| {
                            let base = chunk_idx * CHUNK;
                            for (j, dst) in chunk.iter_mut().enumerate() {
                                *dst = half::f16::from_f32(data[base + j]);
                            }
                        });
                    std::borrow::Cow::Owned(out)
                }
            };
            let bx = (width + $block_w - 1) / $block_w;
            let by = (height + $block_h - 1) / $block_h;
            let mut out = vec![0u8; bx * by * $block_size];
            out.par_chunks_mut($block_size).enumerate().for_each(
                |(i, chunk): (usize, &mut [u8])| {
                    let bx_i = i % bx;
                    let by_i = i / bx;
                    let block = $crate::texture::format::extract_block_f16(
                        rgba.as_ref(),
                        width,
                        height,
                        bx_i * $block_w,
                        by_i * $block_h,
                        $block_w,
                        $block_h,
                    );
                    let encoded = $block_fn(&block);
                    chunk.copy_from_slice(&encoded);
                },
            );
            $crate::texture::format::PixelDatas::F16(out)
        }
    };
}

/// Shared block-parallel decoding macro for compressed formats.
///
/// Generates a decoding function for the given variant:
///
/// | Variant | Output `PixelDatas` | Per-block buffer |
/// |---------|---------------------|------------------|
/// | `U8`    | `PixelDatas::U8`    | `[u8; 64]`       |
/// | `F16`   | `PixelDatas::F16`   | `[half::f16; 64]`|
///
/// This mirrors the design of [`encode_blocks!`] and ensures the output
/// variant matches the decoded pixel type (no panic, no assumption).
///
/// # Panics
/// Panics at compile time if the variant is not recognized.
#[macro_export]
macro_rules! decode_blocks {
    // U8 variant: for BC1-5, BC7, ETC2, ASTC LDR
    ($name:ident, U8, $layout:expr, $decode_fn:ident) => {
        pub fn $name(
            data: &$crate::texture::format::PixelDatas,
            width: usize,
            height: usize,
        ) -> $crate::texture::format::PixelDatas {
            let raw = data.convert_to_u8_bytes();
            let $crate::texture::format::BlockLayout {
                w: block_w,
                h: block_h,
                bytes: block_size,
            } = $layout;
            let bx = (width + block_w - 1) / block_w;
            let by = (height + block_h - 1) / block_h;
            let total = bx * by;
            let mut out = vec![0u8; width * height * 4];
            let out_addr = out.as_mut_ptr() as usize;

            (0..total).into_par_iter().for_each(|i| {
                let out_ptr = out_addr as *mut u8;
                let bx_i = i % bx;
                let by_i = i / bx;
                let off = i * block_size;
                let mut pixels = [0u8; 64];
                $decode_fn(&raw[off..off + block_size], &mut pixels);
                for py in 0..block_h {
                    for px in 0..block_w {
                        let sx = bx_i * block_w + px;
                        let sy = by_i * block_h + py;
                        if sx < width && sy < height {
                            let dst = (sy * width + sx) * 4;
                            let src = (py * block_w + px) * 4;
                            // SAFETY: each (sx, sy) pair is unique across all blocks,
                            // so no two threads write to the same output location.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    pixels[src..].as_ptr(),
                                    out_ptr.add(dst),
                                    4,
                                );
                            }
                        }
                    }
                }
            });

            $crate::texture::format::PixelDatas::U8(out)
        }
    };
    // S8 variant
    ($name:ident, S8, $layout:expr, $decode_fn:ident) => {
        pub fn $name(
            data: &$crate::texture::format::PixelDatas,
            width: usize,
            height: usize,
        ) -> $crate::texture::format::PixelDatas {
            let raw = data.convert_to_u8_bytes();
            let $crate::texture::format::BlockLayout {
                w: block_w,
                h: block_h,
                bytes: block_size,
            } = $layout;
            let bx = (width + block_w - 1) / block_w;
            let by = (height + block_h - 1) / block_h;
            let total = bx * by;
            let mut out = vec![0i8; width * height * 4];
            let out_addr = out.as_mut_ptr() as usize;

            (0..total).into_par_iter().for_each(|i| {
                let out_ptr = out_addr as *mut i8;
                let bx_i = i % bx;
                let by_i = i / bx;
                let off = i * block_size;
                let mut pixels = [0i8; 64];
                $decode_fn(&raw[off..off + block_size], &mut pixels);
                for py in 0..block_h {
                    for px in 0..block_w {
                        let sx = bx_i * block_w + px;
                        let sy = by_i * block_h + py;
                        if sx < width && sy < height {
                            let dst = (sy * width + sx) * 4;
                            let src = (py * block_w + px) * 4;
                            // SAFETY: each (sx, sy) pair is unique across all blocks,
                            // so no two threads write to the same output location.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    pixels[src..].as_ptr(),
                                    out_ptr.add(dst),
                                    4,
                                );
                            }
                        }
                    }
                }
            });

            $crate::texture::format::PixelDatas::S8(out)
        }
    };
    // U16 variant
    ($name:ident, U16, $layout:expr, $decode_fn:ident) => {
        pub fn $name(
            data: &$crate::texture::format::PixelDatas,
            width: usize,
            height: usize,
        ) -> $crate::texture::format::PixelDatas {
            let raw = data.convert_to_u16_bytes();
            let $crate::texture::format::BlockLayout {
                w: block_w,
                h: block_h,
                bytes: block_size,
            } = $layout;
            let bx = (width + block_w - 1) / block_w;
            let by = (height + block_h - 1) / block_h;
            let total = bx * by;
            let mut out = vec![0u16; width * height * 4];
            let out_addr = out.as_mut_ptr() as usize;

            (0..total).into_par_iter().for_each(|i| {
                let out_ptr = out_addr as *mut u8;
                let bx_i = i % bx;
                let by_i = i / bx;
                let off = i * block_size;
                let mut pixels = [0u16; 64];
                $decode_fn(&raw[off..off + block_size], &mut pixels);
                for py in 0..block_h {
                    for px in 0..block_w {
                        let sx = bx_i * block_w + px;
                        let sy = by_i * block_h + py;
                        if sx < width && sy < height {
                            let dst = (sy * width + sx) * 4;
                            let src = (py * block_w + px) * 4;
                            // SAFETY: each (sx, sy) pair is unique across all blocks,
                            // so no two threads write to the same output location.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    pixels[src..].as_ptr(),
                                    out_ptr.add(dst),
                                    4,
                                );
                            }
                        }
                    }
                }
            });

            $crate::texture::format::PixelDatas::U8(out)
        }
    };
    // S16 variant
    ($name:ident, S16, $layout:expr, $decode_fn:ident) => {
        pub fn $name(
            data: &$crate::texture::format::PixelDatas,
            width: usize,
            height: usize,
        ) -> $crate::texture::format::PixelDatas {
            let raw = data.convert_to_s16_bytes();
            let $crate::texture::format::BlockLayout {
                w: block_w,
                h: block_h,
                bytes: block_size,
            } = $layout;
            let bx = (width + block_w - 1) / block_w;
            let by = (height + block_h - 1) / block_h;
            let total = bx * by;
            let mut out = vec![0i16; width * height * 4];
            let out_addr = out.as_mut_ptr() as usize;

            (0..total).into_par_iter().for_each(|i| {
                let out_ptr = out_addr as *mut u8;
                let bx_i = i % bx;
                let by_i = i / bx;
                let off = i * block_size;
                let mut pixels = [0i16; 64];
                $decode_fn(&raw[off..off + block_size], &mut pixels);
                for py in 0..block_h {
                    for px in 0..block_w {
                        let sx = bx_i * block_w + px;
                        let sy = by_i * block_h + py;
                        if sx < width && sy < height {
                            let dst = (sy * width + sx) * 4;
                            let src = (py * block_w + px) * 4;
                            // SAFETY: each (sx, sy) pair is unique across all blocks,
                            // so no two threads write to the same output location.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    pixels[src..].as_ptr(),
                                    out_ptr.add(dst),
                                    4,
                                );
                            }
                        }
                    }
                }
            });

            $crate::texture::format::PixelDatas::U8(out)
        }
    };
    // F16 variant: for BC6h, ASTC HDR
    ($name:ident, F16, $layout:expr, $decode_fn:ident) => {
        pub fn $name(
            data: &$crate::texture::format::PixelDatas,
            width: usize,
            height: usize,
        ) -> $crate::texture::format::PixelDatas {
            let raw = data.convert_to_u16_bytes();
            let $crate::texture::format::BlockLayout {
                w: block_w,
                h: block_h,
                bytes: block_size,
            } = $layout;
            let bx = (width + block_w - 1) / block_w;
            let by = (height + block_h - 1) / block_h;
            let total = bx * by;
            let mut out = vec![half::f16::ZERO; width * height * 4];
            let out_addr = out.as_mut_ptr() as usize;

            (0..total).into_par_iter().for_each(|i| {
                let out_ptr = out_addr as *mut half::f16;
                let bx_i = i % bx;
                let by_i = i / bx;
                let off = i * block_size;
                let mut pixels = [half::f16::ZERO; 64];
                $decode_fn(&raw[off..off + block_size], &mut pixels);
                for py in 0..block_h {
                    for px in 0..block_w {
                        let sx = bx_i * block_w + px;
                        let sy = by_i * block_h + py;
                        if sx < width && sy < height {
                            let dst = (sy * width + sx) * 4;
                            let src = (py * block_w + px) * 4;
                            // SAFETY: each (sx, sy) pair is unique across all blocks,
                            // so no two threads write to the same output location.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    pixels[src..].as_ptr(),
                                    out_ptr.add(dst),
                                    4,
                                );
                            }
                        }
                    }
                }
            });

            $crate::texture::format::PixelDatas::F16(out)
        }
    };
}

// ============================================================
// TextureCompressionConfig — data-driven feature list
// ============================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, PartialOrd, Eq, Ord)]
pub enum TextureCompressFeature {
    BC,
    ETC2,
    ASTC,
}

/// Data-driven compression config.
///
/// Each entry maps a feature-family name (e.g. "BC") to an enabled flag.
/// Adding a new compression family only requires updating the TOML file
/// and the `feature_to_wgpu` lookup below.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextureCompressionConfig {
    /// Feature-family → enabled.  Example: `{ "BC": true, "ETC2": true }`.
    pub features: BTreeMap<TextureCompressFeature, bool>,
}

impl TextureCompressionConfig {
    /// Whether `feature` is enabled in this config.
    pub fn is_enabled(&self, feature: TextureCompressFeature) -> bool {
        self.features.get(&feature).copied().unwrap_or(false)
    }

    /// Build the set of `wgpu::Features` to request from the adapter.
    /// Only features enabled in this config AND supported by `available`
    /// are included. Unsupported-but-enabled features log a warning.
    pub fn adapter_features(&self, available: wgpu::Features) -> wgpu::Features {
        let mut features = wgpu::Features::empty();

        for (feature, &enabled) in &self.features {
            if !enabled {
                continue;
            }
            match feature_to_wgpu(feature) {
                Some(wgpu_feature) => {
                    if available.contains(wgpu_feature) {
                        features |= wgpu_feature;
                    } else {
                        log::warn!(
                            "Texture compression ({:?}) enabled in config but not supported by adapter",
                            feature
                        );
                    }
                }
                None => {
                    log::warn!("Unknown compression feature in config: {:?}", feature);
                }
            }
        }

        features
    }
}

/// Map a feature-family name to its `wgpu::Features` bitflag.
pub fn feature_to_wgpu(feature: &TextureCompressFeature) -> Option<wgpu::Features> {
    match feature {
        TextureCompressFeature::BC => Some(wgpu::Features::TEXTURE_COMPRESSION_BC),
        TextureCompressFeature::ETC2 => Some(wgpu::Features::TEXTURE_COMPRESSION_ETC2),
        TextureCompressFeature::ASTC => Some(
            wgpu::Features::TEXTURE_COMPRESSION_ASTC | wgpu::Features::TEXTURE_COMPRESSION_ASTC_HDR,
        ),
    }
}

// ============================================================
// ColorFormat
// ============================================================

/// Texture sample type for pipeline/bind-group compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleType {
    Float,
    Uint,
    Sint,
}

impl From<SampleType> for wgpu::TextureSampleType {
    fn from(value: SampleType) -> Self {
        match value {
            SampleType::Float => wgpu::TextureSampleType::Float { filterable: true },
            SampleType::Uint => wgpu::TextureSampleType::Uint,
            SampleType::Sint => wgpu::TextureSampleType::Sint,
        }
    }
}

impl From<ColorFormat> for wgpu::TextureSampleType {
    fn from(format: ColorFormat) -> Self {
        match format.sample_type() {
            SampleType::Float => wgpu::TextureSampleType::Float {
                filterable: format.is_filterable(),
            },
            SampleType::Uint => wgpu::TextureSampleType::Uint,
            SampleType::Sint => wgpu::TextureSampleType::Sint,
        }
    }
}

impl From<ColorFormat> for wgpu::SamplerBindingType {
    fn from(format: ColorFormat) -> Self {
        match format.sample_type() {
            SampleType::Float if format.is_filterable() => wgpu::SamplerBindingType::Filtering,
            _ => wgpu::SamplerBindingType::NonFiltering,
        }
    }
}

impl ColorFormat {
    pub fn is_available(&self, config: &TextureCompressionConfig) -> bool {
        match self.compression_feature() {
            Some(feature) => config.is_enabled(feature),
            None => true,
        }
    }

    /// Block dimensions (width, height) for this format.
    /// Uncompressed → (1, 1), BC/ETC → (4, 4), ASTC → varies.
    pub fn block_dimensions(&self) -> (u32, u32) {
        wgpu::TextureFormat::from(*self).block_dimensions()
    }

    /// The texture sample type for pipeline/bind-group compatibility.
    pub fn sample_type(&self) -> SampleType {
        match self {
            Self::R8Uint
            | Self::R16Uint
            | Self::Rg8Uint
            | Self::Rg16Uint
            | Self::R32Uint
            | Self::Rg32Uint
            | Self::Rgba8Uint
            | Self::Rgba16Uint
            | Self::Rgba32Uint => SampleType::Uint,
            Self::R8Sint
            | Self::R16Sint
            | Self::Rg8Sint
            | Self::Rg16Sint
            | Self::R32Sint
            | Self::Rg32Sint
            | Self::Rgba8Sint
            | Self::Rgba16Sint
            | Self::Rgba32Sint => SampleType::Sint,
            _ => SampleType::Float,
        }
    }

    /// Whether this format supports hardware texture filtering (Linear).
    /// Uint/Sint formats do not — they require Nearest filtering.
    /// 32-bit float formats (R32Float, Rg32Float, Rgba32Float) are also
    /// not filterable per wgpu/hardware constraints.
    pub fn is_filterable(&self) -> bool {
        match self {
            Self::R32Float | Self::Rg32Float | Self::Rgba32Float => false,
            _ => self.sample_type() == SampleType::Float,
        }
    }

    /// Number of mip levels actually stored for the given base dimensions,
    /// respecting the block-size constraint and `lod_max_clamp`.
    ///
    /// This replicates the same counting logic as the save-side loop in
    /// `inspector/texture.rs` — levels where either dimension drops below
    /// the block size are omitted from the binary, even if `lod_max_clamp`
    /// suggests a higher count.
    pub fn stored_mip_count(&self, width: u32, height: u32, lod_max_clamp: f32) -> usize {
        if width == 0 || height == 0 {
            return 0;
        }
        let max_possible = width.max(height).ilog2();
        let end_level = (lod_max_clamp.floor() as u32).min(max_possible);
        let (bw, bh) = self.block_dimensions();
        let mut count = 0;
        // Count from level 0 to end_level (inclusive).
        // For a 2048×2048 texture with lod_max_clamp=11, this gives 12 levels:
        //   level 0  (2048×2048) through level 11 (1×1).
        for level in 0..=end_level {
            let w = (width >> level).max(1);
            let h = (height >> level).max(1);
            if w < bw || h < bh {
                break;
            }
            count += 1;
        }
        count
    }

    /// Compute the exact byte count of a single mip level's encoded data.
    ///
    /// For uncompressed formats: `ceil(w)·ceil(h)·bytes_per_pixel`
    /// For block-compressed formats: `num_blocks·block_bytes`
    /// Saturates at `usize::MAX` for impossible allocations, which is
    /// larger than any valid byte slice.
    pub fn mip_level_byte_count(&self, width: u32, height: u32, level: u32) -> usize {
        let w = width.checked_shr(level).unwrap_or(0).max(1);
        let h = height.checked_shr(level).unwrap_or(0).max(1);
        usize::try_from(self.payload_bytes([w, h])).unwrap_or(usize::MAX)
    }

    /// Device-independent payload, before any backend alignment or padding.
    /// Even one level at a u32 extent can exceed u64 for wide texels.
    pub(crate) fn payload_bytes(self, [w, h]: [u32; 2]) -> u128 {
        let (bw, bh) = self.block_dimensions();
        u128::from(w.div_ceil(bw)) * u128::from(h.div_ceil(bh)) * u128::from(self.block_byte_size())
    }

    /// Construct a `PixelDatas` from raw encoded bytes.
    ///
    /// Delegates to [`raw_pixel_type`](Self::raw_pixel_type) to determine
    /// whether the bytes should be wrapped as-is (`U8`), reinterpreted as
    /// half-floats (`F16`), or reinterpreted as full-floats (`F32`).
    pub fn pixel_datas_from_raw(&self, raw: &[u8]) -> PixelDatas {
        match self.raw_pixel_type() {
            RawPixelType::U16 => PixelDatas::U16(bytemuck::cast_slice(raw).to_vec()),
            RawPixelType::F16 => PixelDatas::F16(bytemuck::cast_slice(raw).to_vec()),
            RawPixelType::F32 => PixelDatas::F32(bytemuck::cast_slice(raw).to_vec()),
            RawPixelType::U8 => PixelDatas::U8(raw.to_vec()),
            RawPixelType::S8 => PixelDatas::S8(bytemuck::cast_slice(raw).to_vec()),
            RawPixelType::S16 => PixelDatas::S16(bytemuck::cast_slice(raw).to_vec()),
        }
    }
}

/// Encode pixel data into the given format's native GPU layout.
///
/// Accepts and returns `PixelDatas`. For the existing 10 SDR formats,
/// both input and output are `PixelDatas::U8`. Future HDR formats will
/// use `F16` / `F32` variants.
///
/// # Panics
/// Panics if the format is not yet supported for encoding, or if the
/// `PixelDatas` variant does not match what the format expects.
pub fn encode(pixels: &PixelDatas, width: u32, height: u32, format: ColorFormat) -> PixelDatas {
    let w = width as usize;
    let h = height as usize;
    match format {
        ColorFormat::Rgba8Unorm | ColorFormat::Rgba8UnormSrgb => match pixels {
            PixelDatas::U8(datas) => PixelDatas::U8(datas.clone()),
            other => PixelDatas::U8(other.convert_to_u8_bytes()),
        },
        ColorFormat::Bc1RgbaUnorm | ColorFormat::Bc1RgbaUnormSrgb => bc::encode_bc1(pixels, w, h),
        ColorFormat::Bc2RgbaUnorm | ColorFormat::Bc2RgbaUnormSrgb => bc::encode_bc2(pixels, w, h),
        ColorFormat::Bc3RgbaUnorm | ColorFormat::Bc3RgbaUnormSrgb => bc::encode_bc3(pixels, w, h),
        ColorFormat::Bc4RUnorm | ColorFormat::Bc4RSnorm => bc::encode_bc4(pixels, w, h),
        ColorFormat::Bc5RgUnorm | ColorFormat::Bc5RgSnorm => bc::encode_bc5(pixels, w, h),
        ColorFormat::R8Unorm => uncompressed::encode_r8(pixels, w, h),
        ColorFormat::R8Snorm => uncompressed::encode_r8(pixels, w, h),
        ColorFormat::R8Uint => uncompressed::encode_r8(pixels, w, h),
        ColorFormat::R8Sint => uncompressed::encode_r8(pixels, w, h),
        ColorFormat::Rg8Unorm
        | ColorFormat::Rg8Snorm
        | ColorFormat::Rg8Uint
        | ColorFormat::Rg8Sint => uncompressed::encode_rg8(pixels, w, h),
        ColorFormat::Rgba8Snorm | ColorFormat::Rgba8Uint | ColorFormat::Rgba8Sint => {
            // Pass-through — same as Rgba8Unorm; GPU reinterpretation differs
            match pixels {
                PixelDatas::U8(datas) => PixelDatas::U8(datas.clone()),
                other => PixelDatas::U8(other.convert_to_u8_bytes()),
            }
        }
        ColorFormat::Bgra8Unorm | ColorFormat::Bgra8UnormSrgb => {
            uncompressed::encode_bgra8(pixels, w, h)
        }
        ColorFormat::R16Uint => uncompressed::encode_r16u(pixels, w, h),
        ColorFormat::R16Sint => uncompressed::encode_r16s(pixels, w, h),
        ColorFormat::R16Float => uncompressed::encode_r16f(pixels, w, h),
        ColorFormat::Rg16Uint => uncompressed::encode_rg16u(pixels, w, h),
        ColorFormat::Rg16Sint => uncompressed::encode_rg16s(pixels, w, h),
        ColorFormat::Rg16Float => uncompressed::encode_rg16f(pixels, w, h),
        ColorFormat::Rgba16Uint => uncompressed::encode_rgba16u(pixels, w, h),
        ColorFormat::Rgba16Sint => uncompressed::encode_rgba16s(pixels, w, h),
        ColorFormat::Rgba16Float => uncompressed::encode_rgba16f(pixels, w, h),
        ColorFormat::R32Uint => uncompressed::encode_r32u(pixels, w, h),
        ColorFormat::R32Sint => uncompressed::encode_r32s(pixels, w, h),
        ColorFormat::R32Float => uncompressed::encode_r32f(pixels, w, h),
        ColorFormat::Rg32Uint => uncompressed::encode_rg32u(pixels, w, h),
        ColorFormat::Rg32Sint => uncompressed::encode_rg32s(pixels, w, h),
        ColorFormat::Rg32Float => uncompressed::encode_rg32f(pixels, w, h),
        ColorFormat::Rgba32Uint => uncompressed::encode_rgba32u(pixels, w, h),
        ColorFormat::Rgba32Sint => uncompressed::encode_rgba32s(pixels, w, h),
        ColorFormat::Rgba32Float => uncompressed::encode_rgba32f(pixels, w, h),
        ColorFormat::Rgb10a2Unorm => uncompressed::encode_rgb10a2_unorm(pixels, w, h),
        ColorFormat::Rg11b10Ufloat => uncompressed::encode_rg11b10_ufloat(pixels, w, h),
        ColorFormat::Bc6hRgbUfloat => bc6h::encode_bc6h(pixels, w, h),
        ColorFormat::Bc6hRgbFloat => bc6h::encode_bc6h_signed(pixels, w, h),
        ColorFormat::Bc7RgbaUnorm | ColorFormat::Bc7RgbaUnormSrgb => bc7::encode_bc7(pixels, w, h),
        ColorFormat::Etc2Rgb8Unorm | ColorFormat::Etc2Rgb8UnormSrgb => {
            etc::encode_etc2_rgb8(pixels, w, h)
        }
        ColorFormat::Etc2Rgb8A1Unorm | ColorFormat::Etc2Rgb8A1UnormSrgb => {
            etc::encode_etc2_rgb8_a1(pixels, w, h)
        }
        ColorFormat::Etc2Rgba8Unorm | ColorFormat::Etc2Rgba8UnormSrgb => {
            etc::encode_etc2_rgba8(pixels, w, h)
        }
        ColorFormat::EacR11Unorm => etc::encode_eac_r11(pixels, w, h),
        ColorFormat::EacR11Snorm => etc::encode_eac_r11_snorm(pixels, w, h),
        ColorFormat::EacRg11Unorm => etc::encode_eac_rg11(pixels, w, h),
        ColorFormat::EacRg11Snorm => etc::encode_eac_rg11_snorm(pixels, w, h),
        ColorFormat::Astc4x4Unorm | ColorFormat::Astc4x4UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 4, 4)
        }
        ColorFormat::Astc4x4Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 4, 4),
        ColorFormat::Astc5x4Unorm | ColorFormat::Astc5x4UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 5, 4)
        }
        ColorFormat::Astc5x4Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 5, 4),
        ColorFormat::Astc5x5Unorm | ColorFormat::Astc5x5UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 5, 5)
        }
        ColorFormat::Astc5x5Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 5, 5),
        ColorFormat::Astc6x5Unorm | ColorFormat::Astc6x5UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 6, 5)
        }
        ColorFormat::Astc6x5Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 6, 5),
        ColorFormat::Astc6x6Unorm | ColorFormat::Astc6x6UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 6, 6)
        }
        ColorFormat::Astc6x6Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 6, 6),
        ColorFormat::Astc8x5Unorm | ColorFormat::Astc8x5UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 8, 5)
        }
        ColorFormat::Astc8x5Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 8, 5),
        ColorFormat::Astc8x6Unorm | ColorFormat::Astc8x6UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 8, 6)
        }
        ColorFormat::Astc8x6Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 8, 6),
        ColorFormat::Astc8x8Unorm | ColorFormat::Astc8x8UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 8, 8)
        }
        ColorFormat::Astc8x8Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 8, 8),
        ColorFormat::Astc10x5Unorm | ColorFormat::Astc10x5UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 10, 5)
        }
        ColorFormat::Astc10x5Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 10, 5),
        ColorFormat::Astc10x6Unorm | ColorFormat::Astc10x6UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 10, 6)
        }
        ColorFormat::Astc10x6Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 10, 6),
        ColorFormat::Astc10x8Unorm | ColorFormat::Astc10x8UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 10, 8)
        }
        ColorFormat::Astc10x8Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 10, 8),
        ColorFormat::Astc10x10Unorm | ColorFormat::Astc10x10UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 10, 10)
        }
        ColorFormat::Astc10x10Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 10, 10),
        ColorFormat::Astc12x10Unorm | ColorFormat::Astc12x10UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 12, 10)
        }
        ColorFormat::Astc12x10Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 12, 10),
        ColorFormat::Astc12x12Unorm | ColorFormat::Astc12x12UnormSrgb => {
            astc::encode_astc_ldr_batch(pixels, w, h, 12, 12)
        }
        ColorFormat::Astc12x12Hdr => astc::encode_astc_hdr_batch(pixels, w, h, 12, 12),
    }
}

/// Decode encoded texture data back to `PixelDatas` (RGBA).
pub fn decode(data: &PixelDatas, width: u32, height: u32, format: ColorFormat) -> PixelDatas {
    let w = width as usize;
    let h = height as usize;
    match format {
        ColorFormat::Rgba8Unorm | ColorFormat::Rgba8UnormSrgb => data.convert_to_u8(),
        ColorFormat::Bc1RgbaUnorm | ColorFormat::Bc1RgbaUnormSrgb => bc::decode_bc1(data, w, h),
        ColorFormat::Bc2RgbaUnorm | ColorFormat::Bc2RgbaUnormSrgb => bc::decode_bc2(data, w, h),
        ColorFormat::Bc3RgbaUnorm | ColorFormat::Bc3RgbaUnormSrgb => bc::decode_bc3(data, w, h),
        ColorFormat::Bc4RUnorm | ColorFormat::Bc4RSnorm => bc::decode_bc4(data, w, h),
        ColorFormat::Bc5RgUnorm | ColorFormat::Bc5RgSnorm => bc::decode_bc5(data, w, h),
        ColorFormat::R8Unorm => uncompressed::decode_r8(data, w, h, true, true, true),
        ColorFormat::R8Snorm => uncompressed::decode_r8(data, w, h, true, true, true),
        ColorFormat::R8Uint => uncompressed::decode_r8(data, w, h, true, true, true),
        ColorFormat::R8Sint => uncompressed::decode_r8(data, w, h, true, true, true),
        ColorFormat::Rg8Unorm
        | ColorFormat::Rg8Snorm
        | ColorFormat::Rg8Uint
        | ColorFormat::Rg8Sint => uncompressed::decode_rg8(data, w, h),
        ColorFormat::Rgba8Snorm | ColorFormat::Rgba8Uint | ColorFormat::Rgba8Sint => {
            // Pass-through — same as Rgba8Unorm
            data.convert_to_u8()
        }
        ColorFormat::Bgra8Unorm | ColorFormat::Bgra8UnormSrgb => {
            uncompressed::decode_bgra8(data, w, h)
        }
        ColorFormat::R16Uint => uncompressed::decode_r16u(data, w, h),
        ColorFormat::R16Sint => uncompressed::decode_r16s(data, w, h),
        ColorFormat::R16Float => uncompressed::decode_r16f(data, w, h),
        ColorFormat::Rg16Uint => uncompressed::decode_rg16u(data, w, h),
        ColorFormat::Rg16Sint => uncompressed::decode_rg16s(data, w, h),
        ColorFormat::Rg16Float => uncompressed::decode_rg16f(data, w, h),
        ColorFormat::Rgba16Uint => uncompressed::decode_rgba16u(data, w, h),
        ColorFormat::Rgba16Sint => uncompressed::decode_rgba16s(data, w, h),
        ColorFormat::Rgba16Float => uncompressed::decode_rgba16f(data, w, h),
        ColorFormat::R32Uint => uncompressed::decode_r32u(data, w, h),
        ColorFormat::R32Sint => uncompressed::decode_r32s(data, w, h),
        ColorFormat::R32Float => uncompressed::decode_r32f(data, w, h),
        ColorFormat::Rg32Uint => uncompressed::decode_rg32u(data, w, h),
        ColorFormat::Rg32Sint => uncompressed::decode_rg32s(data, w, h),
        ColorFormat::Rg32Float => uncompressed::decode_rg32f(data, w, h),
        ColorFormat::Rgba32Uint => uncompressed::decode_rgba32u(data, w, h),
        ColorFormat::Rgba32Sint => uncompressed::decode_rgba32s(data, w, h),
        ColorFormat::Rgba32Float => uncompressed::decode_rgba32f(data, w, h),
        ColorFormat::Rgb10a2Unorm => uncompressed::decode_rgb10a2_unorm(data, w, h),
        ColorFormat::Rg11b10Ufloat => uncompressed::decode_rg11b10_ufloat(data, w, h),
        ColorFormat::Bc6hRgbUfloat => bc6h::decode_bc6h(data, w, h),
        ColorFormat::Bc6hRgbFloat => bc6h::decode_bc6h_signed(data, w, h),
        ColorFormat::Bc7RgbaUnorm | ColorFormat::Bc7RgbaUnormSrgb => bc7::decode_bc7(data, w, h),
        ColorFormat::Etc2Rgb8Unorm | ColorFormat::Etc2Rgb8UnormSrgb => {
            etc::decode_etc2_rgb8(data, w, h)
        }
        ColorFormat::Etc2Rgb8A1Unorm | ColorFormat::Etc2Rgb8A1UnormSrgb => {
            etc::decode_etc2_rgb8_a1(data, w, h)
        }
        ColorFormat::Etc2Rgba8Unorm | ColorFormat::Etc2Rgba8UnormSrgb => {
            etc::decode_etc2_rgba8(data, w, h)
        }
        ColorFormat::EacR11Unorm => etc::decode_eac_r11(data, w, h),
        ColorFormat::EacR11Snorm => etc::decode_eac_r11_snorm(data, w, h),
        ColorFormat::EacRg11Unorm => etc::decode_eac_rg11(data, w, h),
        ColorFormat::EacRg11Snorm => etc::decode_eac_rg11_snorm(data, w, h),
        ColorFormat::Astc4x4Unorm | ColorFormat::Astc4x4UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 4, 4)
        }
        ColorFormat::Astc4x4Hdr => astc::decode_astc_hdr_batch(data, w, h, 4, 4),
        ColorFormat::Astc5x4Unorm | ColorFormat::Astc5x4UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 5, 4)
        }
        ColorFormat::Astc5x4Hdr => astc::decode_astc_hdr_batch(data, w, h, 5, 4),
        ColorFormat::Astc5x5Unorm | ColorFormat::Astc5x5UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 5, 5)
        }
        ColorFormat::Astc5x5Hdr => astc::decode_astc_hdr_batch(data, w, h, 5, 5),
        ColorFormat::Astc6x5Unorm | ColorFormat::Astc6x5UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 6, 5)
        }
        ColorFormat::Astc6x5Hdr => astc::decode_astc_hdr_batch(data, w, h, 6, 5),
        ColorFormat::Astc6x6Unorm | ColorFormat::Astc6x6UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 6, 6)
        }
        ColorFormat::Astc6x6Hdr => astc::decode_astc_hdr_batch(data, w, h, 6, 6),
        ColorFormat::Astc8x5Unorm | ColorFormat::Astc8x5UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 8, 5)
        }
        ColorFormat::Astc8x5Hdr => astc::decode_astc_hdr_batch(data, w, h, 8, 5),
        ColorFormat::Astc8x6Unorm | ColorFormat::Astc8x6UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 8, 6)
        }
        ColorFormat::Astc8x6Hdr => astc::decode_astc_hdr_batch(data, w, h, 8, 6),
        ColorFormat::Astc8x8Unorm | ColorFormat::Astc8x8UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 8, 8)
        }
        ColorFormat::Astc8x8Hdr => astc::decode_astc_hdr_batch(data, w, h, 8, 8),
        ColorFormat::Astc10x5Unorm | ColorFormat::Astc10x5UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 10, 5)
        }
        ColorFormat::Astc10x5Hdr => astc::decode_astc_hdr_batch(data, w, h, 10, 5),
        ColorFormat::Astc10x6Unorm | ColorFormat::Astc10x6UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 10, 6)
        }
        ColorFormat::Astc10x6Hdr => astc::decode_astc_hdr_batch(data, w, h, 10, 6),
        ColorFormat::Astc10x8Unorm | ColorFormat::Astc10x8UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 10, 8)
        }
        ColorFormat::Astc10x8Hdr => astc::decode_astc_hdr_batch(data, w, h, 10, 8),
        ColorFormat::Astc10x10Unorm | ColorFormat::Astc10x10UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 10, 10)
        }
        ColorFormat::Astc10x10Hdr => astc::decode_astc_hdr_batch(data, w, h, 10, 10),
        ColorFormat::Astc12x10Unorm | ColorFormat::Astc12x10UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 12, 10)
        }
        ColorFormat::Astc12x10Hdr => astc::decode_astc_hdr_batch(data, w, h, 12, 10),
        ColorFormat::Astc12x12Unorm | ColorFormat::Astc12x12UnormSrgb => {
            astc::decode_astc_ldr_batch(data, w, h, 12, 12)
        }
        ColorFormat::Astc12x12Hdr => astc::decode_astc_hdr_batch(data, w, h, 12, 12),
    }
}
