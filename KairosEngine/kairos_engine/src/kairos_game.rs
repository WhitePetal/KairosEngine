//! Kairos's demo scene: the game content behind the editor's Game panel.
//!
//! The scene is a small physics lab: a bright tiled floor, two checkerboard
//! walls, a bobbing Kairos emblem and a shower of differently-sized balls
//! dropped from different heights. Every ball is one ECS entity carrying its
//! mesh, material and physics body; the fixed-step physics system moves it,
//! the shader lights it, the emblem is animated by a system, and a looping
//! background track plays through the audio subsystem.
//!
//! [`KairosGame::new`] assembles the scene once. [`KairosGame::reset`] puts it
//! back into its pre-play state — ball poses and velocities, the emblem's
//! animation clock and the background track — without touching the ECS rails,
//! the camera or the audio listener.

use kairos_ecs::{
    component::Component,
    resource::Resource,
    schedule::Schedules,
    system::{Query, Res},
    world::World,
};
use kairos_graphics::vertex::Vertex;
use kairos_transform::LocalTransform;
use std::f32::consts::FRAC_PI_2;

use crate::{
    Engine,
    audio::{
        AudioEngine, background::BackgroundAudio,
        spatial::spatial_audio_listener::SpatialAudioListenerComponent,
    },
    graphics::{
        camera::Camera, lod_mesh_component::LODMesh, material::Material,
        material_component::MaterialComponent, mesh::Mesh, view_port::GameView,
    },
    math::{float3, quaternion},
    physics::{PhysicsEngine, collider::ColliderMaterial, rigid_body::RigidBody},
    schedule,
    time::Time,
};

// ── The scene's look ──────────────────────────────────────────────────

/// The Game view's clear colour: a fresh, light sky blue. Written to the
/// engine's [`GameView`] resource, which the editor's Game panel pass reads.
pub const SKY_CLEAR_COLOR: [f64; 4] = [0.50, 0.76, 0.96, 1.0];

/// Camera framing the lab: above the floor, looking slightly down at the
/// emblem and the falling balls. 55° vertical field of view leaves both the
/// floor and the highest drop inside the frame.
const GAME_CAMERA_POSITION: float3 = float3::new(0.0, 14.0, -32.0);
const GAME_CAMERA_TARGET: float3 = float3::new(0.0, 7.0, 0.0);
const GAME_CAMERA_FOV: f32 = 55.0;
const GAME_CAMERA_NEAR: f32 = 0.3;
const GAME_CAMERA_FAR: f32 = 1000.0;

/// The floor is one full-UV quad: 100 × 100 m, lying at y = 0. Its collider is
/// a thin box whose top is also y = 0.
const FLOOR_SIZE: f32 = 100.0;
const FLOOR_HALF_EXTENTS: float3 = float3::new(50.0, 0.05, 50.0);
const FLOOR_CENTER_Y: f32 = -0.05;

/// Checkerboard walls: 20 m wide and 14 m tall, standing upright behind the
/// emblem. The quaternion tilts the quad's +Y normal to face the camera (-Z)
/// and its local Z into world up.
const WALL_WIDTH: f32 = 20.0;
const WALL_HEIGHT: f32 = 14.0;
const WALL_CENTER_Y: f32 = 7.0;
const WALL_Z: f32 = 22.0;
const WALL_CENTER_X: f32 = 10.0;
const WALL_YAW: f32 = 0.30;

/// The emblem plaque: a 9.5 m square in front of the walls, gently bobbing and
/// swaying. It uses the Kairos icon artwork.
const EMBLEM_SIZE: f32 = 9.5;
const EMBLEM_POSITION: float3 = float3::new(0.0, 8.5, 17.0);
const EMBLEM_SWAY_SPEED: f32 = 0.75;
const EMBLEM_SWAY_ANGLE: f32 = 0.16;
const EMBLEM_BOB_SPEED: f32 = 1.35;
const EMBLEM_BOB_HEIGHT: f32 = 0.25;

/// The ball shower: a 5 × 5 grid of differently-sized spheres with staggered
/// columns and rows. `BALL_HEIGHT_STEP` is co-prime with its modulus so every
/// ball starts at a different height; the lowest balls land first.
const BALL_COUNT: usize = 25;
const BALL_RESTITUTION: f32 = 0.72;
/// Mild air/rolling drag so the balls roll visibly, then slow to rest instead
/// of traversing the 100 m floor forever.
const BALL_LINEAR_DAMPING: f32 = 0.35;
const BALL_ANGULAR_DAMPING: f32 = 0.35;
const BALL_COLUMNS: usize = 5;
const BALL_COLUMN_SPACING: f32 = 5.5;
const BALL_ROW_SPACING: f32 = 2.2;
const BALL_MIN_RADIUS: f32 = 0.8;
const BALL_RADIUS_STEP: f32 = 0.12;
const BALL_MIN_HEIGHT: f32 = 3.5;
const BALL_HEIGHT_STEP: f32 = 0.6;

/// A single quad covering the material texture once, corner to corner.
///
/// The committed `Plane.glb` is atlas-tiled: its top face only samples one
/// quarter of the texture and mirrors U, which clipped the emblem. The lab's
/// floor, walls and emblem all want the whole artwork, so they share this
/// 1 × 1 quad instead. Local X/Z span -0.5..0.5, the normal is +Y, and UVs run
/// left → right and top → bottom with V = 0 at local +Z (the top of an upright
/// wall after the -90° X tilt).
fn lab_quad_mesh() -> Mesh {
    let corners = [
        (0.5, 0.5, 0.0, 0.0),
        (-0.5, 0.5, 1.0, 0.0),
        (-0.5, -0.5, 1.0, 1.0),
        (0.5, -0.5, 0.0, 1.0),
    ];
    let mut vertices = Vec::with_capacity(corners.len());
    for (x, z, u, v) in corners {
        let mut vertex = Vertex::with_position(float3::new(x, 0.0, z));
        vertex.texcoord = kairos_math::float2::new(u, v);
        vertex.normal = [0.0, 1.0, 0.0];
        vertex.tangent = [1.0, 0.0, 0.0, 1.0];
        vertices.push(vertex);
    }
    // Counter-clockwise seen from +Y (the renderer's front face).
    Mesh::new(vertices, vec![0, 2, 1, 0, 3, 2])
}

/// A ball's initial horizontal velocity and the angular velocity that rolls
/// it across the XZ plane without slipping.
///
/// A sphere dropped straight down has no speed at its contact point, so the
/// floor's friction cannot turn anything into rotation — it only bounces in
/// place. The golden-angle heading spreads the 25 balls around the circle,
/// and the cycling speed sends neighbours down different paths.
fn ball_roll(index: usize, radius: f32) -> (float3, float3) {
    const GOLDEN_ANGLE: f32 = 2.399_963_2;
    let angle = index as f32 * GOLDEN_ANGLE;
    let speed = 1.2 + (index % 4) as f32 * 0.4;
    let linear = float3::new(angle.cos() * speed, 0.0, angle.sin() * speed);
    // ω = (v.z / r, 0, -v.x / r) makes the contact point's velocity zero.
    let angular = float3::new(linear.z() / radius, 0.0, -linear.x() / radius);
    (linear, angular)
}

/// A ball's initial local transform (and the record [`KairosGame::reset`]
/// restores): one ECS entity per ball.
#[derive(Component, Clone, Copy)]
struct DemoBall {
    start: LocalTransform,
    linear_velocity: float3,
    angular_velocity: float3,
}

/// The emblem's animation state: where it was placed and how much animation
/// time it has accumulated. Resetting zeroes the clock and restores `start`.
#[derive(Component)]
struct DemoEmblem {
    start: LocalTransform,
    elapsed: f32,
}

/// Parses a checked-in demo asset reference.
///
/// Gameplay values are expected to come from scenes/documents later; these
/// constants only seed the built-in laboratory and exercise the same durable
/// reference path the documents will use.
fn asset_ref(guid: &str) -> crate::asset::project::AssetRef {
    guid.parse()
        .unwrap_or_else(|error| panic!("invalid demo asset guid {guid}: {error}"))
}

/// Marker: [`KairosGame::new`] assembled the demo into this world. `reset`
/// takes no action on worlds assembled without the demo (headless tests).
#[derive(Resource)]
struct DemoSceneInstalled;

/// The demo's assembly entry.
///
/// Stateless: everything the demo spawns lives in the `World`, and everything
/// it does per frame rides the engine's schedules, so there is no per-frame
/// state to keep here.
pub struct KairosGame;

impl KairosGame {
    pub fn new(engine: &mut Engine) -> Self {
        // One procedural full-UV quad replaces the atlas-tiled Plane.glb for
        // every flat lab surface (floor, walls and emblem plaque).
        let quad_mesh = engine
            .world
            .resource_mut::<crate::asset::Assets<Mesh>>()
            .add(lab_quad_mesh());
        let item_server = engine.world.resource::<crate::asset::AssetServer>().clone();
        let ball_mesh = item_server
            .try_load_ref::<Mesh>(asset_ref("08c6a72c-5d2a-4bc5-8c3a-3cee8bc2f81b"))
            .expect("demo ball mesh reference resolves");

        let floor_material = item_server
            .try_load_ref::<Material>(asset_ref("44233efd-c45f-4771-9aa2-d9f695f36039"))
            .expect("demo floor material reference resolves");
        let wall_red_material = item_server
            .try_load_ref::<Material>(asset_ref("00ae36f6-305e-425f-89f0-2614a88fd8d6"))
            .expect("demo wall material reference resolves");
        let wall_green_material = item_server
            .try_load_ref::<Material>(asset_ref("434fccd6-44db-4813-883e-7a6138d1d77a"))
            .expect("demo wall material reference resolves");
        let logo_material = item_server
            .try_load_ref::<Material>(asset_ref("852298b1-c5d4-451b-8998-31dda019fd76"))
            .expect("demo logo material reference resolves");
        let ball_materials = [
            item_server
                .try_load_ref::<Material>(asset_ref("09effa24-4a1f-44a4-ab83-f2a59a0953c2"))
                .expect("gold ball material reference resolves"),
            item_server
                .try_load_ref::<Material>(asset_ref("cfdf6b52-e275-4c12-b3eb-809270ba4198"))
                .expect("sky ball material reference resolves"),
            item_server
                .try_load_ref::<Material>(asset_ref("6c1890ef-b529-4e15-9760-8b0dc99cb8db"))
                .expect("coral ball material reference resolves"),
            item_server
                .try_load_ref::<Material>(asset_ref("47b9c8b6-660b-4b21-bd9d-63c7d4757f14"))
                .expect("mint ball material reference resolves"),
        ];
        let background_audio = item_server
            .try_load_ref::<crate::audio::audio::AudioAsset>(asset_ref(
                "f886edd3-3d0c-47ad-893a-f144fbecea8e",
            ))
            .expect("demo audio reference resolves");

        // ── Game camera ────────────────────────────────────────────────
        //
        // The game camera is game content: spawn it once, bind it to the view
        // and give the view its sky colour before any Game panel opens.
        let mut game_camera_transform =
            LocalTransform::new(GAME_CAMERA_POSITION, quaternion::IDENTITY, float3::ONE);
        game_camera_transform.look_at(GAME_CAMERA_TARGET, float3::UP);
        let game_camera = Camera::new(GAME_CAMERA_FOV, GAME_CAMERA_NEAR, GAME_CAMERA_FAR);
        let game_camera_entity = engine
            .world
            .spawn((game_camera_transform, game_camera))
            .id();
        {
            let mut view = engine.world.resource_mut::<GameView>();
            view.camera = Some(game_camera_entity);
            view.clear_color = SKY_CLEAR_COLOR;
        }

        // ── Audio: a listener and the looping background music ─────────
        let listener_id = engine
            .world
            .resource_scope::<AudioEngine, _>(|_, mut audio| audio.create_listener());
        if let Some(listener_id) = listener_id {
            engine.world.spawn((
                LocalTransform::new(GAME_CAMERA_POSITION, quaternion::IDENTITY, float3::ONE),
                SpatialAudioListenerComponent {
                    listener_id,
                    priority: 100,
                },
            ));
        }
        engine
            .world
            .spawn(BackgroundAudio::new(background_audio, true));

        // ── Floor: the lab tiling and its static collider ──────────────
        let floor_transform = LocalTransform::new(
            float3::new(0.0, 0.0, 0.0),
            quaternion::IDENTITY,
            float3::new(FLOOR_SIZE, 1.0, FLOOR_SIZE),
        );
        let floor_collider_transform = LocalTransform::new(
            float3::new(0.0, FLOOR_CENTER_Y, 0.0),
            quaternion::IDENTITY,
            float3::ONE,
        );
        let floor_collider = engine
            .world
            .resource_mut::<PhysicsEngine>()
            .insert_immovable_box(FLOOR_HALF_EXTENTS, floor_collider_transform);
        engine.world.spawn((
            floor_transform,
            LODMesh::new(quad_mesh.clone()),
            MaterialComponent::new(floor_material),
            floor_collider,
        ));

        // ── Two checkerboard walls behind the emblem ──────────────────
        //
        // The yaw makes the walls recede back from the plaque like the corner
        // of a lab bay: as each wall runs from its outer edge toward the
        // emblem it recedes (+Z), so the inner edges sit furthest from the
        // camera.
        for (x, yaw, material) in [
            (-WALL_CENTER_X, -WALL_YAW, wall_red_material),
            (WALL_CENTER_X, WALL_YAW, wall_green_material),
        ] {
            let rotation =
                quaternion::from_rotation_y(yaw) * quaternion::from_rotation_x(-FRAC_PI_2);
            let transform = LocalTransform::new(
                float3::new(x, WALL_CENTER_Y, WALL_Z),
                rotation,
                float3::new(WALL_WIDTH, 1.0, WALL_HEIGHT),
            );
            engine.world.spawn((
                transform,
                LODMesh::new(quad_mesh.clone()),
                MaterialComponent::new(material),
            ));
        }

        // ── The Kairos emblem plaque ───────────────────────────────────
        let emblem_start = LocalTransform::new(
            EMBLEM_POSITION,
            quaternion::from_rotation_x(-FRAC_PI_2),
            float3::new(EMBLEM_SIZE, 1.0, EMBLEM_SIZE),
        );
        engine.world.spawn((
            emblem_start,
            LODMesh::new(quad_mesh.clone()),
            MaterialComponent::new(logo_material),
            DemoEmblem {
                start: emblem_start,
                elapsed: 0.0,
            },
        ));

        // ── The ball shower: 25 ECS entities, each with its own body ──
        for index in 0..BALL_COUNT {
            let column = (index % BALL_COLUMNS) as f32;
            let row = (index / BALL_COLUMNS) as f32;
            let stagger = if (index / BALL_COLUMNS) % 2 == 0 {
                0.0
            } else {
                BALL_COLUMN_SPACING * 0.5
            };
            let x = (column - (BALL_COLUMNS as f32 - 1.0) * 0.5) * BALL_COLUMN_SPACING + stagger;
            let z = (row - 2.0) * BALL_ROW_SPACING;
            let height = BALL_MIN_HEIGHT + ((index * 7) % BALL_COUNT) as f32 * BALL_HEIGHT_STEP;
            let radius = BALL_MIN_RADIUS + ((index * 3) % 5) as f32 * BALL_RADIUS_STEP;
            let start = LocalTransform::new(
                float3::new(x, height, z),
                quaternion::IDENTITY,
                float3::ONE * (radius * 2.0),
            );
            let (body, collider) = engine
                .world
                .resource_mut::<PhysicsEngine>()
                .insert_movable_sphere(
                    radius,
                    ColliderMaterial {
                        restitution: BALL_RESTITUTION,
                    },
                    start,
                );
            let (linear_velocity, angular_velocity) = ball_roll(index, radius);
            {
                let mut physics = engine.world.resource_mut::<PhysicsEngine>();
                physics.set_body_velocity(&body, linear_velocity, angular_velocity);
                physics.set_body_damping(&body, BALL_LINEAR_DAMPING, BALL_ANGULAR_DAMPING);
            }
            engine.world.spawn((
                start,
                LODMesh::new(ball_mesh.clone()),
                MaterialComponent::new(ball_materials[index % ball_materials.len()].clone()),
                body,
                collider,
                DemoBall {
                    start,
                    linear_velocity,
                    angular_velocity,
                },
            ));
        }

        // The emblem's gentle bob/sway is a system (the ECS showcase). It is
        // registered once with the scene; reset only rewinds its clock.
        let mut schedules = engine.world.get_resource_or_init::<Schedules>();
        schedules.add_systems(schedule::Update, animate_emblem_system);
        engine.world.insert_resource(DemoSceneInstalled);

        Self
    }

    /// Put the demo back into its pre-play state.
    ///
    /// Balls go back to their starting heights with the same rolling launch
    /// velocities a fresh scene gets, the emblem's animation clock restarts,
    /// and the background track stops and rewinds to the beginning. The camera,
    /// the ECS schedules and the audio listener stay — only what a run changed
    /// is restored, so the editor can stop and play the same scene again.
    pub fn reset(world: &mut World) {
        if !world.contains_resource::<DemoSceneInstalled>() {
            return;
        }

        let balls: Vec<(kairos_ecs::entity::Entity, DemoBall)> = {
            let mut query = world.query::<(kairos_ecs::entity::Entity, &DemoBall)>();
            query
                .iter(world)
                .map(|(entity, ball)| (entity, *ball))
                .collect()
        };
        for (entity, ball) in &balls {
            if let Some(mut transform) = world.get_mut::<LocalTransform>(*entity) {
                *transform = ball.start;
            }
        }
        world.resource_scope::<PhysicsEngine, _>(|world, mut physics| {
            for (entity, ball) in &balls {
                if let Some(body) = world.get::<RigidBody>(*entity) {
                    physics.reset_body(body, ball.start);
                    physics.set_body_velocity(body, ball.linear_velocity, ball.angular_velocity);
                }
            }
        });

        {
            let mut query = world.query::<(&mut DemoEmblem, &mut LocalTransform)>();
            for (mut emblem, mut transform) in query.iter_mut(world) {
                emblem.elapsed = 0.0;
                *transform = emblem.start;
            }
        }

        let mut query = world.query::<&mut BackgroundAudio>();
        for mut background in query.iter_mut(world) {
            background.restart();
        }
    }
}

/// The emblem's per-frame animation: a slight sway around its own vertical
/// axis and a small vertical bob, both driven by `Time` so a paused editor
/// freezes it and `Next Frame` advances it by exactly one frame.
fn animate_emblem_system(
    time: Res<Time>,
    mut emblems: Query<(&mut DemoEmblem, &mut LocalTransform)>,
) {
    let delta = time.delta_time().as_secs_f32();
    for (mut emblem, mut transform) in emblems.iter_mut() {
        emblem.elapsed += delta;
        let elapsed = emblem.elapsed;
        let sway = (elapsed * EMBLEM_SWAY_SPEED).sin() * EMBLEM_SWAY_ANGLE;
        transform.rotation = emblem.start.rotation * quaternion::from_rotation_y(sway);
        transform.translation = float3::new(
            emblem.start.translation.x(),
            emblem.start.translation.y() + (elapsed * EMBLEM_BOB_SPEED).sin() * EMBLEM_BOB_HEIGHT,
            emblem.start.translation.z(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{BALL_COUNT, BALL_MIN_RADIUS, BALL_RADIUS_STEP, ball_roll, lab_quad_mesh};

    #[test]
    fn the_lab_quad_spans_the_whole_texture_with_an_upward_normal() {
        let mesh = lab_quad_mesh();
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.indices.len(), 6);

        let uvs: Vec<[f32; 2]> = mesh
            .vertices
            .iter()
            .map(|vertex| vertex.texcoord.to_array())
            .collect();
        assert_eq!(uvs, vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        for vertex in &mesh.vertices {
            assert_eq!(vertex.normal, [0.0, 1.0, 0.0]);
        }

        // The triangle's geometric normal agrees with the vertex normal, so
        // the back-face culling of the material keeps the front visible.
        let [a, b, c] = [0, 2, 1].map(|index| mesh.vertices[index].position);
        let edge1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let edge2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let normal = [
            edge1[1] * edge2[2] - edge1[2] * edge2[1],
            edge1[2] * edge2[0] - edge1[0] * edge2[2],
            edge1[0] * edge2[1] - edge1[1] * edge2[0],
        ];
        assert!(normal[1] > 0.0, "front face points up: {normal:?}");
    }

    #[test]
    fn every_ball_starts_out_rolling_without_slipping() {
        for index in 0..BALL_COUNT {
            let radius = BALL_MIN_RADIUS + ((index * 3) % 5) as f32 * BALL_RADIUS_STEP;
            let (linear, angular) = ball_roll(index, radius);
            let speed = linear.x().hypot(linear.z());
            assert!(
                speed > 1.0,
                "ball {index} needs sideways speed to start rolling, got {speed}"
            );
            assert_eq!(linear.y(), 0.0);

            // At the bottom of the sphere, ω × r cancels v: rolling, not
            // sliding, over the XZ floor when the sphere lands.
            let contact_x = linear.x() + angular.z() * radius;
            let contact_z = linear.z() - angular.x() * radius;
            assert!(
                contact_x.abs() < 1e-4,
                "ball {index}: contact x {contact_x}"
            );
            assert!(
                contact_z.abs() < 1e-4,
                "ball {index}: contact z {contact_z}"
            );
        }
    }
}
