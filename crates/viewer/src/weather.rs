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
const MAP_PRECIP_MM_DAY: f64 = 20.0;
/// A drift step longer than this (a time jump) is not integrated, days.
const DRIFT_MAX_STEP_DAYS: f64 = 0.05;

/// Where a background computation leaves the map's texels.
type MapSlot = Arc<Mutex<Option<Vec<u8>>>>;

/// What a weather map was computed for.
#[derive(Clone, Copy, PartialEq, Debug)]
struct MapKey {
    t_days: f64,
    forced: Option<f64>,
    model: usize,
}

/// The weather over the whole world in a periodic texture (spec §4.7, rendering): red low
/// cover (with `c_min` of the seam), green mid cover, blue high cover, alpha precipitation
/// (over [`MAP_PRECIP_MM_DAY`]). Read by the sky dome, the stars and the curved materials
/// (cloud layers, their shadows); refreshed in the background every few real seconds.
#[derive(Resource)]
pub struct WeatherMap {
    pub texture: Handle<Image>,
    /// Offset of the clouds' fine detail, carried by the wind at the camera, m (wrapped).
    pub drift: [f64; 2],
    /// The weather at the camera (none without a model).
    pub here: Option<nascio_weather::Weather>,
    done: Option<MapKey>,
    pending: Option<(MapKey, MapSlot)>,
    last_t: Option<f64>,
}

impl WeatherMap {
    pub fn new(images: &mut Assets<Image>) -> Self {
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
        Self {
            texture: images.add(image),
            drift: [0.0; 2],
            here: None,
            done: None,
            pending: None,
            last_t: None,
        }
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

/// The map's texels at `t_days` (rows in parallel; the same bytes whatever the threads).
fn map_bytes(model: Option<&WeatherModel>, astro: &AstroConfig, key: MapKey) -> Vec<u8> {
    let cell = nascio_core::consts::WORLD_SIZE_F64 / MAP_RES as f64;
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let state = match key.forced {
        Some(_) => None,
        None => model.map(|m| m.state_at_days(key.t_days)),
    };
    (0..MAP_RES)
        .into_par_iter()
        .flat_map_iter(|j| {
            let z = (j as f64 + 0.5) * cell;
            let s = seam_distance(z);
            let state = state.as_ref();
            (0..MAP_RES).flat_map(move |i| {
                let x = (i as f64 + 0.5) * cell;
                match (key.forced, state) {
                    (Some(f), _) => [byte(astro.cloud_cover(s, f)), 0, 0, 0],
                    (None, Some(st)) => {
                        let w = st.sample(x, z);
                        [
                            byte(w.cover_low),
                            byte(w.cover_mid),
                            byte(w.cover_high),
                            byte(w.precip_mm_day / MAP_PRECIP_MM_DAY),
                        ]
                    }
                    (None, None) => [byte(astro.min_cloud_cover(s)), 0, 0, 0],
                }
            })
        })
        .collect()
}

/// Weather at the camera, drift of the cloud detail, and the map: started in the background
/// when stale, swapped in once done (computed at once the first time).
pub fn update_weather_map(
    info: Res<WorldInfo>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    weather: Res<Weather>,
    mut map: ResMut<WeatherMap>,
    mut images: ResMut<Assets<Image>>,
) {
    let (_, t_days, _) = crate::sky::instant(&info, &settings, cam.pos.x);
    let model = weather.0.clone();
    map.here = model
        .as_ref()
        .map(|m| m.point(t_days, cam.pos.x, cam.pos.z));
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
        model: model.as_ref().map_or(0, |m| Arc::as_ptr(m) as usize),
    };
    let astro = info.astro;
    // A finished map goes to the texture.
    if let Some((k, slot)) = &map.pending {
        let ready = slot.lock().ok().and_then(|mut s| s.take());
        if let Some(bytes) = ready {
            let k = *k;
            map.pending = None;
            map.done = Some(k);
            if let Some(mut img) = images.get_mut(&map.texture) {
                img.data = Some(bytes);
            }
        }
    }
    let stale = map.done.is_none_or(|d| {
        d.forced != key.forced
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
        if let Some(mut img) = images.get_mut(&map.texture) {
            img.data = Some(bytes);
        }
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
            model: 0,
        };
        // No model: only the permanent deck of the seam.
        let clear = map_bytes(None, &astro, key(None));
        assert_eq!(clear.len(), MAP_RES * MAP_RES * 4);
        let row = |m: &[u8], j: usize| m[j * MAP_RES * 4];
        assert_eq!(row(&clear, 0), 255);
        assert_eq!(row(&clear, MAP_RES - 1), 255);
        assert_eq!(row(&clear, MAP_RES / 2), 0);
        assert!(clear.chunks(4).all(|t| t[1] == 0 && t[2] == 0 && t[3] == 0));
        // Forced: the same cover everywhere off the seam.
        let forced = map_bytes(None, &astro, key(Some(0.5)));
        assert_eq!(row(&forced, MAP_RES / 2), 128);
        assert_eq!(row(&forced, 0), 255);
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
