//! What the server sends for the far view (spec §7, §8): horizon tiles, built on demand and
//! shared by every client, and `WorldSky` (settings, reduced climate, far ground, weather
//! inputs), built once at start.
//!
//! Both show the generated world: the players' edits do not reach the horizon (known limit,
//! `decisions.md`). Neither carries geology nor the seed (`crates/protocol/tests/no_geology.rs`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use std::path::Path;

use anyhow::Context;
use nascio_chunk::horizon::TileKey;
use nascio_protocol::sky::{
    GROUND_RES, GroundColors, LayerValues, ReducedClimate, SkyWorld, WeatherSky, WorldSky,
};
use nascio_voxel::Terrain;
use nascio_worldgen::world_io::{Layer, World};
use tokio::sync::{OnceCell, Semaphore};

type Cell = Arc<OnceCell<Arc<[u8]>>>;

/// Encoded horizon tiles, least recently used dropped beyond the cap.
pub struct TileCache {
    terrain: Arc<Terrain>,
    /// Tile, cell, last use.
    map: Mutex<BTreeMap<TileKey, (Cell, u64)>>,
    clock: AtomicU64,
    cap: usize,
    builders: Arc<Semaphore>,
    /// Tiles built, bytes built (statistics).
    pub built: AtomicU64,
    pub built_bytes: AtomicU64,
}

impl TileCache {
    pub fn new(terrain: Arc<Terrain>, cap: usize, threads: usize) -> Self {
        Self {
            terrain,
            map: Mutex::new(BTreeMap::new()),
            clock: AtomicU64::new(0),
            cap: cap.max(64),
            builders: Arc::new(Semaphore::new(threads.max(1))),
            built: AtomicU64::new(0),
            built_bytes: AtomicU64::new(0),
        }
    }

    /// The compressed tile, built if needed.
    pub async fn get(self: &Arc<Self>, key: TileKey) -> anyhow::Result<Arc<[u8]>> {
        let cell = {
            let now = self.clock.fetch_add(1, Ordering::Relaxed);
            let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
            let cell = {
                let e = map.entry(key).or_insert_with(|| (Cell::default(), now));
                e.1 = now;
                e.0.clone()
            };
            if map.len() > self.cap + self.cap / 8 {
                let mut uses: Vec<(u64, TileKey)> = map.iter().map(|(k, e)| (e.1, *k)).collect();
                uses.sort_unstable();
                for (_, k) in uses.into_iter().take(map.len() - self.cap) {
                    map.remove(&k);
                }
            }
            cell
        };
        let bytes = cell
            .get_or_try_init(|| async {
                let _permit = self.builders.acquire().await?;
                let me = self.clone();
                let bytes = tokio::task::spawn_blocking(move || me.build(key))
                    .await
                    .context("tile builder")??;
                Ok::<_, anyhow::Error>(Arc::<[u8]>::from(bytes))
            })
            .await?;
        Ok(bytes.clone())
    }

    pub fn build(&self, key: TileKey) -> anyhow::Result<Vec<u8>> {
        let tile = nascio_voxel::horizon::horizon_tile(&self.terrain, key);
        let bytes = nascio_protocol::horizon::encode_tile(&tile)?;
        self.built.fetch_add(1, Ordering::Relaxed);
        self.built_bytes
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(bytes)
    }
}

fn layer<'a>(world: &'a World, name: &str) -> anyhow::Result<&'a Layer> {
    world
        .layer(name)
        .with_context(|| format!("the world has no {name} layer (generated before M5?)"))
}

/// The reduced climate: the [`nascio_protocol::sky::FIELDS`] on
/// [`nascio_protocol::sky::CLIMATE_RES`]² cells.
pub fn reduced_climate(world: &World) -> anyhow::Result<ReducedClimate> {
    ReducedClimate::from_layers(|name| {
        let l = layer(world, name)?;
        Ok(LayerValues {
            width: l.width,
            height: l.height,
            values: (0..l.width * l.height).map(|k| l.data.get_f64(k)).collect(),
        })
    })
}

/// The settings of a world the sky needs.
fn sky_world(world: &World) -> SkyWorld {
    let c = &world.config;
    SkyWorld {
        clock: c.clock,
        astro: c.astro,
        lapse_rate_c_per_m: c.climate.lapse_rate_c_per_m,
        atmosphere: c.atmosphere,
    }
}

/// `WorldSky` of a world, compressed. The weather's calibration is kept in `cache_dir` (if
/// given) while its inputs do not change.
pub fn world_sky(
    world: &World,
    terrain: &Terrain,
    cache_dir: Option<&Path>,
) -> anyhow::Result<Vec<u8>> {
    let c = &world.config;
    let sky = sky_world(world);
    let climate = reduced_climate(world)?;
    let key = c.seed.weather_key();
    let weather = match cache_dir {
        Some(dir) => WeatherSky::load_or_compute(dir, &sky, &climate, key, &c.weather)?,
        None => WeatherSky::compute(&sky, &climate, key, &c.weather)?,
    };
    WorldSky {
        world: sky,
        climate,
        ground: GroundColors {
            rgb: nascio_voxel::horizon::ground_colors(terrain, GROUND_RES),
        },
        weather,
    }
    .compress()
}
