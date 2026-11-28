//! Drawing the plot: a simple block material (texture array, vertex colour, fixed light and
//! face shading, cut-out foliage, blended water), the chunks meshed by the game's
//! `mesh_chunk` and remeshed only when they change, the fly camera and the edit gizmos.
//!
//! A rewrite of the client's chunk material in a simple form (no curvature, sun, snow, haze
//! nor shadows), on purpose: the client is left untouched (`decisions.md`). The plot is 128 m
//! wide and outside the world, so it is drawn in its own coordinates (the camera stays within
//! a few hundred metres of the origin: `f32` is exact enough).

use std::collections::BTreeMap;
use std::f32::consts::{FRAC_PI_2, TAU};

use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::render_resource::AsBindGroup;
use bevy::shader::ShaderRef;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use nascio_chunk::mesh::{MeshData, mesh_chunk};
use nascio_chunk::tint::ChunkTint;

use crate::app::{Atelier, Tool};
use nascio_atelier::plot::CHUNK;

const SHADER: &str = "embedded://nascio_atelier/blocks.wesl";

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub struct BlockMaterial {
    #[texture(0, dimension = "2d_array")]
    #[sampler(1)]
    pub blocks: Handle<Image>,
    /// x: 1 cuts faces out by their texture's alpha.
    #[uniform(2)]
    pub params: Vec4,
    pub alpha: AlphaMode,
}

impl Material for BlockMaterial {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        self.alpha
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }
}

/// The three materials (opaque, cut-out foliage, water) and the texture array they share.
#[derive(Resource)]
pub struct Materials {
    pub opaque: Handle<BlockMaterial>,
    pub foliage: Handle<BlockMaterial>,
    pub water: Handle<BlockMaterial>,
    pub array: Handle<Image>,
    pub textures_gen: u64,
}

/// Entities of each chunk's meshes.
#[derive(Resource, Default)]
pub struct ChunkEntities(BTreeMap<[i32; 3], Vec<Entity>>);

/// The fly camera.
#[derive(Resource)]
pub struct FlyCam {
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// m/s.
    pub speed: f32,
    /// Mouse captured (look and edit) or free (panel).
    pub captured: bool,
}

impl FlyCam {
    pub fn rotation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, -self.yaw, self.pitch, 0.0)
    }

    pub fn forward(&self) -> Vec3 {
        self.rotation() * Vec3::NEG_Z
    }
}

#[derive(Component)]
pub struct MainCamera;

pub struct RenderPlugin;

impl Plugin for RenderPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "blocks.wesl");
        app.add_plugins(MaterialPlugin::<BlockMaterial>::default())
            .init_resource::<ChunkEntities>()
            .add_systems(Startup, setup)
            .add_systems(
                Update,
                (fly, sync_textures, sync_chunks, gizmos)
                    .chain()
                    .after(crate::ui::input),
            );
    }
}

fn setup(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<BlockMaterial>>,
    atelier: Res<Atelier>,
) {
    let array = images.add(crate::textures::to_image(&atelier.textures));
    let mat = |cut: f32, alpha: AlphaMode| BlockMaterial {
        blocks: array.clone(),
        params: Vec4::new(cut, 0.0, 0.0, 0.0),
        alpha,
    };
    commands.insert_resource(Materials {
        opaque: materials.add(mat(0.0, AlphaMode::Opaque)),
        foliage: materials.add(mat(1.0, AlphaMode::Opaque)),
        water: materials.add(mat(0.0, AlphaMode::Blend)),
        array,
        textures_gen: atelier.textures_gen,
    });
    commands.spawn((
        Camera3d::default(),
        bevy::render::view::Tonemapping::None,
        bevy::render::view::DebandDither::Disabled,
        Projection::from(PerspectiveProjection {
            fov: 70f32.to_radians(),
            near: 0.05,
            far: 2_000.0,
            ..default()
        }),
        MainCamera,
    ));
}

/// Free flight: ZQSD / WASD (physical keys), Space and Shift, the mouse while captured (a
/// click in the view captures it, E or the Escape menu frees it).
#[allow(clippy::too_many_arguments)]
fn fly(
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    motion: Res<AccumulatedMouseMotion>,
    mut cam: ResMut<FlyCam>,
    mut cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    mut camera: Query<&mut Transform, With<MainCamera>>,
    typing: Res<crate::ui::Typing>,
) {
    if let Ok(mut c) = cursor.single_mut() {
        let (grab, visible) = if cam.captured {
            (CursorGrabMode::Locked, false)
        } else {
            (CursorGrabMode::None, true)
        };
        if c.grab_mode != grab {
            c.grab_mode = grab;
            c.visible = visible;
        }
    }
    if cam.captured {
        let d = motion.delta;
        cam.yaw = (cam.yaw + d.x * 0.0025).rem_euclid(TAU);
        cam.pitch = (cam.pitch - d.y * 0.0025).clamp(-FRAC_PI_2 + 0.01, FRAC_PI_2 - 0.01);
    }
    if !typing.0 {
        let axis = |p: KeyCode, n: KeyCode| {
            f32::from(u8::from(keys.pressed(p))) - f32::from(u8::from(keys.pressed(n)))
        };
        let fwd = axis(KeyCode::KeyW, KeyCode::KeyS);
        let right = axis(KeyCode::KeyD, KeyCode::KeyA);
        let up = axis(KeyCode::Space, KeyCode::ShiftLeft);
        let f = cam.forward();
        let flat = Vec3::new(f.x, 0.0, f.z).normalize_or_zero();
        let r = Vec3::new(-flat.z, 0.0, flat.x);
        let v = (flat * fwd + r * right + Vec3::Y * up).normalize_or_zero();
        let step = v * cam.speed * time.delta_secs();
        cam.pos += step;
    }
    if let Ok(mut t) = camera.single_mut() {
        *t = Transform::from_translation(cam.pos).with_rotation(cam.rotation());
    }
}

/// Rebuilds the texture array when the textures were read again.
fn sync_textures(
    atelier: Res<Atelier>,
    mut mats: ResMut<Materials>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<BlockMaterial>>,
) {
    if mats.textures_gen == atelier.textures_gen {
        return;
    }
    mats.textures_gen = atelier.textures_gen;
    let array = images.add(crate::textures::to_image(&atelier.textures));
    for h in [&mats.opaque, &mats.foliage, &mats.water] {
        if let Some(mut m) = materials.get_mut(h) {
            m.blocks = array.clone();
        }
    }
    images.remove(&mats.array);
    mats.array = array;
}

fn to_mesh(m: MeshData) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, m.positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, m.normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, m.colors)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, m.material)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, m.uv);
    mesh.insert_indices(Indices::U32(m.indices));
    mesh
}

/// Remeshes the chunks that changed.
fn sync_chunks(
    mut commands: Commands,
    mut atelier: ResMut<Atelier>,
    mats: Res<Materials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut entities: ResMut<ChunkEntities>,
) {
    if atelier.remesh_all {
        atelier.remesh_all = false;
        atelier.plot.mark_all();
    }
    let dirty = atelier.plot.take_dirty();
    if dirty.is_empty() {
        return;
    }
    let tint = ChunkTint {
        grass: atelier.registry.id("grass"),
        corners: [atelier.grass_tint(); 4],
        water_depth: [u8::MAX; 1024],
    };
    for c in dirty {
        if let Some(old) = entities.0.remove(&c) {
            for e in old {
                commands.entity(e).despawn();
            }
        }
        let m = mesh_chunk(&atelier.plot.padded(c), &atelier.table, &tint);
        let t = Transform::from_translation(Vec3::new(
            (c[0] * CHUNK) as f32,
            (c[1] * CHUNK) as f32,
            (c[2] * CHUNK) as f32,
        ));
        let mut list = Vec::new();
        for (data, mat) in [
            (m.opaque, &mats.opaque),
            (m.foliage, &mats.foliage),
            (m.water, &mats.water),
        ] {
            if data.is_empty() {
                continue;
            }
            // The plot is small: the compact vertices are decoded to floats for the simple
            // material (the client decodes them in its shaders).
            let h = meshes.add(to_mesh(data.unpack()));
            list.push(
                commands
                    .spawn((Mesh3d(h), MeshMaterial3d(mat.clone()), t))
                    .id(),
            );
        }
        entities.0.insert(c, list);
    }
}

fn cell_box(gizmos: &mut Gizmos, lo: [i32; 3], hi: [i32; 3], color: Color) {
    let lo = Vec3::new(lo[0] as f32, lo[1] as f32, lo[2] as f32) - Vec3::splat(0.01);
    let hi =
        Vec3::new(hi[0] as f32 + 1.0, hi[1] as f32 + 1.0, hi[2] as f32 + 1.0) + Vec3::splat(0.01);
    gizmos.cube(
        Transform::from_translation((lo + hi) * 0.5).with_scale(hi - lo),
        color,
    );
}

/// Aimed block, box corners and selection, anchor, and the structure to put.
fn gizmos(mut gizmos: Gizmos, atelier: Res<Atelier>) {
    if let Some(h) = atelier.target {
        cell_box(&mut gizmos, h.block, h.block, Color::srgb(1.0, 1.0, 1.0));
    }
    let lohi = |a: [i32; 3], b: [i32; 3]| {
        (
            std::array::from_fn(|k| a[k].min(b[k])),
            std::array::from_fn(|k| a[k].max(b[k])),
        )
    };
    // A box being selected is cyan (from the first corner to the aimed block before the
    // second click), a validated box yellow.
    let color = if atelier.boxing.is_some() {
        Color::srgb(0.2, 0.9, 1.0)
    } else {
        Color::srgb(1.0, 0.8, 0.1)
    };
    let preview = (atelier.boxing == Some(crate::app::BoxStage::Second))
        .then_some(atelier.target)
        .flatten()
        .map(|h| h.block);
    match (atelier.corner_a, atelier.corner_b.or(preview)) {
        (Some(a), Some(b)) => {
            let (lo, hi) = lohi(a, b);
            cell_box(&mut gizmos, lo, hi, color);
        }
        (Some(a), None) | (None, Some(a)) => cell_box(&mut gizmos, a, a, color),
        _ => {}
    }
    if let Some(a) = atelier.anchor {
        cell_box(&mut gizmos, a, a, Color::srgb(1.0, 0.2, 0.9));
    }
    if atelier.tool == Tool::Place
        && let (Some(h), Some(blocks)) = (atelier.target, atelier.placed_blocks())
    {
        let at = h.before;
        let mut lo = at;
        let mut hi = at;
        for (dx, dy, dz, _) in blocks {
            let p = [at[0] + dx, at[1] + dy, at[2] + dz];
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        cell_box(&mut gizmos, lo, hi, Color::srgb(0.2, 0.9, 1.0));
        cell_box(&mut gizmos, at, at, Color::srgb(1.0, 0.2, 0.9));
    }
}
