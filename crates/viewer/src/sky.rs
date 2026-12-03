//! Sky and lighting of the 3D mode (spec §2.5 – §2.8, M4).
//!
//! - [`SkyState`]: the instant (real time, or a fixed day and solar hour), the sun at the
//!   camera, the cloud cover at the camera, the Moon and the sidereal angle; computed once per
//!   frame and shared by every consumer.
//! - [`ClimateMaps`]: weather cloud cover, snow cover and temperature evaluated from the climate
//!   harmonics at the current date into a world-wide texture (red: clouds, green: snow, blue:
//!   temperature, alpha: mean height of the climate cell, for the snow line), sampled per pixel
//!   by the curved materials (`curvature.wesl`) and refreshed every few game hours.
//! - The sky dome (`sky.wesl`): the air seen from the camera (shared with the relief's haze,
//!   see [`AIR_H`]), the cloud layers of the weather (`clouds.wesl`, from
//!   [`crate::weather::WeatherMap`]), sun and Moon discs, aurorae.
//! - The stars (`stars.wesl`): one mesh of small quads in equatorial coordinates, rotated to
//!   the local sky every frame (§2.8), faded by daylight (thinned with height), hidden below
//!   the limb and behind the cloud layers.
//! - The directional light only casts shadows near the camera (the curved materials light
//!   every pixel with its own sun); the clear colour follows the sky at the camera. There is
//!   no distance fog: the curved materials add the haze of the same air as the dome.
//! - Climbing, the dome and the stars grow with the height so the relief stays inside them.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers};
use bevy::camera::{Hdr, RenderTarget};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::Material;
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, Extent3d, ShaderType, TextureDimension, TextureFormat,
};
use bevy::shader::ShaderRef;
use nascio_core::astro::{
    AstroConfig, SunPosition, aurora_night_factor, ecliptic_to_equatorial, equatorial_direction,
    light_intensity, moon_illumination, sidereal_angle, sky_light, sun_ecliptic_longitude,
};
use nascio_core::atmosphere::SurfaceClimate;
use nascio_core::climate::Harmonics;
use nascio_core::consts::WORLD_SIZE_F64;
use nascio_core::geo::latitude;
use nascio_worldgen::world_io::World;

use crate::fly::{FlyCam, FlyCamera, FlySettings, Sun, WorldInfo};

const SHADER: &str = "embedded://nascio_viewer/sky.wesl";
const STARS_SHADER: &str = "embedded://nascio_viewer/stars.wesl";
const AURORA_SHADER: &str = "embedded://nascio_viewer/aurora_pass.wesl";
/// The aurora image is this many times smaller than the screen on each axis.
const AURORA_DIVISOR: u32 = 4;
/// Render layer of the aurora pass: its camera and its dome only.
const AURORA_LAYER: usize = 1;
/// Radius of the sky dome near the ground, m (beyond the horizon); it grows with the height.
const DOME_RADIUS: f32 = 54_000.0;
/// Radius of the star sphere near the ground, m (inside the dome).
const STAR_RADIUS: f32 = 50_000.0;
/// The dome and the stars grow by this much per metre of camera height.
const DOME_GROWTH: f32 = 2.5;

/// Scale height of the air, m (as `AIR_H` in the shaders' shared `atmosphere` block).
pub const AIR_H: f64 = 8_000.0;
/// Optical depth of the vertical column of air at sea level (`AIR_TAU`).
pub const AIR_TAU: f64 = 0.3;
/// The camera leaves the low cloud layer between these heights, m (`AIR_CLOUD_LOW`, `_HIGH`).
pub const AIR_CLOUD_LOW: f64 = 2_000.0;
pub const AIR_CLOUD_HIGH: f64 = 2_600.0;

/// Relative density of the air at height `h`.
pub fn air_density(h: f64) -> f64 {
    (-h.max(0.0) / AIR_H).exp()
}

/// Brightness of the zenith sky at height `h` relative to sea level (as `atmosphere` in the
/// shaders, looking straight up), for a display radius with `k = 1 / (2 R)`.
pub fn zenith_glow(h: f64, k: f64) -> f64 {
    let m0 = if k > 0.0 {
        (PI / (4.0 * k * AIR_H)).sqrt().min(40.0)
    } else {
        40.0
    };
    let m = 1.0 / (1.0 + 1.0 / m0);
    (1.0 - (-AIR_TAU * air_density(h) * m).exp()) / (1.0 - (-AIR_TAU * m).exp())
}

/// Cloud cover seen from height `h`: none above the low cloud layer.
pub fn cloud_seen(cloud: f64, h: f64) -> f64 {
    cloud * (1.0 - nascio_core::math::smoothstep(AIR_CLOUD_LOW, AIR_CLOUD_HIGH, h))
}

/// Visibility of the stars: at night, or by day once the air above the camera is thin enough
/// (they fade in between about 10 and 30 km). The clouds hide them per pixel (`stars.wesl`).
pub fn star_visibility(night: f64, h: f64, k: f64) -> f64 {
    let space = 1.0 - nascio_core::math::smoothstep(0.02, 0.3, zenith_glow(h, k));
    night.max(space)
}
/// Climate texture refresh, game days.
const CLIMATE_REFRESH_DAYS: f64 = 0.05;
/// Altitude of the base of the aurora curtains, m.
const AURORA_ALTITUDE_M: f32 = 4_000.0;
/// Drift of the large aurora folds, noise cells (of 1 250 m) per game second; the fine
/// pattern drifts twice as fast the other way.
const AURORA_FOLD_RATE: f64 = 0.06;
/// Periods along x of the two aurora noises (`noise(…, 80.0)` and `noise(…, 500.0)` in
/// `sky.wesl`), cells.
const AURORA_PERIODS: [f64; 2] = [80.0, 500.0];

/// Phases of the two aurora patterns at game time `seconds`, reduced modulo their noise
/// periods in `f64`: the same on every client of a server, and precise in `f32` at any date.
pub fn aurora_phases(seconds: f64) -> [f32; 2] {
    let tt = seconds * AURORA_FOLD_RATE;
    [
        tt.rem_euclid(AURORA_PERIODS[0]) as f32,
        (2.0 * tt).rem_euclid(AURORA_PERIODS[1]) as f32,
    ]
}

/// The instant and the sky at the camera, once per frame.
#[derive(Resource, Clone, Debug, Default)]
pub struct SkyState {
    /// Sun hour angle at the camera, rad.
    pub hour_angle: f64,
    /// Declination δ(N), rad (before the seam weight).
    pub declination: f64,
    /// Sun at the camera.
    pub sun: Option<SunPosition>,
    /// Low cloud cover at the camera, `max(c_min(s), weather)` ([`crate::weather::WeatherMap`]).
    pub cloud: f64,
    /// Local sidereal angle at the camera, rad.
    pub sidereal: f64,
    /// Towards the Moon, world axes.
    pub moon_dir: [f64; 3],
    /// Illuminated fraction of the Moon.
    pub moon_lit: f64,
}

impl SkyState {
    pub fn sun(&self) -> SunPosition {
        self.sun.unwrap_or(SunPosition {
            elevation: -FRAC_PI_2,
            azimuth: 0.0,
            visible_elevation: -FRAC_PI_2,
        })
    }
}

/// Cloud and snow harmonics of the world, and the texture they are evaluated into.
#[derive(Resource)]
pub struct ClimateMaps {
    res: usize,
    cloud: Vec<Harmonics>,
    snow: Vec<Harmonics>,
    temperature: Vec<Harmonics>,
    /// Mixing ratio of the surface air, g/kg (HUD humidity).
    humidity: Vec<Harmonics>,
    /// Daily temperature range, °C.
    diurnal: Vec<f64>,
    /// Mean height of each climate cell (sea counted as 0 m, like the climate), m.
    height_m: Vec<f64>,
    /// The same, as a byte over [`CLIMATE_HEIGHT_M`] (texture alpha).
    height: Vec<u8>,
    pub texture: Handle<Image>,
    last_day: Option<f64>,
}

fn harmonics(world: &World, name: &str) -> Option<Vec<Harmonics>> {
    let get = |s: &str| world.layer(&format!("{name}_{s}"));
    let (x0, a1, p1, a2, p2) = (get("x0")?, get("a1")?, get("p1")?, get("a2")?, get("p2")?);
    Some(
        (0..x0.width * x0.height)
            .map(|k| Harmonics {
                x0: x0.data.get_f64(k),
                a1: a1.data.get_f64(k),
                p1: p1.data.get_f64(k),
                a2: a2.data.get_f64(k),
                p2: p2.data.get_f64(k),
            })
            .collect(),
    )
}

/// What [`ClimateMaps`] is built from: the local world's layers, or the server's reduced
/// climate.
pub struct ClimateParts {
    res: usize,
    cloud: Vec<Harmonics>,
    snow: Vec<Harmonics>,
    temperature: Vec<Harmonics>,
    humidity: Vec<Harmonics>,
    diurnal: Vec<f64>,
    height_m: Vec<f64>,
}

impl ClimateParts {
    /// The harmonics of a local world (a world without climate gets clear skies and no snow).
    pub fn from_world(world: &World) -> Self {
        let res = world.layer("cloud_cover_x0").map_or(1, |l| l.width);
        Self {
            res,
            cloud: harmonics(world, "cloud_cover").unwrap_or_else(|| vec![Harmonics::default()]),
            snow: harmonics(world, "snow_fraction").unwrap_or_else(|| vec![Harmonics::default()]),
            temperature: harmonics(world, "temperature").unwrap_or_default(),
            humidity: harmonics(world, "humidity").unwrap_or_default(),
            diurnal: world.layer("diurnal_range").map_or_else(Vec::new, |l| {
                (0..l.width * l.height).map(|k| l.data.get_f64(k)).collect()
            }),
            height_m: cell_heights(world, res),
        }
    }

    /// The reduced climate of the server's `WorldSky`.
    pub fn from_sky(c: nascio_protocol::sky::Climate) -> Self {
        let mut h = c.harmonics.into_iter();
        let mut next = || h.next().unwrap_or_default();
        Self {
            res: nascio_protocol::sky::CLIMATE_RES,
            cloud: next(),
            snow: next(),
            temperature: next(),
            humidity: next(),
            diurnal: c.diurnal_range,
            height_m: c.cell_height,
        }
    }

    /// Clear skies, no snow, no weather (network mode before the connection).
    pub fn clear() -> Self {
        Self {
            res: 1,
            cloud: vec![Harmonics::default()],
            snow: vec![Harmonics::default()],
            temperature: Vec::new(),
            humidity: Vec::new(),
            diurnal: Vec::new(),
            height_m: vec![0.0],
        }
    }
}

/// Empty climate texture of `res²` texels (filled by [`update_light_and_clear`]).
fn climate_image(res: usize) -> Image {
    let mut image = Image::new_fill(
        Extent3d {
            width: res as u32,
            height: res as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0, 0, 255],
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

impl ClimateMaps {
    pub fn new(parts: ClimateParts, images: &mut Assets<Image>) -> Self {
        let texture = images.add(climate_image(parts.res));
        let mut maps = Self {
            res: 1,
            cloud: Vec::new(),
            snow: Vec::new(),
            temperature: Vec::new(),
            humidity: Vec::new(),
            diurnal: Vec::new(),
            height_m: Vec::new(),
            height: Vec::new(),
            texture,
            last_day: None,
        };
        maps.replace(parts, images);
        maps
    }

    /// Takes another climate, keeping the texture handle (the materials hold it).
    pub fn replace(&mut self, parts: ClimateParts, images: &mut Assets<Image>) {
        self.height = parts
            .height_m
            .iter()
            .map(|h| ((h / CLIMATE_HEIGHT_M).clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect();
        self.res = parts.res;
        self.cloud = parts.cloud;
        self.snow = parts.snow;
        self.temperature = parts.temperature;
        self.humidity = parts.humidity;
        self.diurnal = parts.diurnal;
        self.height_m = parts.height_m;
        if let Some(mut image) = images.get_mut(&self.texture) {
            *image = climate_image(self.res);
        }
        self.last_day = None;
    }

    /// Side of the climate grid and its water cells (the sea counts as 0 m: cells at most
    /// 1 m high), for the fetch of the waves (`crate::fetch`).
    pub fn water_cells(&self) -> (usize, Vec<bool>) {
        (self.res, self.height_m.iter().map(|h| *h <= 1.0).collect())
    }

    /// Surface climate at a world position (bilinear between cell centres, periodic) on day
    /// `day`, brought from the cell's mean height to the ground height `ground` with the lapse
    /// rate. `None` for a world without temperature or humidity.
    pub fn surface_at(
        &self,
        x: f64,
        z: f64,
        day: f64,
        ground: f64,
        lapse: f64,
    ) -> Option<SurfaceClimate> {
        let n = self.res * self.res;
        if self.temperature.len() != n || self.humidity.len() != n {
            return None;
        }
        let cell = WORLD_SIZE_F64 / self.res as f64;
        let fx = nascio_core::torus::wrap_f64(x) / cell - 0.5;
        let fz = nascio_core::torus::wrap_f64(z) / cell - 0.5;
        let (i0, j0) = (fx.floor(), fz.floor());
        let (tx, tz) = (fx - i0, fz - j0);
        let r = self.res as i64;
        let mut acc = [0.0f64; 4];
        for (dj, wz) in [(0, 1.0 - tz), (1, tz)] {
            for (di, wx) in [(0, 1.0 - tx), (1, tx)] {
                let i = (i0 as i64 + di).rem_euclid(r) as usize;
                let j = (j0 as i64 + dj).rem_euclid(r) as usize;
                let k = j * self.res + i;
                let w = wx * wz;
                acc[0] += w * self.temperature[k].eval(day);
                acc[1] += w * self.humidity[k].eval(day).max(0.0);
                acc[2] += w * self.diurnal.get(k).copied().unwrap_or(0.0);
                acc[3] += w * self.height_m.get(k).copied().unwrap_or(0.0);
            }
        }
        Some(SurfaceClimate {
            temperature_c: acc[0] - lapse * (ground - acc[3]),
            mixing_ratio: acc[1],
            diurnal_range_c: acc[2],
            ground_m: ground,
        })
    }

    fn bytes(&self, day: f64) -> Vec<u8> {
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let mut out = Vec::with_capacity(self.res * self.res * 4);
        for k in 0..self.res * self.res {
            let c = self.cloud.get(k).map_or(0.0, |h| h.eval(day));
            let s = self.snow.get(k).map_or(0.0, |h| h.eval(day));
            // Without temperatures (older worlds), +50 °C: no snow added with height.
            let t = self.temperature.get(k).map_or(50.0, |h| h.eval(day));
            let a = self.height.get(k).copied().unwrap_or(0);
            out.extend_from_slice(&[byte(c), byte(s), byte((t + 50.0) / 100.0), a]);
        }
        out
    }
}

/// Height scale of the climate texture's alpha, m (matches `CLIMATE_HEIGHT` in the shader).
const CLIMATE_HEIGHT_M: f64 = 3_500.0;

/// Mean height (m) of each `res²` climate cell over the fine `elevation` layer, sea counted as
/// 0 m (the climate's own cell height).
fn cell_heights(world: &World, res: usize) -> Vec<f64> {
    let Some(e) = world.layer("elevation") else {
        return vec![0.0; res * res];
    };
    let ratio = (e.width / res).max(1);
    let norm = 1.0 / (ratio * ratio) as f64;
    (0..res * res)
        .map(|k| {
            let (i, j) = (k % res, k / res);
            let mut sum = 0.0;
            for fj in j * ratio..(j + 1) * ratio {
                for fi in i * ratio..(i + 1) * ratio {
                    sum += e
                        .data
                        .get_f64((fj % e.height) * e.width + fi % e.width)
                        .max(0.0);
                }
            }
            sum * norm
        })
        .collect()
}

/// Instant shown by the 3D mode: the server's game time when connected; on a local world,
/// real time or the fixed day of year and local solar hour of the command line. Returns
/// `(day of year, days since the epoch, hour angle at x)`.
pub fn instant(info: &WorldInfo, settings: &FlySettings, x: f64) -> (f64, f64, f64) {
    let now = info.now();
    let (fixed_hour, fixed_day) = match info.server_time {
        Some(_) => (None, None),
        None => (settings.fixed_hour, settings.fixed_day),
    };
    let lon_frac = nascio_core::torus::wrap_f64(x) / WORLD_SIZE_F64;
    // Day fraction at the reference longitude (λ = 0).
    let frac0 = match fixed_hour {
        Some(h) => (h / 24.0 - lon_frac).rem_euclid(1.0),
        None => now.day_frac(),
    };
    let day = fixed_day.unwrap_or_else(|| now.day_of_year()).floor() + frac0;
    let t_days = now.year() as f64 * 365.0 + day;
    let local = (frac0 + lon_frac).rem_euclid(1.0);
    (day, t_days, TAU * local - PI)
}

/// Computes [`SkyState`] and refreshes the climate texture.
pub fn update_sky_state(
    info: Res<WorldInfo>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    mut sky: ResMut<SkyState>,
    mut maps: ResMut<ClimateMaps>,
    weather: Res<crate::weather::WeatherMap>,
    mut images: ResMut<Assets<Image>>,
) {
    let astro: AstroConfig = info.astro;
    let (day, t_days, h) = instant(&info, &settings, cam.pos.x);
    let z = cam.pos.z;
    let sun = astro.sun_at(day, h, z);
    let (ra, dec) = astro.moon_equatorial(t_days, day);
    let sidereal = sidereal_angle(h, day);
    let phi = latitude(z);
    let moon_dir = equatorial_direction(phi, sidereal, ra, dec);
    let (rs, ds) = ecliptic_to_equatorial(sun_ecliptic_longitude(day), 0.0);
    let a = [dec.cos() * ra.cos(), dec.cos() * ra.sin(), dec.sin()];
    let b = [ds.cos() * rs.cos(), ds.cos() * rs.sin(), ds.sin()];
    let elongation = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2])
        .clamp(-1.0, 1.0)
        .acos();
    *sky = SkyState {
        hour_angle: h,
        declination: nascio_core::astro::declination(day),
        sun: Some(sun),
        cloud: weather.cover_here(&astro, z, settings.fixed_clouds),
        sidereal,
        moon_dir,
        moon_lit: moon_illumination(elongation),
    };
    let stale = maps.last_day.is_none_or(|d| {
        let dd = (day - d).abs();
        dd.min(365.0 - dd) > CLIMATE_REFRESH_DAYS
    });
    if stale {
        let bytes = maps.bytes(day);
        if let Some(mut img) = images.get_mut(&maps.texture) {
            img.data = Some(bytes);
        }
        maps.last_day = Some(day);
    }
}

/// Colour of the sky near the horizon at the camera (fog and clear colour), linear RGB.
pub fn horizon_color(e_vis: f64, cloud: f64) -> [f32; 3] {
    let s =
        |a: f64, b: f64, x: f64| nascio_core::math::smoothstep(a.to_radians(), b.to_radians(), x);
    let night_k = s(-18.0, -4.0, e_vis);
    let day_k = s(-2.0, 15.0, e_vis);
    let mix = |a: [f64; 3], b: [f64; 3], t: f64| {
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ]
    };
    let hor = mix(
        mix([0.006, 0.008, 0.018], [0.3, 0.25, 0.3], night_k),
        [0.62, 0.74, 0.9],
        day_k,
    );
    let grey_k = 0.012 + 0.988 * sky_light(e_vis);
    let grey = [0.5 * grey_k, 0.52 * grey_k, 0.56 * grey_k];
    let c = mix(hor, grey, cloud.clamp(0.0, 1.0));
    [c[0] as f32, c[1] as f32, c[2] as f32]
}

/// Sun light (shadows only) and clear colour.
pub fn update_light_and_clear(
    sky: Res<SkyState>,
    settings: Res<FlySettings>,
    mut sun: Query<
        (
            &mut Transform,
            &mut DirectionalLight,
            &mut bevy::light::CascadeShadowConfig,
        ),
        With<Sun>,
    >,
    mut clear: ResMut<ClearColor>,
    cam: Res<FlyCam>,
    mut shadow_distance: Local<f32>,
) {
    let p = sky.sun();
    // Above the low layer, the camera is in the sun.
    let cloud = cloud_seen(sky.cloud, cam.pos.y);
    let d = p.direction();
    let dir = Vec3::new(d[0] as f32, d[1] as f32, d[2] as f32);
    if let Ok((mut t, mut light, mut cascades)) = sun.single_mut() {
        if light.shadow_maps_enabled != settings.shadows {
            light.shadow_maps_enabled = settings.shadows;
        }
        if *shadow_distance != settings.shadow_distance_m {
            *shadow_distance = settings.shadow_distance_m;
            *cascades = crate::fly::shadow_cascades(settings.shadow_distance_m);
        }
        // Never exactly vertical (looking_to needs a non-parallel up).
        *t = Transform::default().looking_to(-dir, Vec3::new(0.0, 1.0, 1e-3).normalize());
        light.illuminance =
            (12_000.0 * light_intensity(p.visible_elevation) * (1.0 - 0.8 * cloud)) as f32;
    }
    let c = horizon_color(p.visible_elevation, cloud);
    clear.0 = Color::linear_rgb(c[0], c[1], c[2]);
}

// ---------------------------------------------------------------------------------------------
// Dome

#[derive(ShaderType, Clone, Copy, Debug, Default, Reflect)]
pub struct SkyUniform {
    pub sun: Vec4,
    pub moon: Vec4,
    pub sun_geo: Vec4,
    pub cam: Vec4,
    /// x: hour angle, y: solar declination, z: phase of the large aurora folds, w: aurora
    /// strength.
    pub time: Vec4,
    pub seam: Vec4,
    /// x, y: aurora ring bounds, z: curtain base altitude, w: phase of the fine pattern.
    pub aurora: Vec4,
    /// xyz: towards the north celestial pole.
    pub pole: Vec4,
    /// xy: drift of the clouds' detail, m; z: 1 when the thin cloud layers are drawn (not the
    /// volumetric clouds, `volumetric.rs`).
    pub clouds: Vec4,
    /// The rain, as `Air.rain` in the shaders ([`crate::precip::rain_gpu`]).
    pub rain: Vec4,
}

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct SkyMaterial {
    #[uniform(0)]
    pub u: SkyUniform,
    /// Moon albedo map (NASA SVS CGI Moon Kit, see `ASSETS.md`).
    #[texture(1)]
    #[sampler(2)]
    pub moon_map: Option<Handle<Image>>,
    /// Colour of the world's surface ([`GroundAlbedo`]).
    #[texture(3)]
    #[sampler(4)]
    pub ground: Option<Handle<Image>>,
    /// Aurora light drawn by the aurora camera ([`AuroraTarget`]).
    #[texture(5)]
    #[sampler(6)]
    pub aurora: Option<Handle<Image>>,
    /// The weather over the world ([`crate::weather::WeatherMap`]): the cloud layers.
    #[texture(7)]
    #[sampler(8)]
    pub weather: Option<Handle<Image>>,
}

/// Material of the aurora dome (`aurora_pass.wesl`): the sky uniforms only.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct AuroraMaterial {
    #[uniform(0)]
    pub u: SkyUniform,
}

impl Material for AuroraMaterial {
    fn fragment_shader() -> ShaderRef {
        AURORA_SHADER.into()
    }
}

/// Copy of the sky dome seen only by the aurora camera.
#[derive(Component)]
pub struct AuroraDome;

/// Camera of the aurorae: same place and projection as the main camera, a quarter of its
/// resolution, rendered first into [`AuroraTarget`].
#[derive(Component)]
pub struct AuroraCamera;

/// The aurora image (linear `Rgba16Float`), read by the sky dome.
#[derive(Resource, Clone)]
pub struct AuroraTarget(pub Handle<Image>);

/// Size of the aurora image for a screen of `w × h` pixels.
fn aurora_size(w: u32, h: u32) -> UVec2 {
    UVec2::new(w.div_ceil(AURORA_DIVISOR), h.div_ceil(AURORA_DIVISOR)).max(UVec2::ONE)
}

fn aurora_image(size: UVec2) -> Image {
    let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba16Float, None);
    image.sampler = ImageSampler::linear();
    image
}

/// Colour of the world's surface seen from far (the horizon's colours on a periodic
/// texture), for the ground beyond the relief meshes in the shared `atmosphere` block.
#[derive(Resource, Clone)]
pub struct GroundAlbedo(pub Handle<Image>);

/// Side of the [`GroundAlbedo`] texture, texels (195 m each).
const GROUND_RES: usize = 512;

/// The far ground texture from `res²` sRGB triplets.
fn ground_image(res: usize, rgb: &[u8]) -> Image {
    let bytes: Vec<u8> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|c| [c[0], c[1], c[2], 255])
        .collect();
    let mut image = Image::new(
        Extent3d {
            width: res as u32,
            height: res as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        bytes,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

impl GroundAlbedo {
    /// Builds the texture from the local terrain (sRGB, repeat sampler).
    pub fn from_terrain(terrain: &nascio_voxel::Terrain, images: &mut Assets<Image>) -> Self {
        let rgb = nascio_voxel::horizon::ground_colors(terrain, GROUND_RES);
        Self(images.add(ground_image(GROUND_RES, &rgb)))
    }

    /// A neutral grey-green ground (network mode before the connection).
    pub fn neutral(images: &mut Assets<Image>) -> Self {
        Self(images.add(ground_image(1, &[90, 100, 80])))
    }

    /// Takes the server's far ground, keeping the handle (the materials hold it).
    pub fn replace(&self, ground: &nascio_protocol::sky::GroundColors, images: &mut Assets<Image>) {
        let res = nascio_protocol::sky::GROUND_RES;
        if ground.rgb.len() == res * res * 3
            && let Some(mut image) = images.get_mut(&self.0)
        {
            *image = ground_image(res, &ground.rgb);
        }
    }
}

/// Moon map shipped with the viewer.
const MOON_MAP: &str = "assets/moon/lroc_color_512.png";

/// Loads the Moon map (next to the working directory, the executable or the crate sources);
/// `None` (a plain disc) if it cannot be read.
fn load_moon_map(images: &mut Assets<Image>) -> Option<Handle<Image>> {
    let candidates = [
        std::path::PathBuf::from(MOON_MAP),
        std::path::Path::new("crates/viewer").join(MOON_MAP),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(MOON_MAP),
    ];
    let bytes = candidates.iter().find_map(|p| std::fs::read(p).ok());
    let Some(bytes) = bytes else {
        warn!("moon map {MOON_MAP} not found: plain Moon");
        return None;
    };
    match Image::from_buffer(
        &bytes,
        bevy::image::ImageType::Extension("png"),
        bevy::image::CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        RenderAssetUsages::default(),
    ) {
        Ok(image) => Some(images.add(image)),
        Err(e) => {
            warn!("moon map {MOON_MAP}: {e}");
            None
        }
    }
}

impl Material for SkyMaterial {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
}

#[derive(Component)]
pub struct SkyDome;

#[derive(Component)]
pub struct StarField;

#[derive(ShaderType, Clone, Copy, Debug, Default, Reflect, PartialEq)]
pub struct StarUniform {
    /// x: visibility; y: camera height (m); z: `k = 1 / (2 R_vis)`; w: 1 when the thin cloud
    /// layers hide the stars (not the volumetric clouds).
    pub u: Vec4,
    /// xy: camera world x and z (m, wrapped); zw: drift of the clouds' detail (m).
    pub cam: Vec4,
}

/// Material of the stars (`stars.wesl`): vertex colours added to the sky, hidden below the
/// limb and behind the clouds.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct StarMaterial {
    #[uniform(0)]
    pub u: StarUniform,
    /// The weather over the world ([`crate::weather::WeatherMap`]).
    #[texture(1)]
    #[sampler(2)]
    pub weather: Option<Handle<Image>>,
}

impl Material for StarMaterial {
    fn fragment_shader() -> ShaderRef {
        STARS_SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Add
    }
}

#[derive(Resource)]
pub struct StarHandle(pub Handle<StarMaterial>);

/// A sphere seen from inside (triangles wound inwards).
fn dome_mesh(radius: f32) -> Mesh {
    let (rings, segments) = (32u32, 64u32);
    let mut pos = Vec::new();
    let mut normals = Vec::new();
    for r in 0..=rings {
        let theta = PI as f32 * r as f32 / rings as f32;
        for s in 0..=segments {
            let p = TAU as f32 * s as f32 / segments as f32;
            let v = Vec3::new(theta.sin() * p.cos(), theta.cos(), theta.sin() * p.sin());
            pos.push((v * radius).to_array());
            normals.push((-v).to_array());
        }
    }
    let mut idx = Vec::new();
    let w = segments + 1;
    for r in 0..rings {
        for s in 0..segments {
            let (a, b, c, d) = (
                r * w + s,
                r * w + s + 1,
                (r + 1) * w + s,
                (r + 1) * w + s + 1,
            );
            // Both windings: seen from inside whatever the culling convention.
            idx.extend_from_slice(&[a, b, c, b, d, c, a, c, b, b, c, d]);
        }
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_indices(Indices::U32(idx))
}

/// The stars of `catalogue` down to magnitude `limit` as small quads facing the centre, in
/// equatorial axes (x: α = 0, y: α = 6 h, z: north celestial pole); brightness from the
/// magnitude and tint from the B−V index in the vertex colour.
fn star_mesh(catalogue: &[crate::stars::Star], limit: f64) -> Mesh {
    let mut pos = Vec::new();
    let mut colors = Vec::new();
    let mut uvs = Vec::new();
    let mut idx = Vec::new();
    for s in catalogue.iter().filter(|s| s.vmag <= limit) {
        let n = Vec3::new(
            (s.dec.cos() * s.ra.cos()) as f32,
            (s.dec.cos() * s.ra.sin()) as f32,
            s.dec.sin() as f32,
        );
        let t = if n.z.abs() < 0.99 { Vec3::Z } else { Vec3::X };
        let u = n.cross(t).normalize();
        let v = n.cross(u);
        let mag = s.vmag as f32;
        let size = (55.0 + 45.0 * (2.5 - mag).max(0.0)) * 0.5;
        // Perceived brightness: flux relative to a first-magnitude star, softened.
        let b = 10f32.powf(-0.4 * (mag - 1.0)).powf(0.6).clamp(0.015, 1.8);
        let tint = crate::stars::color(s.bv);
        let base = pos.len() as u32;
        for (du, dv) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            pos.push((n * STAR_RADIUS + (u * du + v * dv) * size).to_array());
            colors.push([b * tint[0], b * tint[1], b * tint[2], 1.0]);
            // Corner in the quad: the shader draws a round point.
            uvs.push([du, dv]);
        }
        // Both windings: seen from inside whatever the culling convention (as the dome).
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        idx.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_indices(Indices::U32(idx))
}

/// The star catalogue and the mesh built for the current magnitude limit.
#[derive(Resource)]
pub struct StarCatalogue {
    stars: Vec<crate::stars::Star>,
    mesh: Handle<Mesh>,
    limit: f64,
}

/// Rebuilds the star mesh when the magnitude limit slider moves.
pub fn update_star_limit(
    settings: Res<FlySettings>,
    mut catalogue: ResMut<StarCatalogue>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let limit = settings.star_mag_limit;
    if (catalogue.limit - limit).abs() < 1e-6 {
        return;
    }
    catalogue.limit = limit;
    if let Some(mut m) = meshes.get_mut(&catalogue.mesh) {
        *m = star_mesh(&catalogue.stars, limit);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn setup_sky(
    mut commands: Commands,
    settings: Res<FlySettings>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut sky_materials: ResMut<Assets<SkyMaterial>>,
    mut aurora_materials: ResMut<Assets<AuroraMaterial>>,
    mut star_materials: ResMut<Assets<StarMaterial>>,
    mut images: ResMut<Assets<Image>>,
    ground: Res<GroundAlbedo>,
    weather: Res<crate::weather::WeatherMap>,
) {
    let moon_map = load_moon_map(&mut images);
    let dome = meshes.add(dome_mesh(DOME_RADIUS));
    // Sized to the window by `update_aurora_camera`.
    let aurora = images.add(aurora_image(UVec2::ONE));
    commands.insert_resource(AuroraTarget(aurora.clone()));
    commands.spawn((
        Camera3d::default(),
        Camera {
            order: -1,
            clear_color: ClearColorConfig::Custom(Color::NONE),
            ..default()
        },
        RenderTarget::Image(aurora.clone().into()),
        Hdr,
        Tonemapping::None,
        DebandDither::Disabled,
        Msaa::Off,
        RenderLayers::layer(AURORA_LAYER),
        Projection::from(PerspectiveProjection::default()),
        AuroraCamera,
    ));
    commands.spawn((
        Mesh3d(dome.clone()),
        MeshMaterial3d(aurora_materials.add(AuroraMaterial::default())),
        Transform::default(),
        NoFrustumCulling,
        NotShadowCaster,
        NotShadowReceiver,
        RenderLayers::layer(AURORA_LAYER),
        AuroraDome,
    ));
    commands.spawn((
        Mesh3d(dome),
        MeshMaterial3d(sky_materials.add(SkyMaterial {
            moon_map,
            ground: Some(ground.0.clone()),
            aurora: Some(aurora),
            weather: Some(weather.texture.clone()),
            ..default()
        })),
        Transform::default(),
        NoFrustumCulling,
        NotShadowCaster,
        NotShadowReceiver,
        SkyDome,
    ));
    let stars = star_materials.add(StarMaterial {
        weather: Some(weather.texture.clone()),
        ..default()
    });
    commands.insert_resource(StarHandle(stars.clone()));
    let catalogue = crate::stars::load();
    let limit = settings.star_mag_limit;
    let mesh = meshes.add(star_mesh(&catalogue, limit));
    commands.insert_resource(StarCatalogue {
        stars: catalogue,
        mesh: mesh.clone(),
        limit,
    });
    commands.spawn((
        Mesh3d(mesh),
        MeshMaterial3d(stars),
        Transform::default(),
        NoFrustumCulling,
        NotShadowCaster,
        NotShadowReceiver,
        StarField,
    ));
}

type CameraQuery<'w, 's> =
    Query<'w, 's, &'static Transform, (With<FlyCamera>, Without<SkyDome>, Without<StarField>)>;
type DomeQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut Transform, &'static MeshMaterial3d<SkyMaterial>),
    (With<SkyDome>, Without<StarField>),
>;
type StarQuery<'w, 's> = Query<'w, 's, &'static mut Transform, (With<StarField>, Without<SkyDome>)>;
type AuroraDomeQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        &'static MeshMaterial3d<AuroraMaterial>,
    ),
    (
        With<AuroraDome>,
        Without<SkyDome>,
        Without<StarField>,
        Without<FlyCamera>,
    ),
>;

/// Places the dome and the stars on the camera and pushes the sky uniforms.
#[allow(clippy::too_many_arguments)]
pub fn update_sky(
    sky: Res<SkyState>,
    info: Res<WorldInfo>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    weather: Res<crate::weather::WeatherMap>,
    precip: Res<crate::precip::PrecipConfig>,
    volumetric: Res<crate::volumetric::CloudsConfig>,
    camera: CameraQuery,
    mut dome: DomeQuery,
    mut aurora_dome: AuroraDomeQuery,
    mut stars: StarQuery,
    star_mat: Option<Res<StarHandle>>,
    mut sky_materials: ResMut<Assets<SkyMaterial>>,
    mut aurora_materials: ResMut<Assets<AuroraMaterial>>,
    mut star_materials: ResMut<Assets<StarMaterial>>,
) {
    let Ok(cam_t) = camera.single() else {
        return;
    };
    let astro = info.astro;
    let phases = aurora_phases(info.now().seconds());
    let p = sky.sun();
    let v = |d: [f64; 3]| Vec3::new(d[0] as f32, d[1] as f32, d[2] as f32);
    let sun_geo = nascio_core::astro::direction(p.elevation, p.azimuth);
    let k = settings.curvature_radius_m.map_or(0.0, |r| 0.5 / r) as f32;
    // High up, the relief is far below: the dome and the stars grow to stay beyond it.
    let grow = 1.0 + DOME_GROWTH * (cam.pos.y.max(0.0) as f32) / DOME_RADIUS;
    let u = SkyUniform {
        sun: v(p.direction()).extend(p.visible_elevation as f32),
        moon: v(sky.moon_dir).extend(sky.moon_lit as f32),
        // The air greys under the deck only with the thin layers, which have no volume to
        // show it (author's decision: with the volumetric clouds the sky stays blue).
        sun_geo: v(sun_geo).extend(sky.cloud as f32 * volumetric.layers()),
        cam: Vec4::new(
            nascio_core::torus::wrap_f64(cam.pos.x) as f32,
            nascio_core::torus::wrap_f64(cam.pos.z) as f32,
            cam.pos.y as f32,
            k,
        ),
        time: Vec4::new(
            sky.hour_angle as f32,
            sky.declination as f32,
            phases[0],
            1.0,
        ),
        seam: Vec4::new(
            astro.s_fade as f32,
            astro.s_dark as f32,
            astro.s_light as f32,
            astro.s_clear as f32,
        ),
        aurora: Vec4::new(
            astro.s_aurora as f32,
            astro.s_aurora_out as f32,
            AURORA_ALTITUDE_M,
            phases[1],
        ),
        pole: v(equatorial_direction(
            latitude(cam.pos.z),
            sky.sidereal,
            0.0,
            FRAC_PI_2,
        ))
        .extend(0.0),
        clouds: Vec4::new(
            weather.drift[0] as f32,
            weather.drift[1] as f32,
            volumetric.layers(),
            0.0,
        ),
        rain: {
            let [r, top] = crate::precip::rain_gpu(&precip, &weather);
            r.truncate().extend(top.x)
        },
    };
    if let Ok((mut t, m)) = dome.single_mut() {
        t.translation = cam_t.translation;
        t.scale = Vec3::splat(grow);
        if let Some(mut mat) = sky_materials.get_mut(&m.0) {
            mat.u = u;
        }
    }
    if let Ok((mut t, m)) = aurora_dome.single_mut() {
        t.translation = cam_t.translation;
        t.scale = Vec3::splat(grow);
        if let Some(mut mat) = aurora_materials.get_mut(&m.0) {
            mat.u = u;
        }
    }
    // Stars: equatorial axes → local sky (columns are the images of the equatorial basis).
    let phi = latitude(cam.pos.z);
    let col = |ra: f64, dec: f64| v(equatorial_direction(phi, sky.sidereal, ra, dec));
    let rot = Mat3::from_cols(col(0.0, 0.0), col(FRAC_PI_2, 0.0), col(0.0, FRAC_PI_2));
    if let Ok(mut t) = stars.single_mut() {
        t.translation = cam_t.translation;
        t.rotation = Quat::from_mat3(&rot);
        t.scale = Vec3::splat(grow);
    }
    if let Some(sm) = star_mat
        && let Some(mut m) = star_materials.get_mut(&sm.0)
    {
        // Visible at night (§2.8) or above most of the air; the clouds hide them per pixel.
        let night = aurora_night_factor(p.visible_elevation);
        let vis = star_visibility(night, cam.pos.y, f64::from(k)) as f32;
        let u = StarUniform {
            u: Vec4::new(vis, cam.pos.y as f32, k, volumetric.layers()),
            cam: Vec4::new(
                nascio_core::torus::wrap_f64(cam.pos.x) as f32,
                nascio_core::torus::wrap_f64(cam.pos.z) as f32,
                weather.drift[0] as f32,
                weather.drift[1] as f32,
            ),
        };
        if m.u != u {
            m.u = u;
        }
    }
}

type MainCameraQuery<'w, 's> = Query<
    'w,
    's,
    (&'static Transform, &'static Projection, &'static Camera),
    (With<FlyCamera>, Without<AuroraCamera>),
>;
type AuroraCameraQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut Transform, &'static mut Projection),
    (With<AuroraCamera>, Without<FlyCamera>),
>;

/// Keeps the aurora camera on the main camera (place, field of view) and its image at a
/// quarter of the screen size.
pub fn update_aurora_camera(
    main: MainCameraQuery,
    mut aurora: AuroraCameraQuery,
    target: Res<AuroraTarget>,
    mut images: ResMut<Assets<Image>>,
) {
    let (Ok((t, p, cam)), Ok((mut at, mut ap))) = (main.single(), aurora.single_mut()) else {
        return;
    };
    if *at != *t {
        *at = *t;
    }
    if let (Projection::Perspective(m), Projection::Perspective(a)) = (p, ap.as_ref())
        && (m.fov != a.fov || m.near != a.near || m.far != a.far)
        && let Projection::Perspective(a) = ap.as_mut()
    {
        a.fov = m.fov;
        a.near = m.near;
        a.far = m.far;
    }
    let Some(screen) = cam.physical_viewport_size() else {
        return;
    };
    let want = aurora_size(screen.x, screen.y);
    let have = images.get(&target.0).map(|i| i.size());
    if have.is_some_and(|s| s != want)
        && let Some(mut image) = images.get_mut(&target.0)
    {
        image.resize(Extent3d {
            width: want.x,
            height: want.y,
            depth_or_array_layers: 1,
        });
    }
}

pub struct SkyPlugin;

impl Plugin for SkyPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "sky.wesl");
        bevy::asset::embedded_asset!(app, "stars.wesl");
        bevy::asset::embedded_asset!(app, "aurora_pass.wesl");
        bevy::shader::load_shader_library!(app, "aurora.wesl");
        bevy::shader::load_shader_library!(app, "clouds.wesl");
        app.add_plugins((
            MaterialPlugin::<SkyMaterial>::default(),
            MaterialPlugin::<AuroraMaterial>::default(),
            MaterialPlugin::<StarMaterial>::default(),
        ))
        .init_resource::<SkyState>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aurora_phases_are_reduced_and_continuous() {
        // Small times: the plain product, the fine pattern twice as fast.
        let [a, b] = aurora_phases(10.0);
        assert!((a - 0.6).abs() < 1e-6 && (b - 1.2).abs() < 1e-6);
        // Far in the future (about 30 years): still in range, and a 1/60 s step moves the
        // folds by the expected amount (no loss of f32 precision).
        let t = 1.0e9 + 0.25;
        let [a0, b0] = aurora_phases(t);
        let [a1, b1] = aurora_phases(t + 1.0 / 60.0);
        assert!((0.0..80.0).contains(&a0) && (0.0..500.0).contains(&b0));
        assert!(((a1 - a0) - 0.001).abs() < 1e-5, "{a0} {a1}");
        assert!(((b1 - b0) - 0.002).abs() < 1e-5, "{b0} {b1}");
        // 100 000 / 3 s is a common period of both patterns.
        let [c, d] = aurora_phases(t + 100_000.0 / 3.0);
        let close = |x: f32, y: f32, p: f32| {
            let e = (x - y).abs();
            e.min(p - e) < 1e-3
        };
        assert!(close(a0, c, 80.0) && close(b0, d, 500.0));
    }

    #[test]
    fn horizon_colour_is_continuous_and_dark_at_night() {
        let n = horizon_color((-30f64).to_radians(), 0.0);
        let d = horizon_color(30f64.to_radians(), 0.0);
        assert!(n.iter().all(|&c| c < 0.05) && d[2] > 0.8);
        // Overcast night stays dark (§2.7: black night under the deck).
        assert!(
            horizon_color((-30f64).to_radians(), 1.0)
                .iter()
                .all(|&c| c < 0.01)
        );
        let mut prev = horizon_color((-30f64).to_radians(), 0.5);
        for k in 1..=600 {
            let c = horizon_color((-30.0 + 0.1 * f64::from(k)).to_radians(), 0.5);
            for i in 0..3 {
                assert!((c[i] - prev[i]).abs() < 0.02);
            }
            prev = c;
        }
    }

    #[test]
    fn rust_constants_match_the_shared_atmosphere() {
        let air = include_str!("atmosphere.wesl");
        for line in [
            format!("const AIR_H: f32 = {AIR_H:.1};"),
            format!("const AIR_TAU: f32 = {AIR_TAU:.1};"),
            format!("const AIR_CLOUD_LOW: f32 = {AIR_CLOUD_LOW:.1};"),
            format!("const AIR_CLOUD_HIGH: f32 = {AIR_CLOUD_HIGH:.1};"),
        ] {
            assert!(air.contains(&line), "missing {line}");
        }
        // The shaders import the modules instead of copying them.
        for src in [
            include_str!("sky.wesl"),
            include_str!("curvature.wesl"),
            include_str!("aurora.wesl"),
        ] {
            assert!(src.contains("import nascio_viewer::atmosphere::"));
            assert!(!src.contains("fn air_colour") && !src.contains("fn local_sun"));
        }
        for src in [include_str!("curvature.wesl"), include_str!("aurora.wesl")] {
            assert!(src.contains("import nascio_viewer::sun::"));
        }
    }

    /// The low cloud layer is where the camera leaves the grey air, and every cell of the
    /// clouds' noise divides the world (invariant 4: the clouds wrap on the torus).
    #[test]
    fn cloud_layers_match_and_wrap() {
        let clouds = include_str!("clouds.wesl");
        assert!(clouds.contains(&format!("const CLOUD_LOW_M: f32 = {AIR_CLOUD_LOW:.1};")));
        let mut cells = 0;
        for call in clouds.split("cloud_noise(q, vec2<f32>(").skip(1) {
            let args = &call[..call.find(')').expect("cell")];
            for c in args.split(',') {
                let c: f64 = c.trim().parse().expect("a literal cell");
                assert_eq!(100_000.0 % c, 0.0, "cell {c} m");
                cells += 1;
            }
        }
        assert!(cells >= 7, "{cells} cells read");
        for src in [
            include_str!("sky.wesl"),
            include_str!("stars.wesl"),
            include_str!("curvature.wesl"),
        ] {
            assert!(src.contains("import nascio_viewer::clouds::"));
            assert!(!src.contains("fn cloud_noise"));
        }
    }

    /// Line-by-line port of `local_sun` (sun.wesl), in f32 like the GPU: `(dir, e_vis, s)`.
    fn local_sun_port(
        dx: f32,
        z_world: f32,
        hour: f32,
        dec: f32,
        seam: [f32; 3],
    ) -> ([f32; 3], f32, f32) {
        let ss = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        const WORLD: f32 = 100_000.0;
        let z = z_world - (z_world / WORLD).floor() * WORLD;
        let sin_phi = ((50_000.0 - z) / 50_000.0).clamp(-1.0, 1.0);
        let cos_phi = (1.0 - sin_phi * sin_phi).max(0.0).sqrt();
        let s = z.min(WORLD - z);
        let w = ss(0.0, seam[0], s);
        let (sd, cd) = ((dec * w).sin(), (dec * w).cos());
        let h = hour + std::f32::consts::TAU * dx / WORLD;
        let (sh, ch) = (h.sin(), h.cos());
        let up = (sin_phi * sd + cos_phi * cd * ch).clamp(-1.0, 1.0);
        let east = -cd * sh;
        let north = sd * cos_phi - cd * ch * sin_phi;
        let mut dir = [east, up, -north];
        let mut e_vis = up.asin();
        let r = 1.0 - ss(seam[1], seam[2], s);
        if r > 0.0 {
            e_vis -= r
                * (std::f32::consts::FRAC_PI_2 - sin_phi.abs().asin()
                    + 0.409_105_18 * w
                    + 4f32.to_radians());
            let len = east.hypot(north).max(1e-6);
            let c = e_vis.cos();
            dir = [c * east / len, e_vis.sin(), c * -north / len];
        }
        (dir, e_vis, s)
    }

    /// FNV-1a of a text, to pin the WGSL that `local_sun_port` mirrors.
    fn fnv(text: &str) -> u64 {
        text.bytes()
            .filter(|&b| b != b'\r')
            .fold(0xcbf2_9ce4_8422_2325, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            })
    }

    /// The shaders' sun (via its port) is the sun of `nascio_core::astro`, everywhere: open
    /// world, both sides of the seam, the twilight band and the season fade (audit R2).
    #[test]
    fn shader_sun_matches_core_astro() {
        let src = include_str!("sun.wesl");
        let f = &src[src.find("fn local_sun(").expect("local_sun")..];
        assert_eq!(
            fnv(f),
            512_486_291_789_113_737,
            "sun.wesl changed: update local_sun_port to match, then this hash"
        );
        let astro = nascio_core::astro::AstroConfig::default();
        let seam = [
            astro.s_fade as f32,
            astro.s_dark as f32,
            astro.s_light as f32,
        ];
        let mut worst = (0.0f64, 0.0f64);
        for day in [0.0, 80.0, 172.0, 266.0, 355.0] {
            let dec = nascio_core::astro::declination(day);
            for hour in [-2.9f64, -1.2, 0.0, 0.7, 2.4] {
                for z in [
                    0.0, 30.0, 150.0, 400.0, 1_000.0, 2_500.0, 6_000.0, 20_000.0, 50_000.0,
                    71_234.0, 97_500.0, 99_100.0, 99_870.0, 99_990.0,
                ] {
                    for dx in [-900.0f64, 0.0, 650.0] {
                        let h = hour + TAU * dx / 100_000.0;
                        let want = astro.sun_at(day, h, z);
                        let wd = want.direction();
                        let (d, e_vis, s) =
                            local_sun_port(dx as f32, z as f32, hour as f32, dec as f32, seam);
                        assert!((f64::from(s) - nascio_core::geo::seam_distance(z)).abs() < 0.01);
                        let de = (f64::from(e_vis) - want.visible_elevation).abs();
                        let dd = (0..3)
                            .map(|k| (f64::from(d[k]) - wd[k]).abs())
                            .fold(0.0, f64::max);
                        worst = (worst.0.max(de), worst.1.max(dd));
                    }
                }
            }
        }
        // f32 on the GPU: well under a hundredth of a degree.
        assert!(
            worst.0 < 1e-4 && worst.1 < 1e-4,
            "worst |Δe_vis|, |Δdir|: {worst:?}"
        );
    }

    #[test]
    fn blue_fades_and_stars_appear_with_height() {
        let k = 0.5 / crate::curvature::DEFAULT_RADIUS_M;
        assert!((zenith_glow(0.0, k) - 1.0).abs() < 1e-12);
        let g: Vec<f64> = [5_000.0, 20_000.0, 100_000.0]
            .iter()
            .map(|&h| zenith_glow(h, k))
            .collect();
        assert!(g[0] > 0.4 && g[0] < 0.7, "5 km: {}", g[0]);
        assert!(g[1] < 0.15, "20 km: {}", g[1]);
        assert!(g[2] < 1e-4, "100 km: {}", g[2]);
        // By day: no stars on the ground nor at 5 km, fading in at 20 km, all at 100 km.
        let day = |h: f64| star_visibility(0.0, h, k);
        assert_eq!(day(0.0), 0.0);
        assert_eq!(day(5_000.0), 0.0);
        assert!(
            day(20_000.0) > 0.1 && day(20_000.0) < 0.9,
            "{}",
            day(20_000.0)
        );
        assert!(day(100_000.0) > 0.99);
    }

    #[test]
    fn star_rotation_is_orthonormal() {
        for &(phi, sid) in &[(0.3, 1.0), (-1.2, 4.0), (1.5, -2.0)] {
            let col = |ra: f64, dec: f64| {
                let d = equatorial_direction(phi, sid, ra, dec);
                Vec3::new(d[0] as f32, d[1] as f32, d[2] as f32)
            };
            let m = Mat3::from_cols(col(0.0, 0.0), col(FRAC_PI_2, 0.0), col(0.0, FRAC_PI_2));
            assert!((m.determinant() - 1.0).abs() < 1e-4, "{}", m.determinant());
            // The celestial pole sits at elevation |φ| above the horizon.
            assert!((m.z_axis.y - (phi as f32).sin()).abs() < 1e-4);
        }
    }
}
