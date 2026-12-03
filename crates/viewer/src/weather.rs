//! The weather (spec §4.7), the same as the server's: from its `WorldSky` once connected, or
//! from the local world in free flight (calibrated on the spot, about a second).

use std::sync::{Arc, Mutex};

use anyhow::Context;
use bevy::asset::{Assets, Handle, RenderAssetUsages};
use bevy::image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::{Res, ResMut, Resource};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use nascio_core::astro::AstroConfig;
use nascio_core::geo::seam_distance;
use nascio_protocol::sky::{LayerValues, ReducedClimate, SkyWorld, WeatherSky};
use nascio_weather::WeatherModel;
use nascio_worldgen::world_io::World;
use rayon::prelude::*;

use crate::fly::{FlyCam, FlySettings, WorldInfo};

/// The weather model, once known.
#[derive(Resource, Default, Clone)]
pub struct Weather(pub Option<Arc<WeatherModel>>);

/// The weather of a local world, as the server would compute it.
pub fn from_world(world: &World) -> anyhow::Result<WeatherModel> {
    let climate = ReducedClimate::from_layers(|name| {
        let l = world
            .layer(name)
            .with_context(|| format!("the world has no {name} layer"))?;
        Ok(LayerValues {
            width: l.width,
            height: l.height,
            values: (0..l.width * l.height).map(|k| l.data.get_f64(k)).collect(),
        })
    })?;
    let c = &world.config;
    let sky = SkyWorld {
        clock: c.clock,
        astro: c.astro,
        lapse_rate_c_per_m: c.climate.lapse_rate_c_per_m,
        atmosphere: c.atmosphere,
    };
    WeatherSky::compute(&sky, &climate, c.seed.weather_key(), &c.weather)?.model(&sky, &climate)
}

/// Side of the weather map, texels (390 m each): the systems are 10 to 20 km wide, the
/// detail of the cover about a kilometre; the shaders add finer cloud detail.
pub const MAP_RES: usize = 256;
/// The map is recomputed when the game time has moved by this much, days (3.6 real
/// seconds: the systems move about ten metres meanwhile).
const MAP_REFRESH_DAYS: f64 = 0.001;
/// Precipitation of a full alpha in the map, mm/day.
pub const MAP_PRECIP_MM_DAY: f64 = 20.0;
/// Heights of a full red (cloud base) and green (cloud top) in the cloud map, m above sea
/// level (`volumetric.wesl` has the same constants).
pub const CLOUD_BASE_SCALE_M: f64 = 8000.0;
pub const CLOUD_TOP_SCALE_M: f64 = 12000.0;
/// Low clouds where no weather says otherwise (no model, `--clouds`): base, top (m), and
/// convective share.
const DEFAULT_LOW_CLOUD: (f64, f64, f64) = (1000.0, 2500.0, 0.2);
/// A new map fades in over the previous one in the volumetric clouds over this time, real
/// seconds (about the time between two maps): no clouds popping in or out.
pub const MAP_BLEND_S: f64 = 3.0;
/// A drift step longer than this (a time jump) is not integrated, days.
const DRIFT_MAX_STEP_DAYS: f64 = 0.05;

/// Where a background computation leaves the map's texels.
type MapSlot = Arc<Mutex<Option<MapBytes>>>;

/// The texels of the three maps ([`WeatherMap`]), RGBA8 each.
pub struct MapBytes {
    pub main: Vec<u8>,
    pub wet: Vec<u8>,
    pub clouds: Vec<u8>,
}

/// What a weather map was computed for.
#[derive(Clone, Copy, PartialEq, Debug)]
struct MapKey {
    t_days: f64,
    forced: Option<f64>,
    /// Precipitation forced everywhere (`--rain`, `--snow`): mm/day and snow share.
    forced_precip: Option<(f64, f64)>,
    model: usize,
    wet: WetParams,
}

/// How the wet ground map is computed ([`crate::precip::PrecipConfig`]).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WetParams {
    /// The ground dries with this time constant, game days.
    pub dry_days: f64,
    /// Rain is looked for this far back, game days, at `samples` instants after now.
    pub window_days: f64,
    pub samples: u32,
    /// Rain that wets the ground: wetness `1 − exp(−P / wet_mm_day)`.
    pub wet_mm_day: f64,
}

impl WetParams {
    /// Wetness of the ground from the rain (not the snow) `rain_mm_day` that fell `age_days`
    /// ago, 0 to 1.
    pub fn wetness(&self, rain_mm_day: f64, age_days: f64) -> f64 {
        (1.0 - (-rain_mm_day.max(0.0) / self.wet_mm_day.max(1e-6)).exp())
            * (-age_days.max(0.0) / self.dry_days.max(1e-6)).exp()
    }

    /// Ages of the past instants sampled, days (now excluded).
    fn ages(&self) -> impl Iterator<Item = f64> + '_ {
        let n = self.samples.max(1);
        (1..=n).map(move |k| self.window_days * f64::from(k) / f64::from(n))
    }
}

/// The weather over the whole world in a periodic texture (spec §4.7, rendering): red low
/// cover (with `c_min` of the seam), green mid cover, blue high cover, alpha precipitation
/// (over [`MAP_PRECIP_MM_DAY`]). Read by the sky dome, the stars and the curved materials
/// (cloud layers, their shadows); refreshed in the background every few real seconds.
/// A second texture, [`WeatherMap::wet`], holds the wet ground (red: the rain of the last
/// hours, dried with time, [`WetParams`]) and the snow share of the precipitation (green).
/// A third, [`WeatherMap::clouds`], the low clouds' shape for the volumetric clouds
/// (`volumetric.rs`): red the base over [`CLOUD_BASE_SCALE_M`], green the top over
/// [`CLOUD_TOP_SCALE_M`], blue the convective share, alpha the low cover; all but blue
/// smoothed over about 2 km.
#[derive(Resource)]
pub struct WeatherMap {
    pub texture: Handle<Image>,
    pub wet: Handle<Image>,
    pub clouds: Handle<Image>,
    /// The weather map and the cloud map before the last upload, that the volumetric clouds
    /// fade out of ([`Self::blend`]).
    pub prev_texture: Handle<Image>,
    pub prev_clouds: Handle<Image>,
    /// Real time of the last upload, s.
    uploaded_at: Option<f64>,
    /// With a fixed hour (`--hour`, captures), the weather's instant is that of this
    /// longitude, the camera's first: the hour is local, so moving east or west would change
    /// the weather's instant (and recompute the map every hundred metres).
    anchor_x: Option<f64>,
    /// Offset of the clouds' fine detail, carried by the wind at the camera, m (wrapped).
    pub drift: [f64; 2],
    /// The weather at the camera (none without a model).
    pub here: Option<nascio_weather::Weather>,
    /// With the volumetric clouds, the height under which it rains at the camera: a little
    /// above the clouds' base there (the cloud map's, as the march draws it), m; `None` with
    /// the thin layers (`PrecipConfig::rain_top_m` then).
    pub rain_top: Option<f64>,
    /// Some precipitation in the map within [`crate::precip::RAIN_REACH_M`] of the camera
    /// (the shaders skip the rain's haze otherwise).
    pub rain_near: bool,
    /// The map's bytes last uploaded (for [`Self::rain_near`]), and the cloud map's (for
    /// [`Self::cloud_slab`]).
    bytes: Vec<u8>,
    cloud_bytes: Vec<u8>,
    done: Option<MapKey>,
    pending: Option<(MapKey, MapSlot)>,
    last_t: Option<f64>,
}

/// A periodic RGBA8 map of the world, bilinear.
fn map_image() -> Image {
    let mut image = Image::new_fill(
        Extent3d {
            width: MAP_RES as u32,
            height: MAP_RES as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0, 0, 0],
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..Default::default()
    });
    image
}

impl WeatherMap {
    pub fn new(images: &mut Assets<Image>) -> Self {
        Self {
            texture: images.add(map_image()),
            wet: images.add(map_image()),
            clouds: images.add(map_image()),
            prev_texture: images.add(map_image()),
            prev_clouds: images.add(map_image()),
            uploaded_at: None,
            anchor_x: None,
            drift: [0.0; 2],
            here: None,
            rain_top: None,
            rain_near: false,
            bytes: Vec::new(),
            cloud_bytes: Vec::new(),
            done: None,
            pending: None,
            last_t: None,
        }
    }

    /// Puts the bytes of [`map_bytes`] in the textures, at real time `now_s` (the maps they
    /// replace are kept to fade from; the first ones replace nothing).
    fn upload(&mut self, images: &mut Assets<Image>, bytes: MapBytes, now_s: f64) {
        let first = self.uploaded_at.is_none();
        for (from, to, new) in [
            (&self.texture, &self.prev_texture, &bytes.main),
            (&self.clouds, &self.prev_clouds, &bytes.clouds),
        ] {
            let old = if first {
                Some(new.clone())
            } else {
                images.get(from).and_then(|i| i.data.clone())
            };
            if let (Some(old), Some(mut img)) = (old, images.get_mut(to)) {
                img.data = Some(old);
            }
        }
        self.uploaded_at = Some(now_s);
        self.bytes.clone_from(&bytes.main);
        self.cloud_bytes.clone_from(&bytes.clouds);
        for (handle, data) in [
            (&self.texture, bytes.main),
            (&self.wet, bytes.wet),
            (&self.clouds, bytes.clouds),
        ] {
            if let Some(mut img) = images.get_mut(handle) {
                img.data = Some(data);
            }
        }
    }

    /// How far the new maps have faded in over the previous ones at real time `now_s`, 0 to 1.
    pub fn blend(&self, now_s: f64) -> f32 {
        self.uploaded_at
            .map_or(1.0, |t| ((now_s - t) / MAP_BLEND_S).clamp(0.0, 1.0) as f32)
    }

    /// Whether a texel of the map within `reach` m of `(x, z)` has precipitation (a square
    /// around the point, on the torus).
    pub fn rain_within(&self, x: f64, z: f64, reach: f64) -> bool {
        if self.bytes.len() != MAP_RES * MAP_RES * 4 {
            return false;
        }
        let cell = nascio_core::consts::WORLD_SIZE_F64 / MAP_RES as f64;
        let r = (reach / cell).ceil() as i64 + 1;
        let (ci, cj) = ((x / cell).floor() as i64, (z / cell).floor() as i64);
        let n = MAP_RES as i64;
        (-r..=r).any(|dj| {
            let j = (cj + dj).rem_euclid(n) as usize;
            (-r..=r).any(|di| {
                let i = (ci + di).rem_euclid(n) as usize;
                self.bytes[(j * MAP_RES + i) * 4 + 3] > 0
            })
        })
    }

    /// Heights between which clouds can lie within `reach` m of `(x, z)` (a square around
    /// the point, on the torus): the lowest base and the highest top of the low clouds where
    /// they cover something, widened to the mid clouds' slab `mid` where those do. `None`
    /// without clouds.
    pub fn cloud_slab(&self, x: f64, z: f64, reach: f64, mid: (f64, f64)) -> Option<(f64, f64)> {
        let n = MAP_RES * MAP_RES * 4;
        if self.bytes.len() != n || self.cloud_bytes.len() != n {
            return None;
        }
        let cell = nascio_core::consts::WORLD_SIZE_F64 / MAP_RES as f64;
        let r = ((reach / cell).ceil() as i64 + 1).min(MAP_RES as i64 / 2);
        let (ci, cj) = ((x / cell).floor() as i64, (z / cell).floor() as i64);
        let m = MAP_RES as i64;
        let mut slab: Option<(f64, f64)> = None;
        let mut widen = |lo: f64, hi: f64| {
            slab = Some(slab.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))));
        };
        for dj in -r..r {
            let j = (cj + dj).rem_euclid(m) as usize;
            for di in -r..r {
                let i = (ci + di).rem_euclid(m) as usize;
                let k = (j * MAP_RES + i) * 4;
                let low = self.bytes[k];
                if low > 0 {
                    let base = f64::from(self.cloud_bytes[k]) / 255.0 * CLOUD_BASE_SCALE_M;
                    let top = f64::from(self.cloud_bytes[k + 1]) / 255.0 * CLOUD_TOP_SCALE_M;
                    widen(base, top.max(base + 100.0));
                }
                if self.bytes[k + 1] > 0 {
                    widen(mid.0, mid.1);
                }
            }
        }
        slab
    }

    /// The low clouds' base at `(x, z)`, from the cloud map (bilinear, as the GPU samples
    /// it), m; `None` before the first map.
    pub fn cloud_base_at(&self, x: f64, z: f64) -> Option<f64> {
        if self.cloud_bytes.len() != MAP_RES * MAP_RES * 4 {
            return None;
        }
        let cell = nascio_core::consts::WORLD_SIZE_F64 / MAP_RES as f64;
        let (u, v) = (x / cell - 0.5, z / cell - 0.5);
        let (i0, j0) = (u.floor(), v.floor());
        let (fu, fv) = (u - i0, v - j0);
        let m = MAP_RES as i64;
        let red = |di: i64, dj: i64| {
            let i = (i0 as i64 + di).rem_euclid(m) as usize;
            let j = (j0 as i64 + dj).rem_euclid(m) as usize;
            f64::from(self.cloud_bytes[(j * MAP_RES + i) * 4])
        };
        let r = (red(0, 0) * (1.0 - fu) + red(1, 0) * fu) * (1.0 - fv)
            + (red(0, 1) * (1.0 - fu) + red(1, 1) * fu) * fv;
        Some(r / 255.0 * CLOUD_BASE_SCALE_M)
    }

    /// The height under which it rains at the camera, m ([`Self::rain_top`], else the
    /// thin layers' `fallback`).
    pub fn rain_top_m(&self, fallback: f64) -> f64 {
        self.rain_top.unwrap_or(fallback)
    }

    /// Precipitation at the camera, mm/day, and its snow share (none without a model).
    pub fn precip_here(&self) -> (f64, f64) {
        self.here
            .as_ref()
            .map_or((0.0, 0.0), |w| (w.precip_mm_day, w.snow_share))
    }

    /// Low cover at the camera: the weather's, or the forced cover, never under `c_min`.
    pub fn cover_here(&self, astro: &AstroConfig, z: f64, forced: Option<f64>) -> f64 {
        let s = seam_distance(z);
        match (forced, &self.here) {
            (Some(f), _) => astro.cloud_cover(s, f),
            (None, Some(w)) => w.cover_low.max(0.85 * w.cover_mid),
            (None, None) => astro.min_cloud_cover(s),
        }
    }
}

/// The maps' texels at `t_days`: the weather map, the wet ground map and the cloud map (rows
/// in parallel; the same bytes whatever the threads).
fn map_bytes(model: Option<&WeatherModel>, astro: &AstroConfig, key: MapKey) -> MapBytes {
    let cell = nascio_core::consts::WORLD_SIZE_F64 / MAP_RES as f64;
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let wet = wet_bytes(model, key);
    let state = match key.forced {
        Some(_) => None,
        None => model.map(|m| m.state_at_days(key.t_days)),
    };
    let shape = |(base, top, conv): (f64, f64, f64), cover: f64| {
        [
            byte(base / CLOUD_BASE_SCALE_M),
            byte(top / CLOUD_TOP_SCALE_M),
            byte(conv),
            byte(cover),
        ]
    };
    let texels = (0..MAP_RES)
        .into_par_iter()
        .flat_map_iter(|j| {
            let z = (j as f64 + 0.5) * cell;
            let s = seam_distance(z);
            let state = state.as_ref();
            (0..MAP_RES).map(move |i| {
                let x = (i as f64 + 0.5) * cell;
                match (key.forced, state) {
                    (Some(f), _) => {
                        let c = astro.cloud_cover(s, f);
                        ([byte(c), 0, 0, 0], shape(DEFAULT_LOW_CLOUD, c))
                    }
                    (None, Some(st)) => {
                        let w = st.sample(x, z);
                        (
                            [
                                byte(w.cover_low),
                                byte(w.cover_mid),
                                byte(w.cover_high),
                                byte(w.precip_mm_day / MAP_PRECIP_MM_DAY),
                            ],
                            shape(
                                (w.cloud_base_m, w.cloud_top_m, w.convective),
                                w.cover_low.max(0.85 * w.cover_mid),
                            ),
                        )
                    }
                    (None, None) => {
                        let c = astro.min_cloud_cover(s);
                        ([byte(c), 0, 0, 0], shape(DEFAULT_LOW_CLOUD, c))
                    }
                }
            })
        })
        .collect::<Vec<([u8; 4], [u8; 4])>>();
    let mut main: Vec<u8> = texels.iter().flat_map(|t| t.0).collect();
    let mut clouds: Vec<u8> = texels.iter().flat_map(|t| t.1).collect();
    smooth_heights(&mut clouds);
    if let Some((p, _)) = key.forced_precip {
        let a = byte(p / MAP_PRECIP_MM_DAY);
        main.chunks_mut(4).for_each(|t| t[3] = a);
    }
    MapBytes { main, wet, clouds }
}

/// Half width of the box that smooths the clouds' base, top and cover in the cloud map, texels
/// (2: about 2 km): a top jumping from 2 to 6 km between two texels would make a cloud a
/// smooth wall, and so would the edge of the cover (the volumetric clouds narrow upwards on
/// the smoothed cover).
const HEIGHT_SMOOTHING: i64 = 2;

/// Smooths the base (red), the top (green) and the cover (alpha) of the cloud map over a box
/// of `2 HEIGHT_SMOOTHING + 1` texels, on the torus (rows, then columns).
fn smooth_heights(clouds: &mut [u8]) {
    let n = MAP_RES as i64;
    let r = HEIGHT_SMOOTHING;
    let w = (2 * r + 1) as u32;
    for channel in [0, 1, 3] {
        let at = |c: &[u8], i: i64, j: i64| {
            u32::from(c[((j.rem_euclid(n) * n + i.rem_euclid(n)) * 4) as usize + channel])
        };
        let rows: Vec<u32> = (0..n * n)
            .map(|k| (-r..=r).map(|d| at(clouds, k % n + d, k / n)).sum())
            .collect();
        for k in 0..n * n {
            let (i, j) = (k % n, k / n);
            let sum: u32 = (-r..=r)
                .map(|d| rows[((j + d).rem_euclid(n) * n + i) as usize])
                .sum();
            clouds[(k * 4) as usize + channel] = ((sum + w * w / 2) / (w * w)) as u8;
        }
    }
}

/// The wet ground map: red the wetness left by the rain of now and of the past instants of
/// `key.wet` (the largest, each dried by its age), green the snow share now.
fn wet_bytes(model: Option<&WeatherModel>, key: MapKey) -> Vec<u8> {
    let cell = nascio_core::consts::WORLD_SIZE_F64 / MAP_RES as f64;
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    if let Some((p, snow)) = key.forced_precip {
        let wet = byte(key.wet.wetness(p * (1.0 - snow), 0.0));
        return [wet, byte(snow), 0, 0].repeat(MAP_RES * MAP_RES);
    }
    let Some(m) = model else {
        return vec![0; MAP_RES * MAP_RES * 4];
    };
    let now = m.state_at_days(key.t_days);
    let past: Vec<(f64, _)> = key
        .wet
        .ages()
        .map(|age| (age, m.state_at_days(key.t_days - age)))
        .collect();
    (0..MAP_RES)
        .into_par_iter()
        .flat_map_iter(|j| {
            let z = (j as f64 + 0.5) * cell;
            let (now, past) = (&now, &past);
            (0..MAP_RES).flat_map(move |i| {
                let x = (i as f64 + 0.5) * cell;
                let rain = |w: &nascio_weather::Weather| w.precip_mm_day * (1.0 - w.snow_share);
                let w = now.sample(x, z);
                let mut wet = key.wet.wetness(rain(&w), 0.0);
                for (age, st) in past {
                    wet = wet.max(key.wet.wetness(rain(&st.sample(x, z)), *age));
                }
                [byte(wet), byte(w.snow_share), 0, 0]
            })
        })
        .collect()
}

/// The rain starts this far above the volumetric clouds' base (in the cloud, hidden by it):
/// full under the base, m.
pub const RAIN_ABOVE_BASE_M: f64 = 200.0;

/// Weather at the camera, drift of the cloud detail, and the map: started in the background
/// when stale, swapped in once done (computed at once the first time).
#[allow(clippy::too_many_arguments)]
pub fn update_weather_map(
    info: Res<WorldInfo>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    weather: Res<Weather>,
    precip: Res<crate::precip::PrecipConfig>,
    clouds: Res<crate::volumetric::CloudsConfig>,
    mut map: ResMut<WeatherMap>,
    mut images: ResMut<Assets<Image>>,
    time: Res<bevy::time::Time<bevy::time::Real>>,
) {
    let now_s = time.elapsed_secs_f64();
    let x_time = match settings.fixed_hour {
        Some(_) => *map.anchor_x.get_or_insert(cam.pos.x),
        None => {
            map.anchor_x = None;
            cam.pos.x
        }
    };
    let (_, t_days, _) = crate::sky::instant(&info, &settings, x_time);
    let model = weather.0.clone();
    map.here = model.as_ref().map(|m| {
        let mut w = m.point(t_days, cam.pos.x, cam.pos.z);
        if let Some((p, snow)) = settings.fixed_precip {
            w.precip_mm_day = p;
            w.snow_share = snow;
        }
        w
    });
    map.rain_top = if clouds.volumetric {
        map.cloud_base_at(cam.pos.x, cam.pos.z)
            .map(|b| b + RAIN_ABOVE_BASE_M)
    } else {
        None
    };
    map.rain_near = map.precip_here().0 > 0.0
        || map.rain_within(cam.pos.x, cam.pos.z, crate::precip::RAIN_REACH_M);
    // The fine detail drifts with the wind at the camera, at the pace of the systems.
    if let (Some(m), Some(w), Some(last)) = (&model, &map.here, map.last_t) {
        let dt = t_days - last;
        if dt.abs() < DRIFT_MAX_STEP_DAYS {
            let k = m.config.steer_km_day_per_ms * 1_000.0 * dt;
            let world = nascio_core::consts::WORLD_SIZE_F64;
            map.drift = [
                (map.drift[0] + w.wind.0 * k).rem_euclid(world),
                (map.drift[1] + w.wind.1 * k).rem_euclid(world),
            ];
        }
    }
    map.last_t = Some(t_days);

    let key = MapKey {
        t_days,
        forced: settings.fixed_clouds,
        forced_precip: settings.fixed_precip,
        model: model.as_ref().map_or(0, |m| Arc::as_ptr(m) as usize),
        wet: precip.wet_params(),
    };
    let astro = info.astro;
    // A finished map goes to the texture.
    if let Some((k, slot)) = &map.pending {
        let ready = slot.lock().ok().and_then(|mut s| s.take());
        if let Some(bytes) = ready {
            let k = *k;
            map.pending = None;
            map.done = Some(k);
            map.upload(&mut images, bytes, now_s);
        }
    }
    let stale = map.done.is_none_or(|d| {
        d.forced != key.forced
            || d.forced_precip != key.forced_precip
            || d.wet != key.wet
            || d.model != key.model
            || (d.t_days - key.t_days).abs() >= MAP_REFRESH_DAYS
    });
    if !stale || map.pending.is_some() {
        return;
    }
    if map.done.is_none() {
        // The first map at once: no clear sky for a few seconds.
        let bytes = map_bytes(model.as_deref(), &astro, key);
        map.done = Some(key);
        map.upload(&mut images, bytes, now_s);
        return;
    }
    let slot = Arc::new(Mutex::new(None));
    let out = slot.clone();
    rayon::spawn(move || {
        let bytes = map_bytes(model.as_deref(), &astro, key);
        if let Ok(mut s) = out.lock() {
            *s = Some(bytes);
        }
    });
    map.pending = Some((key, slot));
}

/// Compass point the wind blows from, for a wind towards +x (east) and +z (south).
pub fn wind_from(u: f64, v: f64) -> &'static str {
    const POINTS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    // The wind comes from (−u east, +v north).
    let bearing = (-u).atan2(v).to_degrees().rem_euclid(360.0);
    POINTS[((bearing + 22.5) / 45.0) as usize % 8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_without_weather() {
        let astro = AstroConfig::default();
        let key = |forced| MapKey {
            t_days: 1.0,
            forced,
            forced_precip: None,
            model: 0,
            wet: crate::precip::PrecipConfig::default().wet_params(),
        };
        // No model: only the permanent deck of the seam.
        let MapBytes {
            main: clear,
            wet,
            clouds,
        } = map_bytes(None, &astro, key(None));
        assert!(wet.iter().all(|&b| b == 0));
        // Default low clouds: base 1 000 m, top 2 500 m; the cover of the map.
        assert!(clouds.chunks(4).all(|t| t[..3] == [32, 53, 51]));
        assert_eq!(clouds[(MAP_RES / 2 * MAP_RES) * 4 + 3], 0);
        assert_eq!(clouds[3], 255);
        assert_eq!(clear.len(), MAP_RES * MAP_RES * 4);
        let row = |m: &[u8], j: usize| m[j * MAP_RES * 4];
        assert_eq!(row(&clear, 0), 255);
        assert_eq!(row(&clear, MAP_RES - 1), 255);
        assert_eq!(row(&clear, MAP_RES / 2), 0);
        assert!(clear.chunks(4).all(|t| t[1] == 0 && t[2] == 0 && t[3] == 0));
        // Forced: the same cover everywhere off the seam.
        let forced = map_bytes(None, &astro, key(Some(0.5))).main;
        assert_eq!(row(&forced, MAP_RES / 2), 128);
        assert_eq!(row(&forced, 0), 255);
    }

    #[test]
    fn forced_rain_fills_both_maps() {
        let astro = AstroConfig::default();
        let wet = crate::precip::PrecipConfig::default().wet_params();
        let key = MapKey {
            t_days: 1.0,
            forced: None,
            forced_precip: Some((10.0, 0.0)),
            model: 0,
            wet,
        };
        let MapBytes {
            main, wet: wet_map, ..
        } = map_bytes(None, &astro, key);
        assert!(main.chunks(4).all(|t| t[3] == 128));
        assert!(wet_map.chunks(4).all(|t| t[0] > 200 && t[1] == 0));
        // Snow does not wet the ground.
        let snow = MapKey {
            forced_precip: Some((10.0, 1.0)),
            ..key
        };
        let wet_map = map_bytes(None, &astro, snow).wet;
        assert!(wet_map.chunks(4).all(|t| t[0] == 0 && t[1] == 255));
    }

    #[test]
    fn rain_nearby_across_the_seam() {
        let mut images = Assets::<Image>::default();
        let mut map = WeatherMap::new(&mut images);
        assert!(!map.rain_within(500.0, 500.0, 21_000.0));
        let mut bytes = vec![0u8; MAP_RES * MAP_RES * 4];
        // Rain in the last texel of the last row: near a camera at the origin, across both seams.
        bytes[((MAP_RES - 1) * MAP_RES + MAP_RES - 1) * 4 + 3] = 10;
        let zero = vec![0; MAP_RES * MAP_RES * 4];
        map.upload(
            &mut images,
            MapBytes {
                main: bytes,
                wet: zero.clone(),
                clouds: zero,
            },
            0.0,
        );
        assert!(map.rain_within(200.0, 300.0, 1_000.0));
        assert!(!map.rain_within(50_000.0, 50_000.0, 21_000.0));
    }

    #[test]
    fn heights_are_smoothed_across_the_seam() {
        let mut c = vec![100u8; MAP_RES * MAP_RES * 4];
        // A tall top and a cover in the first texel: spread over the 5 × 5 texels around it,
        // across both seams; the base and the convective share are untouched elsewhere.
        c[1] = 225;
        c[3] = 225;
        c[2] = 225;
        smooth_heights(&mut c);
        let at = |i: usize, j: usize, ch: usize| c[(j * MAP_RES + i) * 4 + ch];
        assert_eq!(at(0, 0, 1), 105);
        assert_eq!(at(MAP_RES - 2, MAP_RES - 2, 1), 105);
        assert_eq!(at(MAP_RES - 1, 1, 3), 105);
        assert_eq!(at(3, 0, 1), 100);
        assert_eq!(at(0, 0, 0), 100);
        assert_eq!(at(0, 0, 2), 225);
        assert_eq!(at(1, 0, 2), 100);
    }

    #[test]
    fn cloud_base_bilinear_across_the_seam() {
        let mut images = Assets::<Image>::default();
        let mut map = WeatherMap::new(&mut images);
        assert_eq!(map.cloud_base_at(0.0, 0.0), None);
        let mut clouds = vec![0u8; MAP_RES * MAP_RES * 4];
        // Base 1 000 m (32/255 of 8 000) in the last texel of the first row, 0 elsewhere.
        clouds[(MAP_RES - 1) * 4] = 32;
        map.upload(
            &mut images,
            MapBytes {
                main: vec![0; MAP_RES * MAP_RES * 4],
                wet: vec![0; MAP_RES * MAP_RES * 4],
                clouds,
            },
            0.0,
        );
        let cell = nascio_core::consts::WORLD_SIZE_F64 / MAP_RES as f64;
        let full = 32.0 / 255.0 * CLOUD_BASE_SCALE_M;
        // At that texel's centre, then on the seam (half way to the first texel's centre),
        // from both sides.
        let at = |x: f64| map.cloud_base_at(x, 0.5 * cell).unwrap();
        assert!((at(-0.5 * cell) - full).abs() < 1e-6);
        assert!((at(0.0) - 0.5 * full).abs() < 1e-6);
        assert!((at(nascio_core::consts::WORLD_SIZE_F64) - 0.5 * full).abs() < 1e-6);
        assert!(at(1.5 * cell).abs() < 1e-6);
    }

    #[test]
    fn cloud_slab_across_the_seam() {
        let mut images = Assets::<Image>::default();
        let mut map = WeatherMap::new(&mut images);
        let mut main = vec![0u8; MAP_RES * MAP_RES * 4];
        let mut clouds = vec![0u8; MAP_RES * MAP_RES * 4];
        // Low clouds in the last texel of the last row, base 1 000 m and top 3 000 m.
        let k = ((MAP_RES - 1) * MAP_RES + MAP_RES - 1) * 4;
        main[k] = 200;
        clouds[k] = 32;
        clouds[k + 1] = 64;
        map.upload(
            &mut images,
            MapBytes {
                main: main.clone(),
                wet: vec![0; MAP_RES * MAP_RES * 4],
                clouds: clouds.clone(),
            },
            0.0,
        );
        let (lo, hi) = map
            .cloud_slab(200.0, 300.0, 2_000.0, (4200.0, 5400.0))
            .unwrap();
        assert!(
            (lo - 1003.9).abs() < 1.0 && (hi - 3011.8).abs() < 1.0,
            "{lo} {hi}"
        );
        assert_eq!(
            map.cloud_slab(50_000.0, 50_000.0, 20_000.0, (4200.0, 5400.0)),
            None
        );
        // Mid clouds widen the slab to theirs.
        main[k + 1] = 100;
        map.upload(
            &mut images,
            MapBytes {
                main,
                wet: vec![0; MAP_RES * MAP_RES * 4],
                clouds,
            },
            0.0,
        );
        let (lo, hi) = map
            .cloud_slab(99_900.0, 99_900.0, 1_000.0, (4200.0, 5400.0))
            .unwrap();
        assert!((lo - 1003.9).abs() < 1.0 && hi == 5400.0);
    }

    #[test]
    fn shader_matches() {
        let src = include_str!("clouds.wesl");
        assert!(src.contains(&format!(
            "const CLOUD_MAP_PRECIP: f32 = {MAP_PRECIP_MM_DAY:.1};"
        )));
    }

    #[test]
    fn the_ground_dries() {
        let w = crate::precip::PrecipConfig::default().wet_params();
        assert_eq!(w.wetness(0.0, 0.0), 0.0);
        assert!(w.wetness(20.0, 0.0) > 0.95);
        // Older rain wets less, never more.
        let ages: Vec<f64> = w.ages().collect();
        assert_eq!(ages.len(), w.samples as usize);
        assert!(*ages.last().unwrap() <= w.window_days + 1e-12);
        let mut last = 1.0;
        for a in [0.0, 0.05, 0.1, 0.2, 0.4] {
            let v = w.wetness(20.0, a);
            assert!(v < last || a == 0.0);
            last = v;
        }
        assert!(w.wetness(20.0, w.window_days) < 0.2);
    }

    #[test]
    fn compass() {
        // Towards the east (+x): a westerly.
        assert_eq!(wind_from(5.0, 0.0), "W");
        // Towards the north (−z): a southerly.
        assert_eq!(wind_from(0.0, -5.0), "S");
        assert_eq!(wind_from(0.0, 5.0), "N");
        assert_eq!(wind_from(-3.0, 3.0), "NE");
    }
}
