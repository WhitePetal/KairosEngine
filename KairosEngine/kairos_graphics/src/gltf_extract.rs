//! Turning glTF source entities into their first extracted value.
//!
//! [`gltf_source::inventory`](crate::gltf_source::inventory) lists what a source
//! file contains (kind, name, locator, guid hint). An importer needs one
//! more thing before it can write an asset file: the value itself, plus a
//! fingerprint of that value. This module starts with **meshes**.
//!
//! A glTF mesh is a list of primitives, each of which carries its own geometry
//! and material reference. The geometry is read in the mesh's own (local)
//! space: where a node places it is the `Model` asset's business, not the
//! mesh's. A mesh that a scene instance references is still one mesh asset.
//!
//! The other direction is [`export_meshes`]: it writes edited mesh values
//! back into a GLB while leaving the rest of the document (materials,
//! animations, extras, unknown extension data) untouched. The export is
//! limited to the fields this value actually owns: the primitive's geometry
//! and its material reference. Anything the value does not preserve (morph
//! targets, attribute sets outside the five it knows, primitive extensions) is
//! refused instead of silently lost.

use std::collections::HashMap;
use std::fmt;

use kairos_asset::import::{AssetGuid, AssetKind, Fingerprint};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::mesh::Mesh;

/// The canonical value of an imported glTF-derived asset.
///
/// These are authoring values (the editable asset value), not the runtime values
/// the graphics pipeline consumes. A runtime representation is produced from
/// this value by a loader; it is not a second asset and does not get its own
/// GUID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum GltfAssetValue {
    /// A mesh: one or more primitives, in the mesh's local space.
    Mesh(MeshValue),
    /// A skin's joint hierarchy.
    Skeleton(SkeletonValue),
    /// An animation clip: channels targeting glTF nodes.
    AnimationClip(AnimationClipValue),
    /// A material: PBR factors and texture references.
    Material(MaterialValue),
    /// A scene: its node hierarchy and transforms, referencing meshes/skins.
    Model(ModelValue),
    /// A decoded image.
    Texture(TextureValue),
    /// A camera projection.
    Camera(CameraValue),
    /// A KHR_lights_punctual light.
    Light(LightValue),
}

impl GltfAssetValue {
    /// The kind of asset this value is.
    pub fn kind(&self) -> AssetKind {
        match self {
            Self::Mesh(_) => AssetKind::Mesh,
            Self::Skeleton(_) => AssetKind::Skeleton,
            Self::AnimationClip(_) => AssetKind::AnimationClip,
            Self::Material(_) => AssetKind::Material,
            Self::Model(_) => AssetKind::Model,
            Self::Texture(_) => AssetKind::Texture,
            Self::Camera(_) => AssetKind::Camera,
            Self::Light(_) => AssetKind::Light,
        }
    }
}

/// Fingerprints an asset value together with its display name.
///
/// The name is part of the compared content because a source-side rename is a
/// source change. It is not part of an asset file's path — the file name is
/// only where the asset currently lives.
pub fn asset_fingerprint(name: &str, value: &GltfAssetValue) -> Fingerprint {
    let bytes = serde_json::to_vec(&(name, value)).expect("an asset value is serializable");
    Fingerprint::new(&bytes)
}

/// One primitive of a glTF mesh: local-space geometry plus the glTF material
/// index it names.
///
/// The material is kept as its source index for now — resolving it to the
/// material asset's [`AssetGuid`](kairos_asset::import::AssetGuid) is the
/// importer's job once every produced asset has its identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeshPrimitive {
    /// The primitive's geometry, not transformed by any node.
    pub mesh: Mesh,
    /// The glTF material index this primitive names, if any.
    pub material: Option<usize>,
}

/// The editable value of a `Mesh` asset extracted from a glTF mesh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeshValue {
    /// One entry per triangle primitive; the mesh's submeshes.
    pub primitives: Vec<MeshPrimitive>,
}

impl MeshValue {
    /// The content fingerprint of the extracted value.
    ///
    /// It hashes the canonical JSON of the value, so it changes when geometry
    /// or a material reference changes and stays the same when only the
    /// source's formatting/reordering did.
    pub fn fingerprint(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(self).expect("a mesh value is serializable");
        Fingerprint::new(&bytes)
    }
}

/// One extracted mesh: its index in the source file, its name, its value
/// and the value's fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedMesh {
    /// The glTF mesh index (the `mesh/<index>` source locator).
    pub mesh: usize,
    /// The source name, or the same fallback `inventory` gives it.
    pub name: String,
    /// The extracted value.
    pub value: MeshValue,
    /// The value's fingerprint — the base after a successful import.
    pub fingerprint: Fingerprint,
}

/// Extracts every mesh of a glTF or GLB source file.
pub fn extract_meshes(bytes: &[u8]) -> Result<Vec<ExtractedMesh>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    let buffers = gltf::import_buffers(&gltf.document, None, gltf.blob)?;
    Ok(extract_meshes_from_document(&gltf.document, &buffers))
}

/// [`extract_meshes`] for a caller that already parsed the document and loaded
/// its buffers.
pub fn extract_meshes_from_document(
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
) -> Vec<ExtractedMesh> {
    document
        .meshes()
        .map(|gltf_mesh| {
            let primitives = gltf_mesh
                .primitives()
                .filter_map(|primitive| {
                    let material = primitive.material().index();
                    let mesh = crate::mesh::load_mesh_from_primitive(primitive, None, buffers)?;
                    Some(MeshPrimitive { mesh, material })
                })
                .collect();
            let value = MeshValue { primitives };
            let fingerprint = value.fingerprint();
            ExtractedMesh {
                mesh: gltf_mesh.index(),
                name: gltf_mesh
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Mesh {}", gltf_mesh.index())),
                value,
                fingerprint,
            }
        })
        .collect()
}

/// One joint of a glTF skin, kept as the skeleton asset's value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Joint {
    /// The glTF node index this joint is.
    pub node: usize,
    /// The joint's display name (from the node).
    pub name: String,
    /// Index into [`SkeletonValue::joints`] of the parent joint.
    pub parent: Option<usize>,
    /// The joint's inverse bind matrix, when the skin has them.
    pub inverse_bind: Option<[[f32; 4]; 4]>,
}

/// The editable value of a `Skeleton` asset: one glTF skin's joint hierarchy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkeletonValue {
    /// The joints, in the glTF skin's joint order.
    pub joints: Vec<Joint>,
}

impl SkeletonValue {
    /// The content fingerprint of the skeleton value.
    pub fn fingerprint(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(self).expect("a skeleton value is serializable");
        Fingerprint::new(&bytes)
    }
}

/// One extracted skeleton: its skin index, name, value and fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedSkeleton {
    /// The glTF skin index (the `skin/<index>` source locator).
    pub skin: usize,
    /// The source name, or a kind-indexed fallback.
    pub name: String,
    /// The extracted value.
    pub value: SkeletonValue,
    /// The value's fingerprint.
    pub fingerprint: Fingerprint,
}

/// Extracts every skeleton (glTF skin) of a glTF or GLB source file.
pub fn extract_skeletons(bytes: &[u8]) -> Result<Vec<ExtractedSkeleton>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    let buffers = gltf::import_buffers(&gltf.document, None, gltf.blob)?;
    Ok(extract_skeletons_from_document(&gltf.document, &buffers))
}

/// [`extract_skeletons`] for an already parsed document and loaded buffers.
pub fn extract_skeletons_from_document(
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
) -> Vec<ExtractedSkeleton> {
    let mut parents: HashMap<usize, usize> = HashMap::new();
    for node in document.nodes() {
        for child in node.children() {
            parents.insert(child.index(), node.index());
        }
    }

    document
        .skins()
        .map(|skin| {
            let joint_nodes: Vec<_> = skin.joints().collect();
            let joint_index: HashMap<usize, usize> = joint_nodes
                .iter()
                .enumerate()
                .map(|(index, node)| (node.index(), index))
                .collect();
            let reader = skin.reader(|buffer| Some(&buffers[buffer.index()].0));
            let inverse: Vec<[[f32; 4]; 4]> = reader
                .read_inverse_bind_matrices()
                .map(|matrices| matrices.collect())
                .unwrap_or_default();

            let joints = joint_nodes
                .iter()
                .enumerate()
                .map(|(index, node)| Joint {
                    node: node.index(),
                    name: node
                        .name()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Joint {index}")),
                    parent: parents
                        .get(&node.index())
                        .and_then(|parent| joint_index.get(parent))
                        .copied(),
                    inverse_bind: inverse.get(index).copied(),
                })
                .collect();
            let value = SkeletonValue { joints };
            let fingerprint = value.fingerprint();
            ExtractedSkeleton {
                skin: skin.index(),
                name: skin
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Skeleton {}", skin.index())),
                value,
                fingerprint,
            }
        })
        .collect()
}

/// Which property of its target node an animation channel drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationProperty {
    /// Node translation.
    Translation,
    /// Node rotation, a quaternion.
    Rotation,
    /// Node scale.
    Scale,
    /// Morph-target weights.
    MorphTargetWeights,
}

/// How the keyframes between two samples are interpolated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationInterpolation {
    /// Linear interpolation.
    Linear,
    /// Hold the previous value.
    Step,
    /// Cubic spline.
    CubicSpline,
}

/// The sampled values of one animation channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationValues {
    /// Translation samples (`VEC3`).
    Translations(Vec<[f32; 3]>),
    /// Rotation quaternion samples (`[x, y, z, w]`).
    Rotations(Vec<[f32; 4]>),
    /// Scale samples (`VEC3`).
    Scales(Vec<[f32; 3]>),
    /// Morph-target weight samples (flattened per target).
    MorphTargetWeights(Vec<f32>),
}

/// One channel of an animation clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnimationChannel {
    /// The target glTF node index.
    pub node: usize,
    /// Which node property the channel drives.
    pub property: AnimationProperty,
    /// How samples are interpolated.
    pub interpolation: AnimationInterpolation,
    /// Keyframe times in seconds.
    pub times: Vec<f32>,
    /// Sampled values, one per time (rotations and morph weights are converted
    /// to `f32`).
    pub values: AnimationValues,
}

/// The editable value of an `AnimationClip` asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnimationClipValue {
    /// The clip's channels.
    pub channels: Vec<AnimationChannel>,
}

impl AnimationClipValue {
    /// The content fingerprint of the clip value.
    pub fn fingerprint(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(self).expect("an animation value is serializable");
        Fingerprint::new(&bytes)
    }
}

/// One extracted animation clip: its animation index, name, value and
/// fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedAnimationClip {
    /// The glTF animation index (the `animation/<index>` source locator).
    pub animation: usize,
    /// The source name, or a kind-indexed fallback.
    pub name: String,
    /// The extracted value.
    pub value: AnimationClipValue,
    /// The value's fingerprint.
    pub fingerprint: Fingerprint,
}

/// Extracts every animation clip of a glTF or GLB source file.
pub fn extract_animation_clips(bytes: &[u8]) -> Result<Vec<ExtractedAnimationClip>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    let buffers = gltf::import_buffers(&gltf.document, None, gltf.blob)?;
    Ok(extract_animation_clips_from_document(
        &gltf.document,
        &buffers,
    ))
}

/// [`extract_animation_clips`] for an already parsed document and loaded
/// buffers.
pub fn extract_animation_clips_from_document(
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
) -> Vec<ExtractedAnimationClip> {
    document
        .animations()
        .map(|animation| {
            let channels = animation
                .channels()
                .filter_map(|channel| {
                    let reader = channel.reader(|buffer| Some(&buffers[buffer.index()].0));
                    let times: Vec<f32> = reader.read_inputs()?.collect();
                    let values = match reader.read_outputs()? {
                        gltf::animation::util::ReadOutputs::Translations(samples) => {
                            AnimationValues::Translations(samples.collect())
                        }
                        gltf::animation::util::ReadOutputs::Rotations(samples) => {
                            AnimationValues::Rotations(samples.into_f32().collect())
                        }
                        gltf::animation::util::ReadOutputs::Scales(samples) => {
                            AnimationValues::Scales(samples.collect())
                        }
                        gltf::animation::util::ReadOutputs::MorphTargetWeights(samples) => {
                            AnimationValues::MorphTargetWeights(samples.into_f32().collect())
                        }
                    };
                    let property = match channel.target().property() {
                        gltf::animation::Property::Translation => AnimationProperty::Translation,
                        gltf::animation::Property::Rotation => AnimationProperty::Rotation,
                        gltf::animation::Property::Scale => AnimationProperty::Scale,
                        gltf::animation::Property::MorphTargetWeights => {
                            AnimationProperty::MorphTargetWeights
                        }
                    };
                    let interpolation = match channel.sampler().interpolation() {
                        gltf::animation::Interpolation::Linear => AnimationInterpolation::Linear,
                        gltf::animation::Interpolation::Step => AnimationInterpolation::Step,
                        gltf::animation::Interpolation::CubicSpline => {
                            AnimationInterpolation::CubicSpline
                        }
                    };
                    Some(AnimationChannel {
                        node: channel.target().node().index(),
                        property,
                        interpolation,
                        times,
                        values,
                    })
                })
                .collect();
            let value = AnimationClipValue { channels };
            let fingerprint = value.fingerprint();
            ExtractedAnimationClip {
                animation: animation.index(),
                name: animation
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Animation Clip {}", animation.index())),
                value,
                fingerprint,
            }
        })
        .collect()
}

/// The decoded pixel layout of a [`TextureValue`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImagePixelLayout {
    /// Red only, 8 bits.
    R8,
    /// Red, green, 8 bits each.
    R8G8,
    /// Red, green, blue, 8 bits each.
    R8G8B8,
    /// Red, green, blue, alpha, 8 bits each.
    R8G8B8A8,
    /// Red only, 16 bits.
    R16,
    /// Red, green, 16 bits each.
    R16G16,
    /// Red, green, blue, 16 bits each.
    R16G16B16,
    /// Red, green, blue, alpha, 16 bits each.
    R16G16B16A16,
    /// Three 32-bit floats.
    R32G32B32Float,
    /// Four 32-bit floats.
    R32G32B32A32Float,
}

/// The editable value of a `Texture` asset: the decoded image.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextureValue {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Pixel layout.
    pub format: ImagePixelLayout,
    /// Pixel bytes in [`TextureValue::format`]'s layout.
    pub pixels: Vec<u8>,
}

impl TextureValue {
    /// The content fingerprint of the texture value.
    ///
    /// It covers the decoded pixels (not the file bytes): re-encoding a PNG
    /// without changing its pixels must not look like an edit.
    pub fn fingerprint(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(self).expect("a texture value is serializable");
        Fingerprint::new(&bytes)
    }
}

/// One extracted texture: its glTF image index, name, value and fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedTexture {
    /// The glTF image index (the `image/<index>` source locator).
    pub image: usize,
    /// The source name, or a kind-indexed fallback.
    pub name: String,
    /// The extracted value.
    pub value: TextureValue,
    /// The value's fingerprint.
    pub fingerprint: Fingerprint,
}

/// Extracts every image of a glTF or GLB source file as a Texture.
///
/// Images are decoded through the glTF crate's image loader (8/16-bit and
/// float layouts become [`ImagePixelLayout`]). External URI images are resolved
/// relative to nothing (a GLB is self-contained); a document that needs a base
/// path is an error for now.
pub fn extract_textures(bytes: &[u8]) -> Result<Vec<ExtractedTexture>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    let buffers = gltf::import_buffers(&gltf.document, None, gltf.blob)?;
    let images = gltf::import_images(&gltf.document, None, &buffers)?;
    Ok(gltf
        .document
        .images()
        .zip(images)
        .map(|(image, data)| {
            let format = match data.format {
                gltf::image::Format::R8 => ImagePixelLayout::R8,
                gltf::image::Format::R8G8 => ImagePixelLayout::R8G8,
                gltf::image::Format::R8G8B8 => ImagePixelLayout::R8G8B8,
                gltf::image::Format::R8G8B8A8 => ImagePixelLayout::R8G8B8A8,
                gltf::image::Format::R16 => ImagePixelLayout::R16,
                gltf::image::Format::R16G16 => ImagePixelLayout::R16G16,
                gltf::image::Format::R16G16B16 => ImagePixelLayout::R16G16B16,
                gltf::image::Format::R16G16B16A16 => ImagePixelLayout::R16G16B16A16,
                gltf::image::Format::R32G32B32FLOAT => ImagePixelLayout::R32G32B32Float,
                gltf::image::Format::R32G32B32A32FLOAT => ImagePixelLayout::R32G32B32A32Float,
            };
            let value = TextureValue {
                width: data.width,
                height: data.height,
                format,
                pixels: data.pixels,
            };
            let fingerprint = value.fingerprint();
            ExtractedTexture {
                image: image.index(),
                name: image
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Texture {}", image.index())),
                value,
                fingerprint,
            }
        })
        .collect())
}

/// The projection of a [`CameraValue`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraProjection {
    /// A perspective frustum.
    Perspective {
        /// Aspect ratio; `None` means the aspect is decided by the viewport.
        aspect_ratio: Option<f32>,
        /// Vertical field of view in radians.
        yfov: f32,
        /// Far plane distance; `None` means infinite.
        zfar: Option<f32>,
        /// Near plane distance.
        znear: f32,
    },
    /// An orthographic box.
    Orthographic {
        /// Half-width of the view.
        xmag: f32,
        /// Half-height of the view.
        ymag: f32,
        /// Far plane distance.
        zfar: f32,
        /// Near plane distance.
        znear: f32,
    },
}

/// The editable value of a `Camera` asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraValue {
    /// The camera's projection.
    pub projection: CameraProjection,
}

impl CameraValue {
    /// The content fingerprint of the camera value.
    pub fn fingerprint(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(self).expect("a camera value is serializable");
        Fingerprint::new(&bytes)
    }
}

/// One extracted camera: its glTF camera index, name, value and fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedCamera {
    /// The glTF camera index (the `camera/<index>` source locator).
    pub camera: usize,
    /// The source name, or a kind-indexed fallback.
    pub name: String,
    /// The extracted value.
    pub value: CameraValue,
    /// The value's fingerprint.
    pub fingerprint: Fingerprint,
}

/// Extracts every camera of a glTF or GLB source file.
pub fn extract_cameras(bytes: &[u8]) -> Result<Vec<ExtractedCamera>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    Ok(extract_cameras_from_document(&gltf.document))
}

/// [`extract_cameras`] for an already parsed document.
pub fn extract_cameras_from_document(document: &gltf::Document) -> Vec<ExtractedCamera> {
    document
        .cameras()
        .map(|camera| {
            let projection = match camera.projection() {
                gltf::camera::Projection::Perspective(perspective) => {
                    CameraProjection::Perspective {
                        aspect_ratio: perspective.aspect_ratio(),
                        yfov: perspective.yfov(),
                        zfar: perspective.zfar(),
                        znear: perspective.znear(),
                    }
                }
                gltf::camera::Projection::Orthographic(orthographic) => {
                    CameraProjection::Orthographic {
                        xmag: orthographic.xmag(),
                        ymag: orthographic.ymag(),
                        zfar: orthographic.zfar(),
                        znear: orthographic.znear(),
                    }
                }
            };
            let value = CameraValue { projection };
            let fingerprint = value.fingerprint();
            ExtractedCamera {
                camera: camera.index(),
                name: camera
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Camera {}", camera.index())),
                value,
                fingerprint,
            }
        })
        .collect()
}

/// The kind of a punctual light.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    /// Infinitely far light with a direction.
    Directional,
    /// Point light.
    Point,
    /// Cone light.
    Spot,
}

/// The editable value of a `Light` asset (KHR_lights_punctual).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LightValue {
    /// Directional, point or spot.
    pub kind: LightKind,
    /// Light colour (RGB).
    pub color: [f32; 3],
    /// Intensity (candela for point/spot, lux for directional).
    pub intensity: f32,
    /// Cutoff distance; `None` means no cutoff.
    pub range: Option<f32>,
    /// Spot inner cone angle in radians.
    pub inner_cone_angle: Option<f32>,
    /// Spot outer cone angle in radians.
    pub outer_cone_angle: Option<f32>,
}

impl LightValue {
    /// The content fingerprint of the light value.
    pub fn fingerprint(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(self).expect("a light value is serializable");
        Fingerprint::new(&bytes)
    }
}

/// One extracted light: its index in the KHR_lights_punctual lights array,
/// name, value and fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedLight {
    /// The light index (the `light/<index>` source locator).
    pub light: usize,
    /// The source name, or a kind-indexed fallback.
    pub name: String,
    /// The extracted value.
    pub value: LightValue,
    /// The value's fingerprint.
    pub fingerprint: Fingerprint,
}

/// Extracts every punctual light of a glTF or GLB source file.
///
/// Lights live in the root-level `KHR_lights_punctual` extension, not in a core
/// glTF array. A light whose `type` is not one of directional/point/spot is
/// skipped (the document is invalid there).
pub fn extract_lights(bytes: &[u8]) -> Result<Vec<ExtractedLight>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    Ok(extract_lights_from_document(&gltf.document))
}

/// [`extract_lights`] for an already parsed document.
pub fn extract_lights_from_document(document: &gltf::Document) -> Vec<ExtractedLight> {
    use gltf::json::extensions::scene::khr_lights_punctual::Type as JsonLightType;
    use gltf::json::validation::Checked;

    let root = document.as_json();
    let Some(lights) = root
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.khr_lights_punctual.as_ref())
        .map(|lights| lights.lights.as_slice())
    else {
        return Vec::new();
    };

    lights
        .iter()
        .enumerate()
        .filter_map(|(index, light)| {
            let kind = match light.type_.as_ref() {
                Checked::Valid(JsonLightType::Directional) => LightKind::Directional,
                Checked::Valid(JsonLightType::Point) => LightKind::Point,
                Checked::Valid(JsonLightType::Spot) => LightKind::Spot,
                Checked::Invalid => return None,
            };
            let value = LightValue {
                kind,
                color: light.color,
                intensity: light.intensity,
                range: light.range,
                inner_cone_angle: light.spot.as_ref().map(|spot| spot.inner_cone_angle),
                outer_cone_angle: light.spot.as_ref().map(|spot| spot.outer_cone_angle),
            };
            let fingerprint = value.fingerprint();
            Some(ExtractedLight {
                light: index,
                name: light
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("Light {index}")),
                value,
                fingerprint,
            })
        })
        .collect()
}

/// One node of a glTF scene, as a Model asset's value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelNode {
    /// The node's display name (the node's own, or a `Node <index>` fallback).
    pub name: String,
    /// The node's local transform as a column-major 4x4 matrix.
    pub transform: [[f32; 4]; 4],
    /// Child nodes, as indices into [`ModelValue::nodes`].
    pub children: Vec<usize>,
    /// The glTF mesh index this node instantiates, if any.
    pub mesh: Option<usize>,
    /// The glTF skin index this node uses, if any.
    pub skin: Option<usize>,
    /// The glTF camera index this node uses, if any.
    pub camera: Option<usize>,
}

/// The editable value of a `Model` asset: a glTF scene's node hierarchy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelValue {
    /// Root nodes, as indices into [`ModelValue::nodes`].
    pub roots: Vec<usize>,
    /// The reachable nodes, in traversal order.
    pub nodes: Vec<ModelNode>,
}

impl ModelValue {
    /// The content fingerprint of the model value.
    pub fn fingerprint(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(self).expect("a model value is serializable");
        Fingerprint::new(&bytes)
    }
}

/// One extracted model: its scene index, name, value and fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedModel {
    /// The glTF scene index (the `scene/<index>` source locator).
    pub scene: usize,
    /// The source name, or a kind-indexed fallback.
    pub name: String,
    /// The extracted value.
    pub value: ModelValue,
    /// The value's fingerprint.
    pub fingerprint: Fingerprint,
}

/// Extracts every scene of a glTF or GLB source file as a Model.
pub fn extract_models(bytes: &[u8]) -> Result<Vec<ExtractedModel>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    Ok(extract_models_from_document(&gltf.document))
}

fn collect_scene_node<'a>(
    node: &gltf::Node<'a>,
    order: &mut Vec<gltf::Node<'a>>,
    local: &mut HashMap<usize, usize>,
) {
    if local.contains_key(&node.index()) {
        return;
    }
    local.insert(node.index(), order.len());
    order.push(node.clone());
    for child in node.children() {
        collect_scene_node(&child, order, local);
    }
}

/// [`extract_models`] for an already parsed document.
pub fn extract_models_from_document(document: &gltf::Document) -> Vec<ExtractedModel> {
    document
        .scenes()
        .map(|scene| {
            let mut order: Vec<gltf::Node<'_>> = Vec::new();
            let mut local: HashMap<usize, usize> = HashMap::new();
            let mut roots = Vec::new();
            for node in scene.nodes() {
                collect_scene_node(&node, &mut order, &mut local);
                roots.push(local[&node.index()]);
            }

            let nodes = order
                .iter()
                .map(|node| ModelNode {
                    name: node
                        .name()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Node {}", node.index())),
                    transform: node.transform().matrix(),
                    children: node
                        .children()
                        .filter_map(|child| local.get(&child.index()).copied())
                        .collect(),
                    mesh: node.mesh().map(|mesh| mesh.index()),
                    skin: node.skin().map(|skin| skin.index()),
                    camera: node.camera().map(|camera| camera.index()),
                })
                .collect();
            let value = ModelValue { roots, nodes };
            let fingerprint = value.fingerprint();
            ExtractedModel {
                scene: scene.index(),
                name: scene
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Model {}", scene.index())),
                value,
                fingerprint,
            }
        })
        .collect()
}

/// glTF's alpha mode, copied into a material value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialAlphaMode {
    /// Alpha is ignored.
    Opaque,
    /// Alpha is compared to the cutoff.
    Mask,
    /// Alpha is used for compositing.
    Blend,
}

/// The editable value of a `Material` asset extracted from a glTF material.
///
/// Texture references stay glTF texture indices for now, like a mesh
/// primitive's `material`; resolving them to texture assets' guids is the
/// importer's job once every produced asset has its identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialValue {
    /// Base colour factor (RGBA).
    pub base_color_factor: [f32; 4],
    /// Base colour texture index.
    pub base_color_texture: Option<usize>,
    /// Metalness.
    pub metallic_factor: f32,
    /// Roughness.
    pub roughness_factor: f32,
    /// Metallic-roughness texture index.
    pub metallic_roughness_texture: Option<usize>,
    /// Normal map texture index.
    pub normal_texture: Option<usize>,
    /// Emissive factor (RGB).
    pub emissive_factor: [f32; 3],
    /// Emissive texture index.
    pub emissive_texture: Option<usize>,
    /// Alpha mode.
    pub alpha_mode: MaterialAlphaMode,
    /// Alpha cutoff for [`MaterialAlphaMode::Mask`].
    pub alpha_cutoff: Option<f32>,
    /// Whether both faces are rendered.
    pub double_sided: bool,
}

impl MaterialValue {
    /// The content fingerprint of the material value.
    pub fn fingerprint(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(self).expect("a material value is serializable");
        Fingerprint::new(&bytes)
    }
}

/// One extracted material: its glTF material index, name, value and
/// fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedMaterial {
    /// The glTF material index (the `material/<index>` source locator).
    pub material: usize,
    /// The source name, or a kind-indexed fallback.
    pub name: String,
    /// The extracted value.
    pub value: MaterialValue,
    /// The value's fingerprint.
    pub fingerprint: Fingerprint,
}

/// Extracts every material of a glTF or GLB source file.
pub fn extract_materials(bytes: &[u8]) -> Result<Vec<ExtractedMaterial>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    Ok(extract_materials_from_document(&gltf.document))
}

/// [`extract_materials`] for an already parsed document.
pub fn extract_materials_from_document(document: &gltf::Document) -> Vec<ExtractedMaterial> {
    document
        .materials()
        .map(|material| {
            let pbr = material.pbr_metallic_roughness();
            let value = MaterialValue {
                base_color_factor: pbr.base_color_factor(),
                base_color_texture: pbr.base_color_texture().map(|info| info.texture().index()),
                metallic_factor: pbr.metallic_factor(),
                roughness_factor: pbr.roughness_factor(),
                metallic_roughness_texture: pbr
                    .metallic_roughness_texture()
                    .map(|info| info.texture().index()),
                normal_texture: material
                    .normal_texture()
                    .map(|normal| normal.texture().index()),
                emissive_factor: material.emissive_factor(),
                emissive_texture: material
                    .emissive_texture()
                    .map(|info| info.texture().index()),
                alpha_mode: match material.alpha_mode() {
                    gltf::material::AlphaMode::Opaque => MaterialAlphaMode::Opaque,
                    gltf::material::AlphaMode::Mask => MaterialAlphaMode::Mask,
                    gltf::material::AlphaMode::Blend => MaterialAlphaMode::Blend,
                },
                alpha_cutoff: material.alpha_cutoff(),
                double_sided: material.double_sided(),
            };
            let fingerprint = value.fingerprint();
            ExtractedMaterial {
                material: material.index().unwrap_or(0),
                name: material
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Material {}", material.index().unwrap_or(0))),
                value,
                fingerprint,
            }
        })
        .collect()
}

/// One mesh value to write back into its source file.
#[derive(Clone, Copy, Debug)]
pub struct MeshEdit<'a> {
    /// The glTF mesh index (the `mesh/<index>` locator).
    pub mesh: usize,
    /// The mesh's display name.
    pub name: &'a str,
    /// The edited value.
    pub value: &'a MeshValue,
    /// When set, the asset's guid is written to the mesh's `extras` so a later
    /// import can find the same asset after a rename or a reorder.
    pub guid: Option<AssetGuid>,
}

/// Why an export could not be written.
#[derive(Debug)]
pub enum MeshExportError {
    /// The bytes are not a binary glTF container.
    NotGlb,
    /// The glTF document is invalid.
    InvalidGltf(String),
    /// JSON could not be read or written.
    Json(String),
    /// The value owns something this export cannot faithfully write (morph
    /// targets, an attribute it does not know, …).
    Unsupported(String),
}

impl fmt::Display for MeshExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotGlb => f.write_str("not a binary glTF (.glb) document"),
            Self::InvalidGltf(error) => write!(f, "invalid glTF: {error}"),
            Self::Json(error) => write!(f, "glTF JSON: {error}"),
            Self::Unsupported(what) => write!(f, "mesh export does not support {what}"),
        }
    }
}

impl std::error::Error for MeshExportError {}

impl From<serde_json::Error> for MeshExportError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error.to_string())
    }
}

const JSON_CHUNK: u32 = 0x4E4F_534A;
const BIN_CHUNK: u32 = 0x004E_4942;

/// Writes edited mesh values back into a GLB.
///
/// Only the primitives' geometry (`POSITION`, `NORMAL`, `TANGENT`,
/// `TEXCOORD_0`, `COLOR_0`, `indices`) and the mesh's
/// `extras.kairos_asset_guid` are written. The rest of the JSON is kept as it
/// was: the old accessors and buffer views stay in the arrays (unused), the new
/// ones are appended, and other entities are untouched. A mesh whose primitive
/// shape the value cannot represent is refused with
/// [`MeshExportError::Unsupported`].
pub fn export_meshes(bytes: &[u8], edits: &[MeshEdit<'_>]) -> Result<Vec<u8>, MeshExportError> {
    gltf::Gltf::from_slice(bytes)
        .map_err(|error| MeshExportError::InvalidGltf(error.to_string()))?;
    let (json_bytes, mut bin) = split_glb(bytes)?;
    let mut root: Value = serde_json::from_slice(&json_bytes)?;

    for edit in edits {
        apply_mesh_edit(&mut root, &mut bin, edit)?;
    }

    let buffer = root
        .get_mut("buffers")
        .and_then(Value::as_array_mut)
        .and_then(|buffers| buffers.first_mut())
        .and_then(Value::as_object_mut)
        .ok_or_else(|| MeshExportError::Unsupported("a GLB without a buffer".to_owned()))?;
    buffer.insert("byteLength".to_owned(), json!(bin.len() as u64));

    let json_bytes = serde_json::to_vec(&root)?;
    let glb = assemble_glb(&json_bytes, &bin);
    gltf::Gltf::from_slice(&glb)
        .map_err(|error| MeshExportError::InvalidGltf(error.to_string()))?;
    Ok(glb)
}

fn apply_mesh_edit(
    root: &mut Value,
    bin: &mut Vec<u8>,
    edit: &MeshEdit<'_>,
) -> Result<(), MeshExportError> {
    let primitive_count = root
        .get("meshes")
        .and_then(Value::as_array)
        .and_then(|meshes| meshes.get(edit.mesh))
        .and_then(|mesh| mesh.get("primitives"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .ok_or_else(|| MeshExportError::Unsupported(format!("mesh/{} primitives", edit.mesh)))?;

    if primitive_count != edit.value.primitives.len() {
        return Err(MeshExportError::Unsupported(format!(
            "mesh/{}: {} source primitives vs {} in the value",
            edit.mesh,
            primitive_count,
            edit.value.primitives.len()
        )));
    }

    for index in 0..primitive_count {
        // Take the primitive out of the JSON so the rewrite can append to the
        // root's accessor arrays without holding a second mutable borrow of it.
        let mut primitive = std::mem::take(&mut root["meshes"][edit.mesh]["primitives"][index]);
        let result = rewrite_primitive(root, bin, &mut primitive, &edit.value.primitives[index]);
        root["meshes"][edit.mesh]["primitives"][index] = primitive;
        result.map_err(|error| match error {
            MeshExportError::Unsupported(what) => {
                MeshExportError::Unsupported(format!("mesh/{}/{index}: {what}", edit.mesh))
            }
            other => other,
        })?;
    }

    let mesh = root
        .get_mut("meshes")
        .and_then(Value::as_array_mut)
        .and_then(|meshes| meshes.get_mut(edit.mesh))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| MeshExportError::Unsupported(format!("mesh/{}", edit.mesh)))?;
    mesh.insert("name".to_owned(), json!(edit.name));
    if let Some(guid) = edit.guid {
        let extras = mesh
            .entry("extras")
            .or_insert_with(|| Value::Object(Map::new()));
        if !extras.is_object() {
            *extras = Value::Object(Map::new());
        }
        extras.as_object_mut().unwrap().insert(
            crate::gltf_source::KAIROS_GUID_EXTRA.to_owned(),
            json!(guid.to_string()),
        );
    }

    Ok(())
}

fn rewrite_primitive(
    root: &mut Value,
    bin: &mut Vec<u8>,
    primitive: &mut Value,
    value: &MeshPrimitive,
) -> Result<(), MeshExportError> {
    let object = primitive.as_object_mut().ok_or_else(|| {
        MeshExportError::Unsupported("a primitive that is not an object".to_owned())
    })?;

    if let Some(mode) = object.get("mode").and_then(Value::as_u64) {
        if mode != 4 {
            return Err(MeshExportError::Unsupported(format!(
                "primitive mode {mode} (triangles only)"
            )));
        }
    }
    if object
        .get("targets")
        .is_some_and(|targets| !targets.is_null())
    {
        return Err(MeshExportError::Unsupported("morph targets".to_owned()));
    }
    if object
        .get("extensions")
        .is_some_and(|extensions| !extensions.is_null())
    {
        return Err(MeshExportError::Unsupported(
            "primitive extensions".to_owned(),
        ));
    }

    let attributes = object
        .get("attributes")
        .and_then(Value::as_object)
        .ok_or_else(|| MeshExportError::Unsupported("a primitive without attributes".to_owned()))?;
    let attribute_names: Vec<String> = attributes.keys().cloned().collect();
    for name in &attribute_names {
        if !matches!(
            name.as_str(),
            "POSITION" | "NORMAL" | "TANGENT" | "TEXCOORD_0" | "COLOR_0"
        ) {
            return Err(MeshExportError::Unsupported(format!("attribute `{name}`")));
        }
    }
    if !attribute_names.iter().any(|name| name == "POSITION") {
        return Err(MeshExportError::Unsupported(
            "a primitive without POSITION".to_owned(),
        ));
    }

    let vertices = &value.mesh.vertices;
    let mut new_attributes = Map::new();

    if attribute_names.iter().any(|name| name == "POSITION") {
        let mut bytes = Vec::with_capacity(vertices.len() * 12);
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for vertex in vertices {
            for axis in 0..3 {
                let component = vertex.position[axis];
                bytes.extend_from_slice(&component.to_le_bytes());
                min[axis] = min[axis].min(component);
                max[axis] = max[axis].max(component);
            }
        }
        let accessor = add_accessor(
            root,
            bin,
            &bytes,
            vertices.len(),
            "VEC3",
            5126,
            Some((json!(min), json!(max))),
            34962,
        )?;
        new_attributes.insert("POSITION".to_owned(), json!(accessor));
    }

    if attribute_names.iter().any(|name| name == "NORMAL") {
        let bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.normal.into_iter())
            .flat_map(f32::to_le_bytes)
            .collect();
        let accessor = add_accessor(root, bin, &bytes, vertices.len(), "VEC3", 5126, None, 34962)?;
        new_attributes.insert("NORMAL".to_owned(), json!(accessor));
    }

    if attribute_names.iter().any(|name| name == "TANGENT") {
        let bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.tangent.into_iter())
            .flat_map(f32::to_le_bytes)
            .collect();
        let accessor = add_accessor(root, bin, &bytes, vertices.len(), "VEC4", 5126, None, 34962)?;
        new_attributes.insert("TANGENT".to_owned(), json!(accessor));
    }

    if attribute_names.iter().any(|name| name == "TEXCOORD_0") {
        let bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| [vertex.texcoord.x(), vertex.texcoord.y()])
            .flat_map(f32::to_le_bytes)
            .collect();
        let accessor = add_accessor(root, bin, &bytes, vertices.len(), "VEC2", 5126, None, 34962)?;
        new_attributes.insert("TEXCOORD_0".to_owned(), json!(accessor));
    }

    if attribute_names.iter().any(|name| name == "COLOR_0") {
        let bytes: Vec<u8> = vertices
            .iter()
            .flat_map(|vertex| vertex.color.into_iter())
            .flat_map(f32::to_le_bytes)
            .collect();
        let accessor = add_accessor(root, bin, &bytes, vertices.len(), "VEC4", 5126, None, 34962)?;
        new_attributes.insert("COLOR_0".to_owned(), json!(accessor));
    }

    let indices: Vec<u8> = value
        .mesh
        .indices
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    let index_accessor = add_accessor(
        root,
        bin,
        &indices,
        value.mesh.indices.len(),
        "SCALAR",
        5123,
        None,
        34963,
    )?;

    object.insert("attributes".to_owned(), Value::Object(new_attributes));
    object.insert("indices".to_owned(), json!(index_accessor));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn add_accessor(
    root: &mut Value,
    bin: &mut Vec<u8>,
    bytes: &[u8],
    count: usize,
    type_: &str,
    component_type: u32,
    bounds: Option<(Value, Value)>,
    target: u32,
) -> Result<u64, MeshExportError> {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let offset = bin.len();
    bin.extend_from_slice(bytes);

    let view_index = root
        .get_mut("bufferViews")
        .and_then(Value::as_array_mut)
        .map(|views| views.len() as u64)
        .ok_or_else(|| MeshExportError::Unsupported("a glTF without bufferViews".to_owned()))?;
    root["bufferViews"].as_array_mut().unwrap().push(json!({
        "buffer": 0,
        "byteOffset": offset as u64,
        "byteLength": bytes.len() as u64,
        "target": target,
    }));

    let mut accessor = Map::new();
    accessor.insert("bufferView".to_owned(), json!(view_index));
    accessor.insert("componentType".to_owned(), json!(component_type));
    accessor.insert("count".to_owned(), json!(count as u64));
    accessor.insert("type".to_owned(), json!(type_));
    if let Some((min, max)) = bounds {
        accessor.insert("min".to_owned(), min);
        accessor.insert("max".to_owned(), max);
    }

    let accessor_index = root
        .get("accessors")
        .and_then(Value::as_array)
        .map(|accessors| accessors.len() as u64)
        .ok_or_else(|| MeshExportError::Unsupported("a glTF without accessors".to_owned()))?;
    root["accessors"]
        .as_array_mut()
        .unwrap()
        .push(Value::Object(accessor));
    Ok(accessor_index)
}

fn split_glb(bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>), MeshExportError> {
    let u32_at = |offset: usize| -> Option<u32> {
        bytes
            .get(offset..offset + 4)
            .map(|slice| u32::from_le_bytes(slice.try_into().unwrap()))
    };
    if bytes.len() < 20 || bytes.get(..4) != Some(b"glTF") {
        return Err(MeshExportError::NotGlb);
    }
    let json_len = u32_at(12).ok_or(MeshExportError::NotGlb)? as usize;
    if u32_at(16) != Some(JSON_CHUNK) {
        return Err(MeshExportError::NotGlb);
    }
    let json_end = 20usize
        .checked_add(json_len)
        .ok_or(MeshExportError::NotGlb)?;
    let json = bytes
        .get(20..json_end)
        .ok_or(MeshExportError::NotGlb)?
        .to_vec();

    if json_end + 8 > bytes.len() || u32_at(json_end + 4) != Some(BIN_CHUNK) {
        return Err(MeshExportError::NotGlb);
    }
    let bin_len = u32_at(json_end).ok_or(MeshExportError::NotGlb)? as usize;
    let bin = bytes
        .get(json_end + 8..json_end + 8 + bin_len)
        .ok_or(MeshExportError::NotGlb)?
        .to_vec();
    Ok((json, bin))
}

fn assemble_glb(json: &[u8], bin: &[u8]) -> Vec<u8> {
    let padded_json = json.len().div_ceil(4) * 4;
    let padded_bin = bin.len().div_ceil(4) * 4;
    let total = 12 + 8 + padded_json + 8 + padded_bin;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(padded_json as u32).to_le_bytes());
    out.extend_from_slice(&JSON_CHUNK.to_le_bytes());
    out.extend_from_slice(json);
    out.resize(12 + 8 + padded_json, b' ');
    out.extend_from_slice(&(padded_bin as u32).to_le_bytes());
    out.extend_from_slice(&BIN_CHUNK.to_le_bytes());
    out.extend_from_slice(bin);
    out.resize(total, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../res/models")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    #[test]
    fn the_committed_glbs_extract_a_mesh_value_with_a_stable_fingerprint() {
        for name in ["Ball.glb", "Plane.glb", "Suzanne.glb", "Cube.glb"] {
            let meshes = extract_meshes(&sample(name)).unwrap();
            assert_eq!(meshes.len(), 1, "{name}");
            assert_eq!(meshes[0].mesh, 0);
            assert!(!meshes[0].name.is_empty());
            assert!(!meshes[0].value.primitives.is_empty(), "{name}");
            assert_eq!(meshes[0].fingerprint, meshes[0].value.fingerprint());
            assert_eq!(
                meshes[0].fingerprint,
                extract_meshes(&sample(name)).unwrap()[0].fingerprint
            );
        }
    }

    #[test]
    fn editing_the_value_changes_the_fingerprint_and_the_round_trip_keeps_it() {
        let mut value = extract_meshes(&sample("Ball.glb")).unwrap().remove(0).value;
        let before = value.fingerprint();
        let json = serde_json::to_string(&value).unwrap();
        let round_trip: MeshValue = serde_json::from_str(&json).unwrap();
        assert_eq!(round_trip.fingerprint(), before);

        let position = &mut value.primitives[0].mesh.vertices[0].position;
        position[0] += 0.25;
        assert_ne!(value.fingerprint(), before);
    }

    #[test]
    fn every_mesh_in_the_document_is_extracted_once() {
        let original = sample("Ball.glb");
        let (json, bin) = split_glb(&original);
        let mut document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let mut copy = document["meshes"][0].clone();
        copy["name"] = serde_json::Value::from("Second");
        document["meshes"].as_array_mut().unwrap().push(copy);
        let patched = repack_glb(&serde_json::to_vec(&document).unwrap(), &bin);

        let meshes = extract_meshes(&patched).unwrap();
        assert_eq!(meshes.len(), 2);
        assert_eq!(meshes[0].mesh, 0);
        assert_eq!(meshes[1].mesh, 1);
        assert_eq!(meshes[1].name, "Second");
        assert_eq!(meshes[0].fingerprint, meshes[1].fingerprint);
    }

    #[test]
    fn a_non_mesh_document_has_no_mesh_values() {
        let empty = br#"{"asset":{"version":"2.0"}}"#;
        assert!(extract_meshes(empty).unwrap().is_empty());
        assert!(extract_meshes(b"not gltf").is_err());
    }

    #[test]
    fn an_edited_mesh_exports_back_and_keeps_its_guid() {
        let bytes = sample("Ball.glb");
        let original = extract_meshes(&bytes).unwrap().remove(0);
        let mut value = original.value.clone();
        value.primitives[0].mesh.vertices[0].position[0] += 0.125;
        let guid = AssetGuid::new();

        let exported = export_meshes(
            &bytes,
            &[MeshEdit {
                mesh: 0,
                name: &original.name,
                value: &value,
                guid: Some(guid),
            }],
        )
        .unwrap();

        let after = extract_meshes(&exported).unwrap().remove(0);
        assert_eq!(after.value, value);
        assert_eq!(after.fingerprint, value.fingerprint());
        assert_ne!(after.fingerprint, original.fingerprint);

        let inventory = crate::gltf_source::inventory(&exported).unwrap();
        let mesh = inventory
            .iter()
            .find(|entry| entry.kind == kairos_asset::import::AssetKind::Mesh)
            .unwrap();
        assert_eq!(mesh.guid, Some(guid));
    }

    #[test]
    fn exporting_one_mesh_leaves_the_other_mesh_alone() {
        let original = sample("Ball.glb");
        let (json, bin) = split_glb(&original);
        let mut document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let mut copy = document["meshes"][0].clone();
        copy["name"] = serde_json::Value::from("Second");
        document["meshes"].as_array_mut().unwrap().push(copy);
        let doubled = repack_glb(&serde_json::to_vec(&document).unwrap(), &bin);

        let before = extract_meshes(&doubled).unwrap();
        let mut edited = before[0].value.clone();
        edited.primitives[0].mesh.vertices[0].position[0] += 0.125;
        let exported = export_meshes(
            &doubled,
            &[MeshEdit {
                mesh: 0,
                name: &before[0].name,
                value: &edited,
                guid: None,
            }],
        )
        .unwrap();

        let after = extract_meshes(&exported).unwrap();
        assert_eq!(after[0].value, edited);
        assert_eq!(after[1].value, before[1].value);
        assert_eq!(after[1].name, "Second");
    }

    #[test]
    fn export_refuses_a_mesh_feature_the_value_does_not_own() {
        let original = sample("Ball.glb");
        let (json, bin) = split_glb(&original);
        let mut document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        document["meshes"][0]["primitives"][0]["targets"] = serde_json::json!([]);
        let patched = repack_glb(&serde_json::to_vec(&document).unwrap(), &bin);
        let value = extract_meshes(&patched).unwrap().remove(0).value;

        let error = export_meshes(
            &patched,
            &[MeshEdit {
                mesh: 0,
                name: "Ball",
                value: &value,
                guid: None,
            }],
        )
        .unwrap_err();
        assert!(
            matches!(error, MeshExportError::Unsupported(ref what) if what.contains("morph targets")),
            "{error}"
        );
    }

    #[test]
    fn a_skin_becomes_a_skeleton_with_joint_order_and_parents() {
        let original = sample("Ball.glb");
        let (json, bin) = split_glb(&original);
        let mut document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        document["nodes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"name": "Bone"}));
        document["nodes"][0]["children"] = serde_json::json!([1]);
        document["skins"] = serde_json::json!([{"name": "Rig", "joints": [0, 1]}]);
        let patched = repack_glb(&serde_json::to_vec(&document).unwrap(), &bin);

        let skeletons = extract_skeletons(&patched).unwrap();
        assert_eq!(skeletons.len(), 1);
        assert_eq!(skeletons[0].skin, 0);
        assert_eq!(skeletons[0].name, "Rig");
        assert_eq!(skeletons[0].value.joints.len(), 2);
        assert_eq!(skeletons[0].value.joints[1].name, "Bone");
        assert_eq!(skeletons[0].value.joints[0].parent, None);
        assert_eq!(skeletons[0].value.joints[1].parent, Some(0));
        assert!(skeletons[0].value.joints[0].inverse_bind.is_none());
        assert_eq!(skeletons[0].fingerprint, skeletons[0].value.fingerprint());
    }

    #[test]
    fn an_animation_becomes_a_clip_with_channels_and_samples() {
        let original = sample("Ball.glb");
        let (json, bin) = split_glb(&original);
        let mut document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let position_accessor = document["meshes"][0]["primitives"][0]["attributes"]["POSITION"]
            .as_u64()
            .unwrap();
        let count = document["accessors"][position_accessor as usize]["count"]
            .as_u64()
            .unwrap();
        let input_accessor = document["accessors"].as_array().unwrap().len();
        document["accessors"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "bufferView": 0, "componentType": 5126, "count": count, "type": "SCALAR"
            }));
        document["animations"] = serde_json::json!([{
            "name": "Wave",
            "channels": [{"sampler": 0, "target": {"node": 0, "path": "translation"}}],
            "samplers": [{"input": input_accessor, "output": position_accessor, "interpolation": "LINEAR"}]
        }]);
        let patched = repack_glb(&serde_json::to_vec(&document).unwrap(), &bin);

        let clips = extract_animation_clips(&patched).unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].animation, 0);
        assert_eq!(clips[0].name, "Wave");
        assert_eq!(clips[0].value.channels.len(), 1);
        let channel = &clips[0].value.channels[0];
        assert_eq!(channel.node, 0);
        assert_eq!(channel.property, AnimationProperty::Translation);
        assert_eq!(channel.interpolation, AnimationInterpolation::Linear);
        assert_eq!(channel.times.len(), count as usize);
        assert!(matches!(
            &channel.values,
            AnimationValues::Translations(samples) if samples.len() == count as usize
        ));
        assert_eq!(clips[0].fingerprint, clips[0].value.fingerprint());
    }

    #[test]
    fn a_material_becomes_a_typed_value_with_its_pbr_fields() {
        let original = sample("Ball.glb");
        let (json, bin) = split_glb(&original);
        let mut document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        document["materials"] = serde_json::json!([{
            "name": "Paint",
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.5, 0.25, 0.125, 1.0],
                "metallicFactor": 0.2,
                "roughnessFactor": 0.7
            },
            "emissiveFactor": [0.1, 0.2, 0.3],
            "alphaMode": "MASK",
            "alphaCutoff": 0.3,
            "doubleSided": true
        }]);
        let patched = repack_glb(&serde_json::to_vec(&document).unwrap(), &bin);

        let materials = extract_materials(&patched).unwrap();
        assert_eq!(materials.len(), 1);
        assert_eq!(materials[0].material, 0);
        assert_eq!(materials[0].name, "Paint");
        let value = &materials[0].value;
        assert_eq!(value.base_color_factor, [0.5, 0.25, 0.125, 1.0]);
        assert_eq!(value.metallic_factor, 0.2);
        assert_eq!(value.roughness_factor, 0.7);
        assert_eq!(value.emissive_factor, [0.1, 0.2, 0.3]);
        assert_eq!(value.alpha_mode, MaterialAlphaMode::Mask);
        assert_eq!(value.alpha_cutoff, Some(0.3));
        assert!(value.double_sided);
        assert_eq!(materials[0].fingerprint, value.fingerprint());
    }

    #[test]
    fn a_scene_becomes_a_model_with_its_node_hierarchy_and_transforms() {
        let bytes = sample("Ball.glb");
        let models = extract_models(&bytes).unwrap();
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert_eq!(model.scene, 0);
        assert_eq!(model.name, "Scene");
        assert_eq!(model.value.roots, [0]);
        assert_eq!(model.value.nodes.len(), 1);
        assert_eq!(model.value.nodes[0].name, "Ball");
        assert_eq!(model.value.nodes[0].mesh, Some(0));
        assert_eq!(
            model.value.nodes[0].transform,
            [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ]
        );
        assert_eq!(model.fingerprint, model.value.fingerprint());
    }

    #[test]
    fn an_image_becomes_a_texture_value_with_decoded_pixels() {
        let png = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../res/textures/white.png"),
        )
        .unwrap();
        let document = serde_json::json!({
            "asset": {"version": "2.0"},
            "images": [{"name": "Dot", "bufferView": 0, "mimeType": "image/png"}],
            "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": png.len()}],
            "buffers": [{"byteLength": png.len()}]
        });
        let bytes = repack_glb(&serde_json::to_vec(&document).unwrap(), &png);

        let textures = extract_textures(&bytes).unwrap();
        assert_eq!(textures.len(), 1);
        assert_eq!(textures[0].image, 0);
        assert_eq!(textures[0].name, "Dot");
        assert_eq!(textures[0].value.width, 2);
        assert_eq!(textures[0].value.height, 2);
        assert!(!textures[0].value.pixels.is_empty());
        assert_eq!(textures[0].fingerprint, textures[0].value.fingerprint());
        assert_eq!(
            textures[0].fingerprint,
            extract_textures(&bytes).unwrap()[0].fingerprint
        );
    }

    #[test]
    fn a_camera_becomes_a_projection_value() {
        let original = sample("Ball.glb");
        let (json, bin) = split_glb(&original);
        let mut document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        document["cameras"] = serde_json::json!([{
            "name": "Eye",
            "type": "perspective",
            "perspective": {"yfov": 0.8, "znear": 0.1, "zfar": 100.0}
        }]);
        let patched = repack_glb(&serde_json::to_vec(&document).unwrap(), &bin);

        let cameras = extract_cameras(&patched).unwrap();
        assert_eq!(cameras.len(), 1);
        assert_eq!(cameras[0].camera, 0);
        assert_eq!(cameras[0].name, "Eye");
        assert_eq!(
            cameras[0].value.projection,
            CameraProjection::Perspective {
                aspect_ratio: None,
                yfov: 0.8,
                zfar: Some(100.0),
                znear: 0.1,
            }
        );
        assert_eq!(cameras[0].fingerprint, cameras[0].value.fingerprint());
    }

    #[test]
    fn a_khr_light_becomes_a_light_value() {
        let original = sample("Ball.glb");
        let (json, bin) = split_glb(&original);
        let mut document: serde_json::Value = serde_json::from_slice(&json).unwrap();
        document["extensionsUsed"] = serde_json::json!(["KHR_lights_punctual"]);
        document["extensions"] = serde_json::json!({
            "KHR_lights_punctual": {
                "lights": [
                    {"name": "Sun", "type": "directional", "color": [1.0, 0.9, 0.8], "intensity": 3.0},
                    {"name": "Lamp", "type": "point", "intensity": 5.0, "range": 10.0},
                    {"name": "Spot", "type": "spot", "intensity": 2.0,
                     "spot": {"innerConeAngle": 0.2, "outerConeAngle": 0.5}}
                ]
            }
        });
        let patched = repack_glb(&serde_json::to_vec(&document).unwrap(), &bin);

        let lights = extract_lights(&patched).unwrap();
        assert_eq!(lights.len(), 3);
        assert_eq!(lights[0].light, 0);
        assert_eq!(lights[0].name, "Sun");
        assert_eq!(lights[0].value.kind, LightKind::Directional);
        assert_eq!(lights[0].value.color, [1.0, 0.9, 0.8]);
        assert_eq!(lights[0].value.intensity, 3.0);
        assert_eq!(lights[1].value.kind, LightKind::Point);
        assert_eq!(lights[1].value.range, Some(10.0));
        assert_eq!(lights[2].value.kind, LightKind::Spot);
        assert_eq!(lights[2].value.inner_cone_angle, Some(0.2));
        assert_eq!(lights[2].value.outer_cone_angle, Some(0.5));
        assert_eq!(lights[0].fingerprint, lights[0].value.fingerprint());
    }

    /// Splits a GLB into its JSON chunk and BIN chunk.
    fn split_glb(bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        assert_eq!(&bytes[..4], b"glTF");
        let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let json = bytes[20..20 + json_len].to_vec();
        let bin_start = 20 + json_len;
        let bin_len =
            u32::from_le_bytes(bytes[bin_start..bin_start + 4].try_into().unwrap()) as usize;
        let bin = bytes[bin_start + 8..bin_start + 8 + bin_len].to_vec();
        (json, bin)
    }

    /// Rebuilds a GLB from JSON and BIN chunks (each padded to 4 bytes).
    fn repack_glb(json: &[u8], bin: &[u8]) -> Vec<u8> {
        let padded_json = (json.len() + 3) / 4 * 4;
        let padded_bin = (bin.len() + 3) / 4 * 4;
        let total = 12 + 8 + padded_json + 8 + padded_bin;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(padded_json as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        out.extend_from_slice(json);
        out.resize(12 + 8 + padded_json, b' ');
        out.extend_from_slice(&(padded_bin as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(bin);
        out.resize(total, 0);
        out
    }
}
