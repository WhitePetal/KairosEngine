# Graphics

Textures, materials, meshes, shaders, and the rendering pipeline.

## Language

**PixelDatas**:
An enum over whole array buffers (`U8(Vec<u8>)`, `F16(Vec<u16>)`, `F32(Vec<f32>)`) representing one mip level of texture pixel data. The variant is chosen by the texture format's bit depth — never mixed within a single mip level. Used as encode/decode IO and in `TexturePixels::levels()`.

**Texture pixels** (`TexturePixels`):
The encoded mip chain for a texture revision. PNGs can recreate this view from
their accepted compressed input. A material's logical texture handle alone does
not pin the mip chain.

**GPU texture** (`GpuTexture`):
A validated texture binding and layout for a texture revision. It shares the
logical texture id with the pixel view and can remain published without it.
*Avoid*: Raw `Vec<u8>`, per-element enums, dynamic typing

**SDR format**:
A texture format whose pixel channels fit in 8-bit unsigned or signed integers (Unorm, Snorm, Uint, Sint, Srgb). Encoded/decoded via 8-bit-per-channel RGBA intermediate representation.

**HDR format**:
A texture format whose pixel channels require half-float (f16) or full-float (f32) precision (Float, Ufloat, HDR variants). Encoded/decoded via half-float RGBA intermediate representation.

**Encode**:
Convert a single mip level of RGBA pixel data (`PixelDatas`) into the target `TextureFormat`'s native GPU memory layout (compressed or uncompressed). Pure computation — infallible, no Result. Operates on one mip level per call; the caller loops over mip chains.

**Decode**:
Convert a single mip level of compressed/uncompressed data in a `TextureFormat`'s native GPU layout back to `PixelDatas`. Pure computation — infallible, no Result. Operates on one mip level per call.

**HDR pixel data**:
HDR formats (Float, Ufloat, ASTC HDR) use `PixelDatas::F16` as the input/output intermediate representation, following the target format's native precision. Native f32 formats (e.g. `Rgba32Float`) use `PixelDatas::F32`.

**Color**:
The canonical color value: four `f16` channels in linear light, straight alpha, eight bytes, RGB unbounded. HDR is not a value type; it is field policy (`ColorUsage`). sRGB is an encoding applied at display/serialization edges, never the storage form.
*Avoid*: Color32 as the engine color, storing sRGB channels, a per-value HDR tag

**Color usage**:
The field-level policy (`ColorUsage`) that says whether a color is HDR, whether alpha is shown, and which encoding the editor uses. It mirrors Unity's `[ColorUsage]` attribute and never enters a uniform buffer.
*Avoid*: HDR color type, per-value usage flag

**Source color space**:
A `source_srgb: bool` parameter on encode that tells whether the input data is in sRGB (gamma-corrected) space or linear space. The encode function converts as needed based on the target format: `(source_srgb, target_is_srgb)` determines whether to apply gamma correction. PNG files produce sRGB-encoded data; procedural textures may be linear.
*Avoid*: Hardcoded assumptions about input color space

**Output color space**:
Decode always returns linear RGBA pixel data. The caller can apply sRGB encoding afterward if needed.
