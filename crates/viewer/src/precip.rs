//! Rain and snow (spec §4.7, rendering step b), visual only.
//!
//! - **Around the camera**: streaks of rain and flakes of snow in a box that follows the
//!   camera (`precip.wesl`). The particles sit on a lattice fixed in the world, which moves
//!   with their fall and the wind ([`PrecipState`]) and repeats every box: they do not swim
//!   when the camera moves, and leave the box on one side to come back on the other. Their
//!   number follows the precipitation at the camera, the snow share splits them; nothing is
//!   drawn under water or under a roof (a solid block above the camera). The rendering is
//!   local to each client (not deterministic); the weather is the model's.
//! - **Shorter view and darker light**: [`rain_gpu`] gives the shaders the rain's extinction
//!   at the camera and for the weather map (`clouds.wesl`, `rain_over`), and how much the
//!   light dims.
//! - **Wet ground**: the wet map of [`crate::weather::WeatherMap`], from [`WetParams`].

use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::camera::visibility::NoFrustumCulling;
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{Material, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;
use nascio_core::consts::WORLD_SIZE_F64;
use nascio_core::coords::BlockPos;
use serde::Deserialize;

use crate::fly::{FlyCam, FlyCamera, FlySettings};
use crate::weather::{WeatherMap, WetParams};

const SHADER: &str = "embedded://nascio_viewer/precip.wesl";
/// Exponent of the rain rate in its extinction (`RAIN_FOG_EXP` in `clouds.wesl`): σ grows as
/// R^0.63 (visibility in rain, after Atlas and the meteorological optical range).
pub const RAIN_FOG_EXP: f64 = 0.63;
/// The rain's haze is summed along a ray up to this horizontal distance, m (the last edge of
/// `rain_over` in `clouds.wesl`).
pub const RAIN_REACH_M: f64 = 21_000.0;
/// Time of the shaders' sway, wrapped every this many seconds (the sway frequencies are whole
/// multiples of its inverse: no jump).
pub const SWAY_LOOP_S: f64 = 1_000.0;

/// Settings of the precipitation (`[render.precipitation]` of `--render-config`).
#[derive(Resource, Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PrecipConfig {
    /// Half side of the box of particles around the camera, m (rounded so that its side
    /// divides the world).
    pub radius_m: f64,
    /// Height of the box, m (centred on the camera).
    pub height_m: f64,
    /// Particles in the box at most (all of them at [`Self::full_mm_day`]).
    pub max_particles: u32,
    /// Precipitation that shows every particle, mm/day; fewer below, as `(P / full)^0.6`.
    pub full_mm_day: f64,
    /// Fall speed of the drops and of the flakes, m/s.
    pub rain_speed_m_s: f64,
    pub snow_speed_m_s: f64,
    /// Flakes fall at most this far from the vertical, degrees: a strong wind carries them no
    /// faster sideways than `fall · tan(angle)` (author's choice: 60°).
    pub snow_max_angle_deg: f64,
    /// A drop is drawn as the streak it makes in this time, s.
    pub streak_s: f64,
    /// Width of a drop's streak and side of a flake, m (widened to a pixel far away, and made
    /// fainter as much).
    pub drop_width_m: f64,
    pub flake_size_m: f64,
    /// Opacity of a drop's streak and of a flake.
    pub rain_alpha: f64,
    pub snow_alpha: f64,
    /// Extinction of the air in rain of 1 mm/h, per km (σ = this · R^0.63): about 6 km of
    /// visibility in 1 mm/h, 1.5 km in 10 mm/h.
    pub fog_per_km: f64,
    /// Snow shortens the view this many times more than rain of the same rate.
    pub snow_fog_factor: f64,
    /// Rain falls below this height above sea level, m (the low layer of `clouds.wesl`); it thins
    /// out over the last 600 m.
    pub rain_top_m: f64,
    /// Light lost under heavy precipitation (sky light, cloud bases, the grey of the air).
    pub darken: f64,
    /// Precipitation of the full darkening, mm/day.
    pub darken_full_mm_day: f64,
    /// Wet ground: rain that wets it fully, mm/day (wetness `1 − exp(−P / this)`).
    pub wet_mm_day: f64,
    /// The ground dries with this time constant, game hours.
    pub dry_hours: f64,
    /// Rain is looked for this far back, game hours, at `wet_samples` instants.
    pub wet_window_hours: f64,
    pub wet_samples: u32,
    /// How dark a wet ground gets, 0 (off) to 1.
    pub wet_strength: f64,
    /// How much of the sky a soaked flat top mirrors at most, 0 (matt) to 1 (a mirror at
    /// grazing angles): wet soil is rough, only its film of water shines.
    pub wet_gloss: f64,
    /// The sea follows the weather's wind direction by steps of this, degrees (a change of
    /// direction redraws the waves: `sea.rs`).
    pub sea_wind_step_deg: f64,
    /// … and its speed by steps of this, m/s.
    pub sea_wind_speed_step_m_s: f64,
}

impl Default for PrecipConfig {
    fn default() -> Self {
        Self {
            radius_m: 25.0,
            height_m: 30.0,
            max_particles: 24_000,
            full_mm_day: 60.0,
            rain_speed_m_s: 8.0,
            snow_speed_m_s: 1.2,
            snow_max_angle_deg: 60.0,
            streak_s: 0.035,
            drop_width_m: 0.012,
            flake_size_m: 0.035,
            rain_alpha: 0.45,
            snow_alpha: 0.9,
            fog_per_km: 0.65,
            snow_fog_factor: 4.0,
            rain_top_m: 2_000.0,
            darken: 0.45,
            darken_full_mm_day: 30.0,
            wet_mm_day: 3.0,
            dry_hours: 3.0,
            wet_window_hours: 8.0,
            wet_samples: 4,
            wet_strength: 1.0,
            wet_gloss: 0.2,
            sea_wind_step_deg: 15.0,
            sea_wind_speed_step_m_s: 0.5,
        }
    }
}

impl PrecipConfig {
    /// Side of the box, m: twice the radius, rounded to divide the world (the lattice is
    /// continuous across the seam).
    pub fn side_m(&self) -> f64 {
        let n = (WORLD_SIZE_F64 / (2.0 * self.radius_m.max(1.0)))
            .round()
            .max(1.0);
        WORLD_SIZE_F64 / n
    }

    /// Velocity of the flakes in a wind `(u, v)` (m/s, towards +x and +z): carried by the wind,
    /// but never more than [`Self::snow_max_angle_deg`] from the vertical.
    pub fn snow_velocity(&self, wind: (f64, f64)) -> [f64; 3] {
        let fall = self.snow_speed_m_s;
        let max = fall * self.snow_max_angle_deg.clamp(0.0, 89.0).to_radians().tan();
        let speed = wind.0.hypot(wind.1);
        let k = if speed > max { max / speed } else { 1.0 };
        [wind.0 * k, -fall, wind.1 * k]
    }

    pub fn wet_params(&self) -> WetParams {
        WetParams {
            dry_days: self.dry_hours / 24.0,
            window_days: self.wet_window_hours / 24.0,
            samples: self.wet_samples.clamp(1, 16),
            wet_mm_day: self.wet_mm_day,
        }
    }

    /// Share of the particles shown for a precipitation of `p` mm/day.
    pub fn density(&self, p: f64) -> f64 {
        (p.max(0.0) / self.full_mm_day.max(1e-6)).min(1.0).powf(0.6)
    }

    /// Extinction coefficient of the precipitation, 1/m per (mm/h)^0.63, for a snow share.
    pub fn fog_coefficient(&self, snow_share: f64) -> f64 {
        self.fog_per_km / 1_000.0
            * (1.0 + (self.snow_fog_factor - 1.0) * snow_share.clamp(0.0, 1.0))
    }

    /// Extinction of the air at a precipitation of `p` mm/day, 1/m.
    pub fn fog_per_m(&self, p: f64, snow_share: f64) -> f64 {
        self.fog_coefficient(snow_share) * (p.max(0.0) / 24.0).powf(RAIN_FOG_EXP)
    }

    /// Light lost at a precipitation of `p` mm/day, 0 to `darken`.
    pub fn darkening(&self, p: f64) -> f64 {
        self.darken * nascio_core::math::smoothstep(0.0, self.darken_full_mm_day.max(1e-6), p)
    }
}

/// The rain for the shaders (`Air.rain`, `Curved.rain`, `Sky.rain`): x the extinction at the
/// camera (1/m), y the light lost, z the extinction coefficient for the weather map (1/m per
/// (mm/h)^0.63, with the camera's snow share), w the wet ground's strength; and the rain's
/// top height (m, [`WeatherMap::rain_top_m`]), in the next vector's x.
pub fn rain_gpu(cfg: &PrecipConfig, map: &WeatherMap) -> [Vec4; 2] {
    let (p, snow) = map.precip_here();
    // No rain within reach: z = 0 tells the shaders to skip it.
    let coefficient = if map.rain_near {
        cfg.fog_coefficient(snow)
    } else {
        0.0
    };
    [
        Vec4::new(
            cfg.fog_per_m(p, snow) as f32,
            cfg.darkening(p) as f32,
            coefficient as f32,
            cfg.wet_strength.clamp(0.0, 1.0) as f32,
        ),
        Vec4::new(
            map.rain_top_m(cfg.rain_top_m) as f32,
            0.0,
            0.0,
            cfg.wet_gloss.clamp(0.0, 1.0) as f32,
        ),
    ]
}

/// What moves the particles, integrated frame after frame (a change of wind never jumps).
#[derive(Resource, Default)]
pub struct PrecipState {
    /// Offset of the rain's and the snow's lattices, m (modulo the box).
    rain: [f64; 3],
    snow: [f64; 3],
    /// Sway time, s (modulo [`SWAY_LOOP_S`]).
    time: f64,
    /// 1 in the open, 0 under a roof (eased).
    open: f64,
    /// The camera block last looked at, and whether a roof was above it.
    roof: Option<(BlockPos, bool)>,
}

#[derive(ShaderType, Clone, Copy, Debug, Default, Reflect, PartialEq)]
pub struct PrecipUniform {
    /// xyz: shift of the rain's lattice (fraction of the box); w: sway time (s).
    pub rain_shift: Vec4,
    /// xyz: shift of the snow's lattice; w: snow share of the particles.
    pub snow_shift: Vec4,
    /// x: side of the box (m); y: its height (m); z: share of the particles shown; w: angular
    /// size of a pixel (rad).
    pub size: Vec4,
    /// xyz: velocity of the drops (m/s); w: streak time (s).
    pub rain_vel: Vec4,
    /// xyz: velocity of the flakes (m/s); w: size of a flake (m).
    pub snow_vel: Vec4,
    /// rgb: light on the particles (linear); w: width of a drop (m).
    pub light: Vec4,
    /// x: opacity of a drop; y: of a flake.
    pub alpha: Vec4,
}

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct PrecipMaterial {
    #[uniform(0)]
    pub u: PrecipUniform,
}

impl Material for PrecipMaterial {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }
}

#[derive(Component)]
pub struct PrecipField;

/// Hash of `i` to [0, 1) (the particles' seeds: fixed, the same every run).
fn seed(i: u32, salt: u32) -> f32 {
    let mut h = i.wrapping_mul(0x9e37_79b9) ^ salt.wrapping_mul(0x85eb_ca6b);
    h = (h ^ (h >> 16)).wrapping_mul(0x7feb_352d);
    h = (h ^ (h >> 15)).wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    (h >> 8) as f32 / 16_777_216.0
}

/// `n` quads, each with its seeds in the position (place in the box) and the colour (x: kind,
/// below the snow share a flake; y: shown below the density; z: sway phase), the corner in
/// the UV.
pub fn particle_mesh(n: u32) -> Mesh {
    let mut pos = Vec::with_capacity(4 * n as usize);
    let mut uv = Vec::with_capacity(4 * n as usize);
    let mut col = Vec::with_capacity(4 * n as usize);
    let mut idx = Vec::with_capacity(6 * n as usize);
    for i in 0..n {
        let p = [seed(i, 1), seed(i, 2), seed(i, 3)];
        let c = [seed(i, 4), seed(i, 5), seed(i, 6), 1.0];
        let base = 4 * i;
        for corner in [[-1.0, 0.0], [1.0, 0.0], [1.0, 1.0], [-1.0, 1.0]] {
            pos.push(p);
            uv.push(corner);
            col.push(c);
        }
        idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uv);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, col);
    mesh.insert_indices(Indices::U32(idx));
    mesh
}

pub fn setup_precip(
    mut commands: Commands,
    cfg: Res<PrecipConfig>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<PrecipMaterial>>,
) {
    commands.spawn((
        Mesh3d(meshes.add(particle_mesh(cfg.max_particles.clamp(1, 200_000)))),
        MeshMaterial3d(materials.add(PrecipMaterial::default())),
        Transform::default(),
        Visibility::Hidden,
        NoFrustumCulling,
        NotShadowCaster,
        NotShadowReceiver,
        PrecipField,
    ));
}

/// Height above the camera's block searched for a roof, blocks.
const ROOF_SEARCH: i32 = 64;

/// Whether a solid block stands above the camera's block (looked at again when the camera
/// changes block): `None` when the blocks are not known.
pub fn roof_above(cam: BlockPos, mut solid: impl FnMut(BlockPos) -> Option<bool>) -> Option<bool> {
    for dy in 1..=ROOF_SEARCH {
        match solid(BlockPos::new(cam.x, cam.y + dy, cam.z)) {
            Some(true) => return Some(true),
            Some(false) => {}
            None => return None,
        }
    }
    Some(false)
}

type CameraQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Transform, &'static Projection, &'static Camera),
    (With<FlyCamera>, Without<PrecipField>),
>;
type FieldQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        &'static mut Visibility,
        &'static MeshMaterial3d<PrecipMaterial>,
    ),
    With<PrecipField>,
>;

/// Moves the particles, follows the weather at the camera, the roofs and the water.
#[allow(clippy::too_many_arguments)]
pub fn update_precip(
    time: Res<Time>,
    cfg: Res<PrecipConfig>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    map: Res<WeatherMap>,
    sky: Res<crate::sky::SkyState>,
    sub: Res<crate::underwater::Submersion>,
    table: Option<Res<crate::god::BlockTable>>,
    remote: Option<Res<crate::remote::Remote>>,
    terrain: Option<Res<crate::fly::SharedTerrain>>,
    deltas: Option<Res<crate::fly::SharedDeltas>>,
    mut god: ResMut<crate::god::God>,
    mut state: ResMut<PrecipState>,
    camera: CameraQuery,
    mut field: FieldQuery,
    mut materials: ResMut<Assets<PrecipMaterial>>,
) {
    let Ok((cam_t, proj, camera)) = camera.single() else {
        return;
    };
    let Ok((mut t, mut vis, mat)) = field.single_mut() else {
        return;
    };
    let dt = time.delta_secs_f64().min(0.25);
    let (p, snow) = map.precip_here();
    let wind = map.here.as_ref().map_or((0.0, 0.0), |w| w.wind);

    // A roof above the camera: looked for when the camera changes block.
    let b = cam.pos.block();
    let here = BlockPos::new(
        nascio_core::torus::wrap(b.x),
        b.y,
        nascio_core::torus::wrap(b.z),
    );
    if state.roof.is_none_or(|(at, _)| at != here) {
        let air = table.as_ref().and_then(|t| t.0.id("air"));
        let water = table.as_ref().and_then(|t| t.0.id("water"));
        let solid = |id: u16| Some(id) != air && Some(id) != water;
        let roof = if let Some(r) = &remote {
            roof_above(here, |q| r.block(q).map(solid))
        } else if let (Some(tr), Some(d)) = (&terrain, &deltas) {
            roof_above(here, |q| Some(solid(god.block_at(&tr.0, &d.0, q))))
        } else {
            None
        };
        state.roof = Some((here, roof.unwrap_or(false)));
    }
    let open_target = if state.roof.is_some_and(|(_, r)| r) || sub.depth_m.is_some() {
        0.0
    } else {
        1.0
    };
    // Eased over about a third of a second (going in or out of a door).
    let k = 1.0 - (-dt / 0.3).exp();
    state.open += (open_target - state.open) * k;
    if sub.depth_m.is_some() {
        state.open = 0.0;
    }

    // No drops above the clouds' base: they fade out over the last 200 m under the rain's top.
    let top = map.rain_top_m(cfg.rain_top_m);
    let below = 1.0 - ((cam.pos.y - (top - 200.0)) / 200.0).clamp(0.0, 1.0);
    let density = cfg.density(p) * state.open * below;
    let show = settings.precipitation && density > 1e-3;
    let want = if show {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    if *vis != want {
        *vis = want;
    }
    if !show {
        return;
    }

    // The lattices move with the fall and the wind (the drops are carried by the wind).
    let side = cfg.side_m();
    let height = cfg.height_m.max(1.0);
    let size = [side, height, side];
    let rain_v = [wind.0, -cfg.rain_speed_m_s, wind.1];
    let snow_v = cfg.snow_velocity(wind);
    for i in 0..3 {
        state.rain[i] = (state.rain[i] + rain_v[i] * dt).rem_euclid(size[i]);
        state.snow[i] = (state.snow[i] + snow_v[i] * dt).rem_euclid(size[i]);
    }
    state.time = (state.time + dt).rem_euclid(SWAY_LOOP_S);
    let c = [
        nascio_core::torus::wrap_f64(cam.pos.x),
        cam.pos.y,
        nascio_core::torus::wrap_f64(cam.pos.z),
    ];
    let shift = |o: &[f64; 3]| {
        Vec3::from_array(std::array::from_fn(|i| {
            ((o[i] - c[i]) / size[i] + 0.5).rem_euclid(1.0) as f32
        }))
    };

    // The light on the particles: the sky's grey, dimmed by the rain, and a little sun.
    let e = sky.sun().visible_elevation;
    let sky_k = 0.012 + 0.988 * nascio_core::astro::sky_light(e);
    let sun_k = nascio_core::astro::light_intensity(e) * (1.0 - 0.8 * sky.cloud);
    let dim = 1.0 - cfg.darkening(p);
    let night = if settings.night_floor { 0.04 } else { 0.0 };
    let l = |g: f64, s: f64| ((g * sky_k + s * sun_k) * dim + night) as f32;
    let light = Vec3::new(l(0.5, 0.35), l(0.52, 0.34), l(0.56, 0.32));

    let pix = match proj {
        Projection::Perspective(pp) => {
            let h = camera.physical_viewport_size().map_or(1080, |s| s.y).max(1);
            2.0 * (0.5 * pp.fov).tan() / h as f32
        }
        _ => 0.001,
    };
    let u = PrecipUniform {
        rain_shift: shift(&state.rain).extend(state.time as f32),
        snow_shift: shift(&state.snow).extend(snow.clamp(0.0, 1.0) as f32),
        size: Vec4::new(side as f32, height as f32, density as f32, pix),
        rain_vel: Vec3::new(rain_v[0] as f32, rain_v[1] as f32, rain_v[2] as f32)
            .extend(cfg.streak_s as f32),
        snow_vel: Vec3::new(snow_v[0] as f32, snow_v[1] as f32, snow_v[2] as f32)
            .extend(cfg.flake_size_m as f32),
        light: light.extend(cfg.drop_width_m as f32),
        alpha: Vec4::new(cfg.rain_alpha as f32, cfg.snow_alpha as f32, 0.0, 0.0),
    };
    t.translation = cam_t.translation;
    if let Some(m) = materials.get(&mat.0)
        && m.u != u
        && let Some(mut m) = materials.get_mut(&mat.0)
    {
        m.u = u;
    }
}

pub struct PrecipPlugin;

impl Plugin for PrecipPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "precip.wesl");
        app.add_plugins(MaterialPlugin::<PrecipMaterial>::default())
            .init_resource::<PrecipState>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_divides_the_world() {
        for r in [10.0, 25.0, 33.3, 47.0] {
            let c = PrecipConfig {
                radius_m: r,
                ..Default::default()
            };
            let side = c.side_m();
            let n = WORLD_SIZE_F64 / side;
            assert!((n - n.round()).abs() < 1e-9, "{r}: {side}");
            assert!((side - 2.0 * r).abs() < 0.5, "{r}: {side}");
        }
    }

    #[test]
    fn visibility_shortens_with_the_rain() {
        let c = PrecipConfig::default();
        // Visibility 3.9 / σ: several km in light rain, under 2 km in a downpour.
        let vis = |p: f64, s: f64| 3.912 / c.fog_per_m(p, s);
        assert!(c.fog_per_m(0.0, 0.0) == 0.0);
        assert!(
            (4_000.0..10_000.0).contains(&vis(24.0, 0.0)),
            "{}",
            vis(24.0, 0.0)
        );
        assert!(vis(240.0, 0.0) < 2_000.0, "{}", vis(240.0, 0.0));
        // Snow shortens it more.
        assert!(vis(24.0, 1.0) < 0.3 * vis(24.0, 0.0));
        assert!(c.darkening(0.0) == 0.0 && (c.darkening(1e3) - c.darken).abs() < 1e-12);
        assert!(c.density(0.0) == 0.0 && c.density(1e3) == 1.0);
        assert!(c.density(5.0) > 5.0 / c.full_mm_day);
    }

    #[test]
    fn snow_falls_at_most_sixty_degrees_from_the_vertical() {
        let c = PrecipConfig::default();
        let angle = |v: [f64; 3]| v[0].hypot(v[2]).atan2(-v[1]).to_degrees();
        // A gale: capped at 60°, still blowing the wind's way.
        let v = c.snow_velocity((-12.0, 5.0));
        assert!((angle(v) - 60.0).abs() < 1e-9, "{}", angle(v));
        assert!(v[0] < 0.0 && v[2] > 0.0 && (v[0] / v[2] + 12.0 / 5.0).abs() < 1e-9);
        // A breeze is left as it is.
        let v = c.snow_velocity((0.5, 0.0));
        assert_eq!(v, [0.5, -c.snow_speed_m_s, 0.0]);
    }

    #[test]
    fn roofs() {
        let at = BlockPos::new(5, 10, 7);
        assert_eq!(roof_above(at, |_| Some(false)), Some(false));
        assert_eq!(roof_above(at, |q| Some(q.y == 30)), Some(true));
        assert_eq!(
            roof_above(at, |q| Some(q.y == 10 + ROOF_SEARCH + 1)),
            Some(false)
        );
        assert_eq!(roof_above(at, |_| None), None);
    }

    #[test]
    fn shader_matches() {
        let src = include_str!("clouds.wesl");
        assert!(src.contains(&format!("const RAIN_FOG_EXP: f32 = {RAIN_FOG_EXP};")));
        assert!(src.contains(&format!("{RAIN_REACH_M:.1});")));
        let p = include_str!("precip.wesl");
        assert!(p.contains(&format!("const SWAY_LOOP: f32 = {SWAY_LOOP_S:.1};")));
    }

    #[test]
    fn config_parses() {
        let c = crate::curvature::RenderConfig::from_toml(
            "[render.precipitation]\nradius_m = 30.0\ndry_hours = 5.0\n",
        )
        .unwrap();
        assert_eq!(c.precipitation.radius_m, 30.0);
        assert_eq!(c.precipitation.dry_hours, 5.0);
        assert_eq!(
            c.precipitation.full_mm_day,
            PrecipConfig::default().full_mm_day
        );
    }

    #[test]
    fn particle_mesh_has_quads() {
        let m = particle_mesh(10);
        assert_eq!(m.count_vertices(), 40);
        assert_eq!(m.indices().map(|i| i.len()), Some(60));
    }
}
