//! Display curvature (render only): the flat torus is drawn as if it were a sphere of radius
//! `R_vis`, by lowering every vertex by `d² / (2 R_vis)`, with `d` the horizontal distance to the
//! camera. Physics and generation stay flat.
//!
//! - Chunks, water and horizon share one material extension whose vertex shader applies the
//!   drop ([`Curvature`], `curvature.wesl`), measured from the camera position given in the
//!   uniform; the prepass/shadow vertex shader (`curvature_prepass.wesl`) applies the same drop,
//!   so shadows fall on the displayed geometry.
//! - The same extension lights every pixel with its own sun (M4): see `curvature.wesl`.
//! - Frustum culling still uses the flat bounds: chunk bounds are extended downwards by the
//!   largest drop they can get ([`CHUNK_AABB_DROP`]), horizon levels are never culled.
//! - A point at height `H` is visible from height `h` up to `√(2Rh) + √(2RH)` (tangent to the
//!   parabola): the horizon only draws the levels within that range and the fog ends there.

use bevy::asset::RenderAssetUsages;
use bevy::asset::embedded_asset;
use bevy::camera::primitives::Aabb;
use bevy::mesh::{MeshVertexAttribute, MeshVertexBufferLayoutRef, VertexFormat};
use bevy::pbr::{
    ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline,
};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError,
};
use bevy::render::storage::ShaderBuffer;
use bevy::shader::ShaderRef;
use serde::Deserialize;

use crate::fly::FlySettings;

/// Range of the radius accepted from `--curvature-radius` and `--render-config`, m.
pub const RADIUS_MIN_M: f64 = 5_000.0;
pub const RADIUS_MAX_M: f64 = 500_000.0;
/// Largest horizontal distance between the camera and a vertex of a shown chunk, m (maximum
/// view distance, plus a chunk diagonal and the camera's offset within its column).
const CHUNK_REACH_M: f64 = 4_200.0;
/// Extra depth given to chunk bounds so lowered chunks are not culled, m.
pub const CHUNK_AABB_DROP: f32 = drop_at(RADIUS_MIN_M, CHUNK_REACH_M) as f32;

/// Compact chunk vertex (`nascio_chunk::packed`, 3 × `u32`), at shader location 0.
pub const ATTRIBUTE_PACKED: MeshVertexAttribute = MeshVertexAttribute::new(
    "NascioPacked",
    0x6e61_7363_696f_0001,
    VertexFormat::Uint32x3,
);

const SHADER: &str = "embedded://nascio_viewer/curvature.wesl";
const PREPASS_SHADER: &str = "embedded://nascio_viewer/curvature_prepass.wesl";
/// Snow cover gained per °C of cooling with height above the climate cell's mean (5 °C, about
/// 770 m, from bare ground to full cover).
const SNOW_PER_DEGREE: f32 = 0.2;
/// Texture alpha below which foliage is cut out (alpha-mask material; `curvature.wesl` and
/// `curvature_prepass.wesl` have the same constant). The texture mips keep the share of texels
/// above it (`crate::textures`).
pub const FOLIAGE_CUTOFF: f32 = 0.5;
/// Default display radius `R_vis`, m (decided after the author's trial, M4).
pub const DEFAULT_RADIUS_M: f64 = 200_000.0;

/// Rendering parameters of the viewer (`--render-config`, `[render]` section).
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RenderConfig {
    /// Display radius `R_vis`, m; 0 draws the world flat.
    pub curvature_radius_m: f64,
    /// Columns within this many chunks of the camera column draw cut-out foliage; farther
    /// ones draw it opaque (the cut-out inner faces about double a forest's quads). Negative:
    /// no cut-out foliage. Overrides the client's "Distance de transparence" for the session.
    pub foliage_cutout_chunks: i32,
    /// Smallest distances from the camera beyond which chunks are meshed in cells of 2, then
    /// 4 blocks (levels of detail, `nascio_chunk::lod`), m; 0 turns a level off.
    pub lod_distances_m: [f32; 2],
    /// The same as fractions of the view distance: each level starts at the larger of its
    /// distance and its fraction (a long view pushes the levels out, a short one never pulls
    /// them in).
    pub lod_view_fractions: [f32; 2],
    /// Distance beyond which chunks generated here (`--fly`) are meshed in cells of 8 blocks,
    /// m (0: off); in network mode the server's rings decide it. As the server's ring of
    /// cells of 8 by default.
    pub lod_cell8_m: f32,
    /// Distance beyond which the chunks are drawn by regions of 5 × 5 columns, one merged
    /// mesh per material (`fly::REGION`), m; 0: never.
    pub region_from_m: f32,
    /// Shadow distance, m; overrides the client's "Distance des ombres" for the session
    /// (default: the client's).
    pub shadow_distance_m: Option<f32>,
    /// Columns meshed (and generated, `--fly`) ahead of the camera's motion or gaze first
    /// (`[render.ahead]`, `nascio_core::ahead`), as the server sends them.
    pub ahead: nascio_core::ahead::Ahead,
    /// The view under water (`[render.underwater]`).
    pub underwater: crate::underwater::UnderwaterConfig,
    /// The water's surface seen from above (`[render.sea]`).
    pub sea: crate::sea::SeaConfig,
    /// Rain, snow and wet ground (`[render.precipitation]`).
    pub precipitation: crate::precip::PrecipConfig,
    /// Volumetric clouds (`[render.clouds]`).
    pub clouds: crate::volumetric::CloudsConfig,
}

/// Default of [`RenderConfig::lod_distances_m`] (author's choice).
pub const DEFAULT_LOD_DISTANCES_M: [f32; 2] = [256.0, 512.0];
/// Default of [`RenderConfig::lod_view_fractions`] (author's choice).
pub const DEFAULT_LOD_VIEW_FRACTIONS: [f32; 2] = [1.0 / 3.0, 2.0 / 3.0];

/// Full resolution never goes beyond this distance, m, whatever the view (author's decision,
/// 2026-11-30): at a 4 096 m view the fractions would keep it to 1 365 m, and the shadows
/// would draw all of it (`reports/lointain-mesures.md`, step 8).
pub const FULL_DETAIL_MAX_M: f32 = 512.0;

/// Where each level of detail starts for a view distance, m (0: level off): the larger of
/// its distance and its fraction of the view; cells of 2 start at [`FULL_DETAIL_MAX_M`] at
/// most, and cells of 4 never before them.
pub fn lod_starts(distances_m: [f32; 2], fractions: [f32; 2], view_m: f32) -> [f32; 2] {
    let mut s: [f32; 2] = std::array::from_fn(|i| {
        if distances_m[i] > 0.0 {
            distances_m[i].max(fractions[i] * view_m)
        } else {
            0.0
        }
    });
    if s[0] > 0.0 {
        s[0] = s[0].min(FULL_DETAIL_MAX_M);
        if s[1] > 0.0 {
            s[1] = s[1].max(s[0]);
        }
    }
    s
}

/// Default of [`RenderConfig::lod_cell8_m`]: the server's ring of cells of 8.
pub const DEFAULT_LOD_CELL8_M: f32 = 2_048.0;

/// Default of [`RenderConfig::region_from_m`]: beyond the cut-out foliage, the first level
/// of detail and the reach of the edits.
pub const DEFAULT_REGION_FROM_M: f32 = 512.0;

/// Default of [`RenderConfig::foliage_cutout_chunks`] (author's choice).
pub const DEFAULT_FOLIAGE_CUTOUT_CHUNKS: i32 = 4;

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            curvature_radius_m: DEFAULT_RADIUS_M,
            foliage_cutout_chunks: DEFAULT_FOLIAGE_CUTOUT_CHUNKS,
            lod_distances_m: DEFAULT_LOD_DISTANCES_M,
            lod_view_fractions: DEFAULT_LOD_VIEW_FRACTIONS,
            lod_cell8_m: DEFAULT_LOD_CELL8_M,
            region_from_m: DEFAULT_REGION_FROM_M,
            shadow_distance_m: None,
            ahead: nascio_core::ahead::Ahead::default(),
            underwater: crate::underwater::UnderwaterConfig::default(),
            sea: crate::sea::SeaConfig::default(),
            precipitation: crate::precip::PrecipConfig::default(),
            clouds: crate::volumetric::CloudsConfig::default(),
        }
    }
}

impl RenderConfig {
    pub fn from_toml(s: &str) -> anyhow::Result<Self> {
        #[derive(Deserialize)]
        struct File {
            #[serde(default)]
            render: RenderConfig,
        }
        Ok(toml::from_str::<File>(s)?.render)
    }

    /// The radius as a setting: `None` when flat, clamped to the slider range otherwise.
    pub fn radius(&self) -> Option<f64> {
        (self.curvature_radius_m > 0.0)
            .then(|| self.curvature_radius_m.clamp(RADIUS_MIN_M, RADIUS_MAX_M))
    }
}

/// Drop of a point at horizontal distance `d` from the camera, m.
pub const fn drop_at(radius: f64, d: f64) -> f64 {
    d * d / (2.0 * radius)
}

/// Farthest horizontal distance at which a point at height `target` can be seen from height
/// `eye` over a sea at 0 m (both clamped to the sea level).
pub fn visible_range(radius: f64, eye: f64, target: f64) -> f64 {
    (2.0 * radius * eye.max(0.0)).sqrt() + (2.0 * radius * target.max(0.0)).sqrt()
}

/// The vertex shader's coefficient `k = 1 / (2 R)`.
fn coefficient(radius: Option<f64>) -> f32 {
    radius.map_or(0.0, |r| (0.5 / r) as f32)
}

pub type CurvedMaterial = ExtendedMaterial<StandardMaterial, Curvature>;

/// Per-frame data of the curved materials (layout of `Curved` in the shaders). It lives in a
/// shared storage buffer: rewriting it every frame leaves the materials untouched (changing a
/// material re-prepares every chunk that uses it, which cost 8 ms per frame).
#[derive(Clone, Copy, Debug)]
pub struct CurvedUniform {
    /// x: `1 / (2 R)` (0 when flat); y, z, w: camera position in render space.
    pub drop: Vec4,
    /// x, y: camera world x and z (m, wrapped); z: hour angle at the camera; w: δ(N).
    pub sun: Vec4,
    /// `s_fade, s_dark, s_light, s_clear`, m.
    pub seam: Vec4,
    /// x: shadows on; y: direct light scale; z: sky light scale; w: night floor.
    pub light: Vec4,
    /// x: camera world height (m); y: lapse rate (°C/m); z: snow cover per °C; w: unused.
    pub snow: Vec4,
    /// xyz: towards the visible sun at the camera; w: e_vis at the camera (rad).
    pub air: Vec4,
    /// x: cloud cover at the camera; y, z: horizontal distances where the relief starts and
    /// ends fading into the sky (m); w: unused.
    pub haze: Vec4,
    /// xy: drift of the clouds' detail (m, [`crate::weather::WeatherMap::drift`]); z: 1 when
    /// the thin layers are drawn; w: side of the clouds' shadow map's ring (m, 0: none,
    /// [`crate::volumetric::CloudShadow`]).
    pub clouds: Vec4,
    /// The rain ([`crate::precip::rain_gpu`]): x extinction at the camera (1/m), y light lost
    /// at the camera, z extinction coefficient for the map, w wet ground strength; then x the
    /// height under which it rains (m), y the light lost under the heaviest rain, z the map
    /// alpha of that rain, w the wet ground's gloss.
    pub rain: [Vec4; 2],
    /// The sea (`sea::SeaState::gpu`): x: waves on; y, z: Jacobians of full and no foam;
    /// w: slope variance of the ripples; then x: whitecap cover.
    pub sea: [Vec4; 2],
    /// Per wave: wave vector (rad/m), amplitude (m), phase at the camera; then steepness.
    pub waves: [Vec4; 2 * crate::sea::WAVES],
    /// The shore window (`shore::Shore::gpu`): x, y: camera x and z modulo the ring; z, w:
    /// offset to the window's centre; then x: window there; y: debug view; z: trusted half
    /// side; w: reach; then the peak wave and the wind for the coasts.
    pub shore: [Vec4; 4],
}

impl Default for CurvedUniform {
    fn default() -> Self {
        Self {
            drop: Vec4::ZERO,
            sun: Vec4::ZERO,
            seam: Vec4::ZERO,
            light: Vec4::ZERO,
            snow: Vec4::ZERO,
            air: Vec4::ZERO,
            haze: Vec4::ZERO,
            clouds: Vec4::ZERO,
            rain: [Vec4::ZERO; 2],
            sea: [Vec4::ZERO; 2],
            waves: [Vec4::ZERO; 2 * crate::sea::WAVES],
            shore: [Vec4::ZERO; 4],
        }
    }
}

impl CurvedUniform {
    fn floats(&self) -> Vec<f32> {
        [
            self.drop,
            self.sun,
            self.seam,
            self.light,
            self.snow,
            self.air,
            self.haze,
            self.clouds,
        ]
        .iter()
        .chain(&self.rain)
        .chain(&self.sea)
        .chain(&self.waves)
        .chain(&self.shore)
        .flat_map(|v| v.to_array())
        .collect()
    }
}

/// The shared per-frame buffer of the curved materials.
#[derive(Resource)]
pub struct CurvedFrame(pub Handle<ShaderBuffer>);

impl CurvedFrame {
    pub fn new(buffers: &mut Assets<ShaderBuffer>) -> Self {
        let data = CurvedUniform::default().floats();
        Self(buffers.add(ShaderBuffer::new(data, RenderAssetUsages::default())))
    }
}

/// Material extension: display curvature and per-pixel sun.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct Curvature {
    /// [`CurvedUniform`], shared by every curved material.
    #[storage(100, read_only)]
    pub frame: Handle<ShaderBuffer>,
    /// Weather clouds (red), snow cover (green), temperature (blue) and cell height (alpha)
    /// over the whole world (see [`crate::sky::ClimateMaps`]).
    #[texture(101)]
    #[sampler(102)]
    pub climate: Handle<Image>,
    /// Colour of the world's surface (see [`crate::sky::GroundAlbedo`]).
    #[texture(103)]
    #[sampler(104)]
    pub ground: Handle<Image>,
    /// Block textures, one layer per image (see [`crate::textures`]), sampled at the chunk
    /// vertices' UV_1 when their material channel names a layer.
    #[texture(105, dimension = "2d_array")]
    #[sampler(106)]
    pub blocks: Handle<Image>,
    /// Signed distance to the shore and water depth around the camera (see
    /// [`crate::shore`]).
    #[texture(107)]
    #[sampler(108)]
    pub shore: Handle<Image>,
    /// Fetch over the shore window and over the world (see [`crate::fetch`]).
    #[texture(109)]
    #[sampler(110)]
    pub fetch_window: Handle<Image>,
    #[texture(111)]
    #[sampler(112)]
    pub fetch_world: Handle<Image>,
    /// Colour texture of a horizon level (ultra quality, `crate::horizon`), sampled at UV_1
    /// where the material channel `y` is `horizon::HORIZON_TEXTURE`; none elsewhere.
    #[texture(113)]
    #[sampler(114)]
    pub horizon: Option<Handle<Image>>,
    /// The weather over the world ([`crate::weather::WeatherMap`]): cloud layers and shadows.
    #[texture(115)]
    #[sampler(116)]
    pub weather: Handle<Image>,
    /// The wet ground ([`crate::weather::WeatherMap::wet`]).
    #[texture(117)]
    #[sampler(118)]
    pub wet: Handle<Image>,
    /// The volumetric clouds' shadow map ([`crate::volumetric::CloudShadow`]).
    #[texture(119)]
    #[sampler(120)]
    pub cloud_shadow: Handle<Image>,
}

impl MaterialExtension for Curvature {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn prepass_vertex_shader() -> ShaderRef {
        PREPASS_SHADER.into()
    }

    /// Cuts the foliage out in the shadow pass (run only for the alpha-mask material, or when
    /// depth clipping is emulated).
    fn prepass_fragment_shader() -> ShaderRef {
        PREPASS_SHADER.into()
    }

    fn enable_prepass() -> bool {
        true
    }

    fn enable_shadows() -> bool {
        true
    }

    /// Chunk meshes carry one packed attribute ([`ATTRIBUTE_PACKED`]) instead of Bevy's: its
    /// buffer layout replaces the one Bevy built, and the shaders decode it (`PACKED_VERTEX`),
    /// with the flags of the attributes it stands for. The horizon keeps the float attributes.
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        _key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        if !layout.0.contains(ATTRIBUTE_PACKED) {
            return Ok(());
        }
        let prepass = descriptor
            .vertex
            .shader_defs
            .contains(&"PREPASS_PIPELINE".into());
        descriptor.vertex.buffers = vec![
            layout
                .0
                .get_layout(&[ATTRIBUTE_PACKED.at_shader_location(0)])?,
        ];
        let mut defs = vec![
            "PACKED_VERTEX",
            "VERTEX_UVS",
            "VERTEX_UVS_A",
            "VERTEX_UVS_B",
        ];
        if !prepass {
            defs.extend(["VERTEX_NORMALS", "VERTEX_COLORS"]);
        }
        for def in defs {
            descriptor.vertex.shader_defs.push(def.into());
            if let Some(f) = descriptor.fragment.as_mut() {
                f.shader_defs.push(def.into());
            }
        }
        Ok(())
    }
}

/// Textures every curved material samples.
#[derive(Clone)]
pub struct CurvedTextures {
    pub climate: Handle<Image>,
    pub ground: Handle<Image>,
    /// The block texture array.
    pub blocks: Handle<Image>,
    /// The shore field, window fetch and world fetch.
    pub shore: [Handle<Image>; 3],
    pub weather: Handle<Image>,
    pub wet: Handle<Image>,
    pub cloud_shadow: Handle<Image>,
}

/// A curved material for `base`, reading `frame` and sampling `textures`.
pub fn material(
    base: StandardMaterial,
    frame: Handle<ShaderBuffer>,
    textures: CurvedTextures,
) -> CurvedMaterial {
    let CurvedTextures {
        climate,
        ground,
        blocks,
        shore,
        weather,
        wet,
        cloud_shadow,
    } = textures;
    let [shore, fetch_window, fetch_world] = shore;
    CurvedMaterial {
        base,
        extension: Curvature {
            frame,
            climate,
            ground,
            blocks,
            shore,
            fetch_window,
            fetch_world,
            horizon: None,
            weather,
            wet,
            cloud_shadow,
        },
    }
}

/// Bounds of a chunk mesh, extended downwards by the largest drop.
pub fn chunk_aabb(mesh: &nascio_chunk::packed::PackedMesh) -> Option<Aabb> {
    let mut it = mesh
        .vertices
        .iter()
        .map(|&w| Vec3::from(nascio_chunk::packed::decode(w).position));
    let first = it.next()?;
    let (min, max) = it.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p)));
    Some(Aabb::from_min_max(min - Vec3::Y * CHUNK_AABB_DROP, max))
}

pub struct CurvaturePlugin;

impl Plugin for CurvaturePlugin {
    fn build(&self, app: &mut App) {
        // Shared modules imported by curvature.wesl and sky.wesl (audit R2).
        bevy::shader::load_shader_library!(app, "atmosphere.wesl");
        bevy::shader::load_shader_library!(app, "sun.wesl");
        bevy::shader::load_shader_library!(app, "packed.wesl");
        embedded_asset!(app, "curvature.wesl");
        embedded_asset!(app, "curvature_prepass.wesl");
        app.add_plugins(MaterialPlugin::<CurvedMaterial>::default());
    }
}

/// Horizontal distance at which the relief has faded into the sky: the end of the horizon (or
/// of the chunks without it), m.
pub fn relief_end(settings: &FlySettings, horizon_extent_m: f64) -> f32 {
    if settings.horizon && horizon_extent_m > 0.0 {
        horizon_extent_m as f32 * 0.95
    } else {
        settings.view_distance_m
    }
}

/// "Ombres alpha": the foliage material is an alpha mask (its shadow pass runs
/// `curvature_prepass.wesl`, which cuts the shadows out) or opaque (solid shadows, no fragment
/// shader in the shadow pass). The main pass cuts the foliage out in both cases
/// (`curvature.wesl`). Changing the material re-prepares the chunks once.
pub fn sync_foliage_shadows(
    settings: Res<FlySettings>,
    terrain: Option<Res<crate::fly::TerrainMaterials>>,
    mut materials: ResMut<Assets<CurvedMaterial>>,
) {
    let Some(terrain) = terrain else {
        return;
    };
    if !settings.is_changed() && !terrain.is_added() {
        return;
    }
    let mode = if settings.alpha_shadows {
        AlphaMode::Mask(FOLIAGE_CUTOFF)
    } else {
        AlphaMode::Opaque
    };
    if materials
        .get(&terrain.foliage)
        .is_some_and(|m| m.base.alpha_mode != mode)
        && let Some(mut m) = materials.get_mut(&terrain.foliage)
    {
        m.base.alpha_mode = mode;
    }
}

/// Pushes the radius, the camera and the sky to the curved materials' buffer, once per frame.
#[allow(clippy::too_many_arguments)]
pub fn sync_curved(
    settings: Res<FlySettings>,
    cam: Res<crate::fly::FlyCam>,
    camera: Query<&Transform, With<crate::fly::FlyCamera>>,
    sky: Res<crate::sky::SkyState>,
    info: Res<crate::fly::WorldInfo>,
    horizon: Res<crate::horizon::HorizonStats>,
    sea: Res<crate::sea::SeaState>,
    sea_cfg: Res<crate::sea::SeaConfig>,
    shore: Res<crate::shore::Shore>,
    weather: Res<crate::weather::WeatherMap>,
    precip: Res<crate::precip::PrecipConfig>,
    volumetric: Res<crate::volumetric::CloudsConfig>,
    frame: Res<CurvedFrame>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    let Ok(t) = camera.single() else {
        return;
    };
    let a = info.astro;
    let p = sky.sun();
    let d = p.direction();
    let end = relief_end(&settings, horizon.extent_m);
    let t_utc = crate::sea::utc_seconds();
    let sea_state = &*sea;
    let (sea, waves) = sea_state.gpu(&sea_cfg, cam.pos.x, cam.pos.z, t_utc);
    let u = CurvedUniform {
        drop: Vec4::new(
            coefficient(settings.curvature_radius_m),
            t.translation.x,
            t.translation.y,
            t.translation.z,
        ),
        sun: Vec4::new(
            nascio_core::torus::wrap_f64(cam.pos.x) as f32,
            nascio_core::torus::wrap_f64(cam.pos.z) as f32,
            sky.hour_angle as f32,
            sky.declination as f32,
        ),
        seam: Vec4::new(
            a.s_fade as f32,
            a.s_dark as f32,
            a.s_light as f32,
            a.s_clear as f32,
        ),
        light: Vec4::new(
            if settings.shadows { 1.0 } else { 0.0 },
            1.0,
            0.45,
            // Dev viewer: a night floor keeps the relief readable.
            if settings.night_floor { 1.0 } else { 0.0 },
        ),
        snow: Vec4::new(
            cam.pos.y as f32,
            info.lapse_rate_c_per_m as f32,
            SNOW_PER_DEGREE,
            0.0,
        ),
        air: Vec4::new(
            d[0] as f32,
            d[1] as f32,
            d[2] as f32,
            p.visible_elevation as f32,
        ),
        // The air greys under the deck only with the thin layers (see `sky::update_sky`).
        haze: Vec4::new(sky.cloud as f32 * volumetric.layers(), end * 0.8, end, 0.0),
        clouds: Vec4::new(
            weather.drift[0] as f32,
            weather.drift[1] as f32,
            volumetric.layers(),
            volumetric.shadow_ring() as f32,
        ),
        rain: {
            let [r, mut top] = crate::precip::rain_gpu(&precip, &weather);
            top.y = precip.darken as f32;
            top.z = (precip.darken_full_mm_day / crate::weather::MAP_PRECIP_MM_DAY) as f32;
            [r, top]
        },
        sea,
        waves,
        shore: shore.gpu(&sea_cfg, sea_state, cam.pos.x, cam.pos.z, t_utc),
    };
    if let Some(mut b) = buffers.get_mut(&frame.0) {
        *b = ShaderBuffer::new(u.floats(), RenderAssetUsages::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nascio_core::consts::WORLD_SIZE_F64;
    use std::f64::consts::TAU;

    /// Radius of the sphere with the same circumference as the torus, m (≈ 15 915 m).
    const REAL_RADIUS_M: f64 = WORLD_SIZE_F64 / TAU;

    #[test]
    fn real_radius_matches_circumference() {
        assert!((REAL_RADIUS_M - 15_915.494).abs() < 1e-2);
    }

    #[test]
    fn range_is_tangent_to_parabola() {
        // From height h, the sea is seen up to √(2Rh), where the drop equals h.
        let (r, h) = (REAL_RADIUS_M, 100.0);
        let d = visible_range(r, h, 0.0);
        assert!((drop_at(r, d) - h).abs() < 1e-9);
        // Below the sea level, nothing extra is seen.
        assert_eq!(visible_range(r, -5.0, -10.0), 0.0);
    }

    #[test]
    fn chunk_margin_covers_minimum_radius() {
        let need = drop_at(
            RADIUS_MIN_M,
            f64::from(crate::fly::VIEW_MAX) + 32.0 * 2f64.sqrt() + 32.0,
        );
        assert!(f64::from(CHUNK_AABB_DROP) >= need);
    }

    #[test]
    fn levels_of_detail_start_at_the_larger_distance() {
        let (d, f) = (DEFAULT_LOD_DISTANCES_M, DEFAULT_LOD_VIEW_FRACTIONS);
        let at = |v: f32| lod_starts(d, f, v).map(f32::round);
        assert_eq!(at(1024.0), [341.0, 683.0]);
        assert_eq!(at(768.0), [256.0, 512.0]);
        // A short view never pulls them in: at 512 m no cells of 4 within the view.
        assert_eq!(at(512.0), [256.0, 512.0]);
        assert_eq!(lod_starts([0.0, 512.0], f, 1024.0)[0], 0.0);
        // Full resolution stops at 512 m whatever the view; cells of 4 still follow it.
        assert_eq!(at(2048.0), [512.0, 1365.0]);
        assert_eq!(at(4096.0), [512.0, 2731.0]);
        assert_eq!(lod_starts([1000.0, 600.0], [0.0; 2], 512.0), [512.0, 600.0]);
    }

    #[test]
    fn config_parses_and_flat_is_none() {
        let c = RenderConfig::from_toml("[render]\ncurvature_radius_m = 0.0\n").unwrap();
        assert_eq!(c.radius(), None);
        let c = RenderConfig::from_toml("").unwrap();
        assert_eq!(c.radius(), Some(DEFAULT_RADIUS_M));
    }

    /// `packed.wesl` reads the fields where `nascio_chunk::packed` writes them.
    #[test]
    fn shader_unpacks_the_mesher_layout() {
        use nascio_chunk::packed::{NO_LAYER, Vertex, encode};
        let base = Vertex {
            position: [0.0; 3],
            normal: 0,
            kind: 0,
            color: [0.0, 0.0, 0.0, 0.0],
            layer: 0,
        };
        let w0 = |v: Vertex| encode(&v)[0];
        // (field set to its lowest step, the word it gives, the shader's extraction).
        let fields = [
            (
                w0(Vertex {
                    position: [1.0, 0.0, 0.0],
                    ..base
                }),
                "w.x & 63u",
            ),
            (
                w0(Vertex {
                    position: [0.0, 0.0, 1.0],
                    ..base
                }),
                "(w.x >> 6u) & 63u",
            ),
            (
                w0(Vertex {
                    position: [0.0, 0.125, 0.0],
                    ..base
                }),
                "(w.x >> 12u) & 511u",
            ),
            (w0(Vertex { normal: 1, ..base }), "(w.x >> 21u) & 7u"),
            (w0(Vertex { kind: 1, ..base }), "(w.x >> 24u) & 3u"),
        ];
        let src = include_str!("packed.wesl");
        for (k, (word, extraction)) in fields.iter().enumerate() {
            let shift = [0, 6, 12, 21, 24][k];
            assert_eq!(*word, 1 << shift, "{extraction}");
            assert!(src.contains(extraction), "missing {extraction}");
        }
        // A colour of 2 needs the exponent 2 (2^(2/2)), at bit 26.
        let bright = encode(&Vertex {
            color: [2.0, 0.0, 0.0, 0.0],
            ..base
        });
        assert_eq!(bright[0] >> 26, 2);
        assert!(src.contains("exp2(f32((w.x >> 26u) & 15u) * 0.5)"));
        // Red in the low byte, alpha in the high one (`unpack4x8unorm`), layer in word 2.
        let c = encode(&Vertex {
            color: [1.0, 0.0, 0.0, 1.0],
            ..base
        });
        assert_eq!(c[1], 0xFF00_00FF);
        assert!(src.contains("unpack4x8unorm(w.y)"));
        assert_eq!(
            encode(&Vertex {
                layer: NO_LAYER,
                ..base
            })[2],
            0xFFFF
        );
        assert!(src.contains("let layer = w.z & 0xFFFFu;"));
        // The chunk offset of a merged mesh (`packed::merge`): dx, dy, dz in word 2.
        let mut m = nascio_chunk::packed::PackedMesh::default();
        m.vertices.push(encode(&base));
        m.indices = nascio_chunk::packed::MeshIndices::U32(vec![0, 0, 0]);
        let merged = nascio_chunk::packed::merge([([1, 1, 1], &m)]);
        assert_eq!(merged.vertices[0][2], 1 << 16 | 1 << 19 | 1 << 22);
        assert!(src.contains(
            "vec3<f32>(f32((w.z >> 16u) & 7u), f32((w.z >> 22u) & 1023u), f32((w.z >> 19u) & 7u))"
        ));
    }

    /// The material kinds of the shader are the mesher's (audit F4).
    #[test]
    fn shader_material_kinds_match_the_mesher() {
        use nascio_voxel::mesh::{
            MATERIAL_FOLIAGE, MATERIAL_FOLIAGE_CUT, MATERIAL_GROUND, MATERIAL_WATER,
        };
        let src = include_str!("curvature.wesl");
        for (name, v) in [
            ("GROUND", MATERIAL_GROUND),
            ("WATER", MATERIAL_WATER),
            ("FOLIAGE", MATERIAL_FOLIAGE),
            ("FOLIAGE_CUT", MATERIAL_FOLIAGE_CUT),
        ] {
            let line = format!("const MATERIAL_{name}: f32 = {v:.1};");
            assert!(src.contains(&line), "missing {line}");
        }
        // No alpha tag left.
        assert!(!src.contains("0.99"));
        // The foliage cutout and kind are the same in both passes.
        let prepass = include_str!("curvature_prepass.wesl");
        for s in [src, prepass] {
            let cutoff = format!("const FOLIAGE_CUTOFF: f32 = {FOLIAGE_CUTOFF:.1};");
            assert!(s.contains(&cutoff), "missing {cutoff}");
            let kind = format!("const MATERIAL_FOLIAGE_CUT: f32 = {MATERIAL_FOLIAGE_CUT:.1};");
            assert!(s.contains(&kind), "missing {kind}");
        }
    }
}
