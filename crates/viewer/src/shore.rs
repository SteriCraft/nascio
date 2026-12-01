//! The shore around the camera, for the waves of the coasts (render only).
//!
//! A texture of [`RING`]² texels, one per block column, holds over a window of [`RING`] m
//! around the camera the signed distance to the shore (m, > 0 over water, < 0 on land) and
//! the water depth (blocks). Texel `(x mod RING, z mod RING)` holds column `(x, z)`: `RING`
//! divides `WORLD_SIZE`, so the addressing wraps with the torus and needs no seam.
//!
//! The depths come from the columns already held (the server's, or the local world's in
//! local flight): nothing is generated for the shore. The distances are exact Euclidean
//! distances (Felzenszwalb and Huttenlocher's transform) between block centres, less half a
//! block: the shore lies on the face between a water column and a dry one, and the bilinear
//! filter puts the zero there. Over the water, the crests' travel time from the shore solves
//! the eikonal equation `|∇τ| = 1 / √(g h)` (fast marching, Sethian 1996) on the smoothed
//! depth: its level sets are the coastal crests, continuous, bent towards the shallows as
//! refraction bends them. The window is rebuilt on a few threads of its own when the camera
//! has moved [`SeaConfig::shore_recentre_m`] from its centre or when the columns it depends
//! on changed (those with water, and which ones are held within the reach of water; a window
//! without water is never rebuilt); only the texels farther than
//! [`SeaConfig::shore_reach_m`] from its edges are trusted by the shader.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use rayon::prelude::*;

use nascio_core::consts::{CHUNK_SIZE, CHUNKS_PER_AXIS};
use nascio_core::torus;
use nascio_voxel::terrain::Terrain;

use crate::sea::SeaConfig;

/// Side of the window and of the texture, blocks; divides `WORLD_SIZE` (checked by a test).
pub const RING: i32 = 2000;
const W: usize = RING as usize;
/// Depth of the columns not held (and of deep water), blocks.
const UNKNOWN: u8 = u8::MAX;
/// `ω t` of the coastal waves wraps every this many periods (the foam's noise wraps with it,
/// `curvature.wesl` has the same constant).
pub const CREST_LOOP: f64 = 64.0;
/// How often the window is looked at again, s.
const CHECK_S: f64 = 0.5;

/// What the shader shows instead of the surface (`--shore-debug`, F3 panel).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShoreDebug {
    #[default]
    Off,
    /// Signed distance to the shore, lines every 4 m.
    Distance,
    /// Water depth, lines every 2 m.
    Depth,
    /// Direction away from the shore (gradient of the distance).
    Direction,
    /// Fetch: open water upwind (`crate::fetch`).
    Fetch,
}

impl ShoreDebug {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Distance,
        Self::Depth,
        Self::Direction,
        Self::Fetch,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "off" => Self::Off,
            "distance" => Self::Distance,
            "depth" => Self::Depth,
            "direction" => Self::Direction,
            "fetch" => Self::Fetch,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "aucun",
            Self::Distance => "distance au rivage",
            Self::Depth => "profondeur",
            Self::Direction => "direction du large",
            Self::Fetch => "eau libre au vent",
        }
    }

    fn shader(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Distance => 1.0,
            Self::Depth => 2.0,
            Self::Direction => 3.0,
            Self::Fetch => 4.0,
        }
    }
}

/// The debug view asked on the command line, for [`Shore::new`] in the setup.
#[derive(Resource)]
pub struct InitialDebug(pub ShoreDebug);

/// Depths of the 32² block columns of one chunk column, `x + 32 z`.
type Depths = Arc<[u8; 1024]>;

/// Where the depths come from.
#[derive(Clone)]
enum Source {
    Remote(Arc<Mutex<nascio_client::Mirror>>, Arc<nascio_chunk::Blocks>),
    /// The local world, with the columns already computed.
    Local(Arc<Terrain>, Arc<Mutex<HashMap<(i32, i32), Depths>>>),
}

/// A window, built on a thread.
struct Built {
    centre: (i32, i32),
    signature: u64,
    /// Fetch of each texel, km (R 16-bit float), with the texture bytes.
    fetch: Option<Vec<u8>>,
    /// Texture bytes (RGBA 16-bit floats: signed distance, smoothed depth or −1 where not
    /// held, water level near the shore modulo [`LEVEL_LOOP`], travel time of the crests from
    /// the shore),
    /// `None`: unchanged since the last build.
    data: Option<Vec<u8>>,
}

/// The shore texture and its window.
#[derive(Resource)]
pub struct Shore {
    pub texture: Handle<Image>,
    /// Fetch over the window (km, `crate::fetch`), texel as [`Shore::texture`].
    pub fetch_window: Handle<Image>,
    /// Fetch over the world (km), on the climate grid.
    pub fetch_world: Handle<Image>,
    /// The world's fetch for the wind of its last build, and that build.
    world: Arc<crate::fetch::WorldFetch>,
    world_version: u64,
    world_building: Option<Mutex<Receiver<crate::fetch::WorldFetch>>>,
    /// The climate's water cells the world's fetch was made from.
    world_water: Option<(usize, Vec<bool>)>,
    pub debug: ShoreDebug,
    /// Centre of the window the texture holds (block column, wrapped); `None`: empty.
    centre: Option<(i32, i32)>,
    signature: u64,
    building: Option<Mutex<Receiver<Built>>>,
    last_check: f64,
    local: Arc<Mutex<HashMap<(i32, i32), Depths>>>,
}

impl Shore {
    pub fn new(images: &mut Assets<Image>, debug: ShoreDebug) -> Self {
        let mut image = Image::new_fill(
            Extent3d {
                width: RING as u32,
                height: RING as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0; 8],
            TextureFormat::Rgba16Float,
            RenderAssetUsages::default(),
        );
        image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::Repeat,
            address_mode_v: ImageAddressMode::Repeat,
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            ..default()
        });
        let fetch_image = |side: u32| {
            let mut image = Image::new_fill(
                Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                &f16_bits(crate::fetch::MAX_FETCH_M / 1000.0).to_le_bytes(),
                TextureFormat::R16Float,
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
        };
        Self {
            texture: images.add(image),
            fetch_window: images.add(fetch_image(RING as u32)),
            fetch_world: images.add(fetch_image(1)),
            world: Arc::new(crate::fetch::WorldFetch::open([0.0, -1.0])),
            world_version: 0,
            world_building: None,
            world_water: None,
            debug,
            centre: None,
            signature: 0,
            building: None,
            last_check: f64::NEG_INFINITY,
            local: Arc::default(),
        }
    }

    /// The shader's view of the window and of the waves reaching the coasts
    /// (`Curved::shore`): x, y: camera x and z modulo [`RING`]; z, w: offset from the camera
    /// to the window's centre (m); then x: a window is there; y: debug view; z: half side of
    /// the trusted square (m); w: reach (m); then the peak wave: ω (rad/s), its deep-water
    /// wavenumber (rad/m), the significant height (m), `ω t` (rad, wrapped every
    /// [`CREST_LOOP`] periods); then towards
    /// where the wind blows (x, z), the breaker ratio.
    pub fn gpu(
        &self,
        cfg: &SeaConfig,
        sea: &crate::sea::SeaState,
        cam_x: f64,
        cam_z: f64,
        t: f64,
    ) -> [Vec4; 4] {
        let ring = f64::from(RING);
        let (dx, dz) = self.centre.map_or((0.0, 0.0), |(x, z)| {
            // The centre of the window's middle block column.
            let c = (f64::from(x) + 0.5, f64::from(z) + 0.5);
            torus::delta2_f64((cam_x, cam_z), c)
        });
        let trusted = 0.5 * ring - cfg.shore_reach_m - 1.0;
        let w = sea.peak_omega;
        [
            Vec4::new(
                cam_x.rem_euclid(ring) as f32,
                cam_z.rem_euclid(ring) as f32,
                dx as f32,
                dz as f32,
            ),
            Vec4::new(
                if self.centre.is_some() { 1.0 } else { 0.0 },
                self.debug.shader(),
                trusted as f32,
                cfg.shore_reach_m as f32,
            ),
            Vec4::new(
                w as f32,
                (w * w / 9.81) as f32,
                if cfg.enabled {
                    sea.significant_height_m() as f32
                } else {
                    0.0
                },
                (w * t).rem_euclid(std::f64::consts::TAU * CREST_LOOP) as f32,
            ),
            Vec4::new(
                sea.wind_towards[0] as f32,
                sea.wind_towards[1] as f32,
                cfg.breaker_ratio as f32,
                0.0,
            ),
        ]
    }
}

/// Rebuilds the window on a thread when the camera moved away from its centre or columns
/// arrived, and uploads it when done.
#[allow(clippy::too_many_arguments)]
pub fn update_shore(
    mut shore: ResMut<Shore>,
    cfg: Res<SeaConfig>,
    cam: Res<crate::fly::FlyCam>,
    remote: Option<Res<crate::remote::Remote>>,
    terrain: Option<Res<crate::fly::SharedTerrain>>,
    climate: Option<Res<crate::sky::ClimateMaps>>,
    sea: Res<crate::sea::SeaState>,
    time: Res<Time<Real>>,
    mut images: ResMut<Assets<Image>>,
) {
    // The world's fetch: again when the wind turns or the climate changes.
    if let Some(rx) = &shore.world_building {
        let got = rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
        match got {
            Ok(world) => {
                shore.world_building = None;
                if let Some(mut image) = images.get_mut(&shore.fetch_world) {
                    let side = world.res as u32;
                    if image.width() != side {
                        image.resize(Extent3d {
                            width: side,
                            height: side,
                            depth_or_array_layers: 1,
                        });
                    }
                    image.data = Some(
                        world
                            .m
                            .iter()
                            .flat_map(|m| f16_bits(m / 1000.0).to_le_bytes())
                            .collect(),
                    );
                }
                shore.world = Arc::new(world);
                shore.world_version += 1;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => shore.world_building = None,
        }
    }
    if shore.world_building.is_none()
        && let Some(climate) = &climate
    {
        let water = climate.water_cells();
        let [x, z] = sea.wind_towards;
        let [wx, wz] = shore.world.towards;
        let turned = x * wx + z * wz < (1.0f64).to_radians().cos();
        if turned || shore.world_water.as_ref() != Some(&water) {
            let (tx, rx) = channel();
            shore.world_building = Some(Mutex::new(rx));
            shore.world_water = Some(water.clone());
            let towards = sea.wind_towards;
            std::thread::spawn(move || {
                let _ = tx.send(crate::fetch::world_fetch(water.0, &water.1, towards));
            });
        }
    }
    if let Some(rx) = &shore.building {
        let got = rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
        match got {
            Ok(built) => {
                shore.building = None;
                if let Some(data) = built.data
                    && let Some(mut image) = images.get_mut(&shore.texture)
                {
                    image.data = Some(data);
                }
                if let Some(data) = built.fetch
                    && let Some(mut image) = images.get_mut(&shore.fetch_window)
                {
                    image.data = Some(data);
                }
                shore.centre = Some(built.centre);
                shore.signature = built.signature;
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => shore.building = None,
        }
    }
    let now = time.elapsed_secs_f64();
    if now - shore.last_check < CHECK_S {
        return;
    }
    shore.last_check = now;
    let source = match (&remote, &terrain) {
        (Some(r), _) => Source::Remote(r.mirror.clone(), r.blocks.clone()),
        (None, Some(t)) => Source::Local(t.0.clone(), shore.local.clone()),
        _ => return,
    };
    let here = (
        torus::wrap(cam.pos.x.floor() as i32),
        torus::wrap(cam.pos.z.floor() as i32),
    );
    // Recentred on a coarse grid, so that small moves keep the window.
    let step = (cfg.shore_recentre_m as i32).max(CHUNK_SIZE);
    let snapped = (
        torus::wrap(here.0.div_euclid(step) * step + step / 2),
        torus::wrap(here.1.div_euclid(step) * step + step / 2),
    );
    let centre = match shore.centre {
        Some(c)
            if torus::delta(c.0, here.0).abs() < step && torus::delta(c.1, here.1).abs() < step =>
        {
            c
        }
        _ => snapped,
    };
    // The signature holds the centre, except a window without water (the same anywhere).
    let previous = shore.centre.map(|_| shore.signature);
    let reach = cfg.shore_reach_m as f32;
    let smoothing = cfg.depth_smoothing;
    let cap = cfg.wave_depth_cap_m as f32;
    let world = (shore.world.clone(), shore.world_version);
    let (tx, rx) = channel();
    shore.building = Some(Mutex::new(rx));
    std::thread::spawn(move || {
        let built =
            shore_pool().install(|| build(&source, centre, previous, reach, smoothing, cap, world));
        let _ = tx.send(built);
    });
}

/// Threads of the shore's computations: a few, so that a window (about 0.6 s of work)
/// leaves the other cores to the frame and the chunks.
const SHORE_THREADS: usize = 2;

fn shore_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(SHORE_THREADS)
            .thread_name(|k| format!("shore-{k}"))
            .build()
            .expect("shore threads")
    })
}

/// Signature of a window without water: nothing to draw, wherever it lies.
const DRY: u64 = 0x5348_4f52_4544_5259;

/// The window around `centre`; no data when what it depends on is that of `previous`.
fn build(
    source: &Source,
    centre: (i32, i32),
    previous: Option<u64>,
    reach: f32,
    smoothing: usize,
    cap: f32,
    world: (Arc<crate::fetch::WorldFetch>, u64),
) -> Built {
    let origin = (centre.0 - RING / 2, centre.1 - RING / 2);
    let (depth, signature) = gather(source, origin, reach);
    // Built again when the world's fetch changed (the wind turned), unless there is no water.
    let signature = if signature == DRY {
        DRY
    } else {
        (signature ^ world.1).wrapping_mul(0x0100_0000_01b3)
    };
    if previous == Some(signature) {
        return Built {
            centre,
            signature,
            fetch: None,
            data: None,
        };
    }
    let t0 = std::time::Instant::now();
    let field = signed_distance(&depth, W, reach);
    let smooth = smoothed_depth(&depth, W, smoothing);
    let time = soften_time(&travel_time(&field, &smooth, W, reach, cap), &field, W);
    let level = water_level(source, origin, &field);
    let dry: Vec<bool> = depth.iter().map(|d| *d == Some(0)).collect();
    let fetch = crate::fetch::window_fetch(&dry, W, origin, &world.0);
    let mut fetch_data = vec![0u8; W * W * 2];
    debug!("shore window around {centre:?} in {:?}", t0.elapsed());
    let mut data = vec![0u8; W * W * 8];
    for j in 0..W {
        for i in 0..W {
            let k = i + W * j;
            let t = texel(origin.0 + i as i32) + W * texel(origin.1 + j as i32);
            let held = if depth[k].is_some() { smooth[k] } else { -1.0 };
            let lv = if level[k] < NO_LEVEL {
                level[k].rem_euclid(LEVEL_LOOP)
            } else {
                NO_LEVEL
            };
            let v = [field[k], held, lv, time[k]];
            fetch_data[2 * t..2 * t + 2]
                .copy_from_slice(&f16_bits(fetch[k] / 1000.0).to_le_bytes());
            for (c, x) in v.iter().enumerate() {
                data[8 * t + 2 * c..8 * t + 2 * c + 2].copy_from_slice(&f16_bits(*x).to_le_bytes());
            }
        }
    }
    Built {
        centre,
        signature,
        fetch: Some(fetch_data),
        data: Some(data),
    }
}

/// Texel of a block coordinate (any, wrapped or not: `RING` divides `WORLD_SIZE`).
fn texel(x: i32) -> usize {
    x.rem_euclid(RING) as usize
}

/// Depths of the window whose lower corner is block `origin` (`None`: column not held),
/// row by row, and a signature of what the shore drawn from them depends on: the columns
/// holding water (and their versions), and which columns are held within `reach` of them.
/// A dry column arriving far from any water changes nothing ([`DRY`] without water).
fn gather(source: &Source, origin: (i32, i32), reach: f32) -> (Vec<Option<u8>>, u64) {
    let mut depth = vec![None; W * W];
    let n = CHUNK_SIZE;
    let c0 = (origin.0.div_euclid(n), origin.1.div_euclid(n));
    let c1 = (
        (origin.0 + RING - 1).div_euclid(n),
        (origin.1 + RING - 1).div_euclid(n),
    );
    let (nx, nz) = ((c1.0 - c0.0 + 1) as usize, (c1.1 - c0.1 + 1) as usize);
    // Each column of the window: held or not, with water or not, and its version.
    let mut held: Vec<Option<(bool, u64)>> = vec![None; nx * nz];
    let slot = |cx: i32, cz: i32| (cx - c0.0) as usize + nx * (cz - c0.1) as usize;
    let mut put = |cx: i32, cz: i32, at: &dyn Fn(usize, usize) -> u8| {
        for lz in 0..n {
            let j = cz * n + lz - origin.1;
            if !(0..RING).contains(&j) {
                continue;
            }
            for lx in 0..n {
                let i = cx * n + lx - origin.0;
                if (0..RING).contains(&i) {
                    depth[i as usize + W * j as usize] = Some(at(lx as usize, lz as usize));
                }
            }
        }
    };
    match source {
        Source::Remote(mirror, _) => {
            let m = mirror.lock().unwrap_or_else(|e| e.into_inner());
            for cz in c0.1..=c1.1 {
                for cx in c0.0..=c1.0 {
                    if let Some(col) = m.get(cx, cz) {
                        let d = &col.tint.water_depth;
                        let wet = d.iter().any(|&v| v > 0);
                        held[slot(cx, cz)] = Some((wet, col.version.wrapping_mul(2) | 1));
                        put(cx, cz, &|x, z| d[x + 32 * z]);
                    } else if let Some(far) = m.get_far(cx, cz) {
                        let t = &far.tint;
                        let (c, side) = (
                            usize::from(t.cell),
                            nascio_chunk::lod::CoarseTint::side(t.cell),
                        );
                        let wet = t.water_depth.iter().any(|&v| v > 0);
                        let version = far.version.wrapping_mul(2) | u64::from(far.cell) << 56;
                        held[slot(cx, cz)] = Some((wet, version));
                        put(cx, cz, &|x, z| t.water_depth[x / c + side * (z / c)]);
                    }
                }
            }
        }
        Source::Local(terrain, cache) => {
            let wanted: Vec<(i32, i32)> = (c0.1..=c1.1)
                .flat_map(|cz| (c0.0..=c1.0).map(move |cx| (cx, cz)))
                .collect();
            let key = |(cx, cz): (i32, i32)| {
                (
                    cx.rem_euclid(CHUNKS_PER_AXIS),
                    cz.rem_euclid(CHUNKS_PER_AXIS),
                )
            };
            let missing: Vec<(i32, i32)> = {
                let c = cache.lock().unwrap_or_else(|e| e.into_inner());
                wanted
                    .iter()
                    .map(|&k| key(k))
                    .filter(|k| !c.contains_key(k))
                    .collect()
            };
            let made: Vec<((i32, i32), Depths)> = missing
                .par_iter()
                .map(|&k| (k, Arc::new(local_depths(terrain, k))))
                .collect();
            let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
            c.extend(made);
            // Forget the columns far from the window.
            let mid = key(((c0.0 + c1.0) / 2, (c0.1 + c1.1) / 2));
            let keep = RING / n + 8;
            c.retain(|k, _| {
                torus::delta_chunks(k.0, mid.0).abs() <= keep
                    && torus::delta_chunks(k.1, mid.1).abs() <= keep
            });
            for &(cx, cz) in &wanted {
                let d = &c[&key((cx, cz))];
                // The local world never changes under the window (edits are ignored).
                held[slot(cx, cz)] = Some((d.iter().any(|&v| v > 0), 1));
                put(cx, cz, &|x, z| d[x + 32 * z]);
            }
        }
    }
    (depth, window_signature(&held, nx, nz, c0, reach))
}

/// Signature of a window's columns (`held`: `nx × nz`, row by row from column `c0`): [`DRY`]
/// without water; else its corner, the columns with water and their versions, and the
/// columns held within `reach` of one (the distances to the shore reach no farther).
fn window_signature(
    held: &[Option<(bool, u64)>],
    nx: usize,
    nz: usize,
    c0: (i32, i32),
    reach: f32,
) -> u64 {
    let wet = |k: usize| matches!(held[k], Some((true, _)));
    if !(0..nx * nz).any(wet) {
        return DRY;
    }
    let r = (reach / CHUNK_SIZE as f32).ceil() as usize + 1;
    // Columns within `r` columns of water: a dilation of the wet ones along x, then z.
    let mut along_x = vec![false; nx * nz];
    for j in 0..nz {
        for i in 0..nx {
            along_x[i + nx * j] =
                (i.saturating_sub(r)..=(i + r).min(nx - 1)).any(|a| wet(a + nx * j));
        }
    }
    let mut signature = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |v: u64| signature = (signature ^ v).wrapping_mul(0x0100_0000_01b3);
    mix((c0.0 as u32 as u64) << 32 | c0.1 as u32 as u64);
    for j in 0..nz {
        for i in 0..nx {
            let k = i + nx * j;
            let near = (j.saturating_sub(r)..=(j + r).min(nz - 1)).any(|b| along_x[i + nx * b]);
            match held[k] {
                Some((true, version)) => {
                    mix(k as u64);
                    mix(version);
                }
                Some((false, _)) if near => mix(k as u64),
                _ => {}
            }
        }
    }
    signature
}

/// Water depths of chunk column `key` of the local world, as `ColumnSet::water_depths`
/// computes them (block centres, top block from the height).
fn local_depths(terrain: &Terrain, key: (i32, i32)) -> [u8; 1024] {
    let (ox, oz) = (key.0 * CHUNK_SIZE, key.1 * CHUNK_SIZE);
    std::array::from_fn(|k| {
        let x = f64::from(ox + (k % 32) as i32) + 0.5;
        let z = f64::from(oz + (k / 32) as i32) + 0.5;
        let top = terrain.height(x, z).floor() as i32;
        (terrain.water_top(x, z) - 1 - top).clamp(0, 255) as u8
    })
}

/// Signed distance to the shore of each cell of a `w × w` grid of depths (`None`: not
/// held), m, clamped to `±reach`: positive over water (depth > 0), negative on land, the
/// shore on the faces between them. Cells not held are neither water nor land: `reach`.
pub fn signed_distance(depth: &[Option<u8>], w: usize, reach: f32) -> Vec<f32> {
    let dry: Vec<bool> = depth.iter().map(|d| *d == Some(0)).collect();
    let wet: Vec<bool> = depth
        .iter()
        .map(|d| matches!(d, Some(v) if *v > 0))
        .collect();
    let to_dry = distance_sq(&dry, w);
    let to_wet = distance_sq(&wet, w);
    (0..w * w)
        .map(|k| {
            if wet[k] {
                (to_dry[k].sqrt() - 0.5).min(reach)
            } else if dry[k] {
                -(to_wet[k].sqrt() - 0.5).min(reach)
            } else {
                reach
            }
        })
        .collect()
}

/// Depth of each cell of a `w × w` grid, averaged over a square of about `2 r + 1` cells
/// (two box blurs per axis) among the cells held, land counting as 0: the 1 m steps of the
/// sea floor become a slope, and the depth falls to 0 at the shore. Deep where nothing is
/// held around.
pub fn smoothed_depth(depth: &[Option<u8>], w: usize, r: usize) -> Vec<f32> {
    let v: Vec<f32> = depth.iter().map(|d| d.map_or(0.0, f32::from)).collect();
    let held: Vec<bool> = depth.iter().map(Option::is_some).collect();
    blur_held(&v, &held, w, r, f32::from(UNKNOWN))
}

/// Smoothing radii of the travel time (blocks) and the distances to the shore (m) where each
/// is used alone; linear in between.
const SOFTEN: [(usize, f32); 3] = [(3, 12.0), (12, 48.0), (36, 144.0)];

/// The travel time smoothed over a width that grows with the distance to the shore: where
/// two fronts from two stretches of shore meet, the crests turn on a corner and the waves'
/// direction jumps; smoothed, they bend. Little near the shore (the breaker line stays in
/// place), more offshore where the corners are wide.
pub fn soften_time(time: &[f32], dist: &[f32], w: usize) -> Vec<f32> {
    let reached: Vec<bool> = time.iter().map(|t| *t < NO_TIME).collect();
    let levels: Vec<Vec<f32>> = SOFTEN
        .iter()
        .map(|&(r, _)| blur_held(time, &reached, w, r, NO_TIME))
        .collect();
    (0..w * w)
        .map(|k| {
            if !reached[k] {
                return NO_TIME;
            }
            let d = dist[k];
            let i = SOFTEN
                .iter()
                .position(|&(_, at)| d < at)
                .unwrap_or(SOFTEN.len());
            if i == 0 {
                levels[0][k]
            } else if i == SOFTEN.len() {
                levels[i - 1][k]
            } else {
                let (a, b) = (SOFTEN[i - 1].1, SOFTEN[i].1);
                let f = (d - a) / (b - a);
                levels[i - 1][k] + (levels[i][k] - levels[i - 1][k]) * f
            }
        })
        .collect()
}

/// `values` averaged as [`smoothed_depth`] does, over the cells `held` only (`none` where
/// none is held around).
pub fn blur_held(values: &[f32], held: &[bool], w: usize, r: usize, none: f32) -> Vec<f32> {
    let mut v: Vec<f32> = values
        .iter()
        .zip(held)
        .map(|(v, h)| if *h { *v } else { 0.0 })
        .collect();
    let mut n: Vec<f32> = held.iter().map(|h| if *h { 1.0 } else { 0.0 }).collect();
    for _ in 0..2 {
        for buf in [&mut v, &mut n] {
            box_rows(buf, w, r);
            transpose(buf, w);
            box_rows(buf, w, r);
            transpose(buf, w);
        }
    }
    v.iter()
        .zip(&n)
        .map(|(v, n)| if *n > 1e-3 { v / n } else { none })
        .collect()
}

/// Sum over `2 r + 1` cells along each row (cut at the edges).
fn box_rows(buf: &mut [f32], w: usize, r: usize) {
    buf.par_chunks_mut(w).for_each(|row| {
        let mut prefix = Vec::with_capacity(w + 1);
        prefix.push(0.0f64);
        for x in row.iter() {
            prefix.push(prefix[prefix.len() - 1] + f64::from(*x));
        }
        for (i, o) in row.iter_mut().enumerate() {
            let (a, b) = (i.saturating_sub(r), (i + r + 1).min(w));
            *o = (prefix[b] - prefix[a]) as f32;
        }
    });
}

fn transpose(buf: &mut [f32], w: usize) {
    let src = buf.to_vec();
    buf.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
        for (i, o) in row.iter_mut().enumerate() {
            *o = src[j + w * i];
        }
    });
}

/// The water level is sent modulo this, m (the shader knows the fragment's height: a half
/// float keeps 1/32 m below 64 m, whatever the altitude of a lake).
pub const LEVEL_LOOP: f32 = 64.0;
/// No water level near ([`water_level`]).
pub const NO_LEVEL: f32 = 1000.0;
/// How far inland the water level of the shore is spread, blocks (two box blurs: about
/// twice this).
const LEVEL_SPREAD: usize = 10;

/// The water's surface height (m) along the shore, spread over the land next to it (for the
/// swash on the beach: how high a face is above the water). Read on the water cells along
/// the shore only: in the columns held (highest fluid block), or the local world.
/// [`NO_LEVEL`] elsewhere.
fn water_level(source: &Source, origin: (i32, i32), dist: &[f32]) -> Vec<f32> {
    let cells: Vec<usize> = (0..W * W)
        .filter(|&k| dist[k] > 0.0 && dist[k] < 1.0)
        .collect();
    let block = |k: usize| (origin.0 + (k % W) as i32, origin.1 + (k / W) as i32);
    let found: Vec<Option<f32>> = match source {
        Source::Remote(mirror, blocks) => {
            let m = mirror.lock().unwrap_or_else(|e| e.into_inner());
            cells
                .iter()
                .map(|&k| {
                    let (x, z) = block(k);
                    let n = CHUNK_SIZE;
                    let col = m.get(x.div_euclid(n), z.div_euclid(n))?;
                    let (lx, lz) = (x.rem_euclid(n) as u8, z.rem_euclid(n) as u8);
                    col.chunks.iter().enumerate().rev().find_map(|(i, c)| {
                        (0..n as u8).rev().find_map(|ly| {
                            let id = c.get(nascio_core::coords::LocalPos {
                                x: lx,
                                y: ly,
                                z: lz,
                            });
                            (blocks.matter(id) == nascio_chunk::block::Matter::Fluid)
                                .then(|| ((col.cy_min + i as i32) * n + i32::from(ly) + 1) as f32)
                        })
                    })
                })
                .collect()
        }
        Source::Local(terrain, _) => cells
            .par_iter()
            .map(|&k| {
                let (x, z) = block(k);
                Some(terrain.water_top(f64::from(x) + 0.5, f64::from(z) + 0.5) as f32)
            })
            .collect(),
    };
    let mut v = vec![0.0f32; W * W];
    let mut held = vec![false; W * W];
    for (&k, l) in cells.iter().zip(found) {
        if let Some(l) = l {
            v[k] = l;
            held[k] = true;
        }
    }
    blur_held(&v, &held, W, LEVEL_SPREAD, NO_LEVEL)
}

/// Travel time not reached ([`travel_time`]), s.
pub const NO_TIME: f32 = 9999.0;

/// Time a shallow-water wave takes from the shore to each water cell of a `w × w` grid
/// within `reach` of it (`dist`: signed distance to the shore), s: the eikonal equation
/// `|∇τ| = 1 / c` with `c = √(g h)`, `h` the smoothed depth clamped to `[0.3, cap]`,
/// solved by first-order fast marching from the water cells along the shore (half a cell
/// from it). [`NO_TIME`] elsewhere.
pub fn travel_time(dist: &[f32], depth: &[f32], w: usize, reach: f32, cap: f32) -> Vec<f32> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    const G: f32 = 9.81;
    let n = w * w;
    let open = |k: usize| dist[k] > 0.0 && dist[k] <= reach;
    let slowness = |k: usize| 1.0 / (G * depth[k].clamp(0.3, cap.max(0.3))).sqrt();
    let mut t = vec![NO_TIME; n];
    let mut done = vec![false; n];
    let mut heap = BinaryHeap::new();
    // Positive floats order as their bits.
    let push = |heap: &mut BinaryHeap<_>, k: usize, v: f32| heap.push(Reverse((v.to_bits(), k)));
    let neighbours = |k: usize| {
        let (i, j) = (k % w, k / w);
        [
            (i > 0).then(|| k - 1),
            (i + 1 < w).then(|| k + 1),
            (j > 0).then(|| k - w),
            (j + 1 < w).then(|| k + w),
        ]
    };
    for k in 0..n {
        // Along the shore: half a cell from it.
        if open(k) && dist[k] < 1.0 {
            t[k] = dist[k] * slowness(k);
            push(&mut heap, k, t[k]);
        }
    }
    while let Some(Reverse((bits, k))) = heap.pop() {
        if done[k] || f32::from_bits(bits) > t[k] {
            continue;
        }
        done[k] = true;
        for m in neighbours(k).into_iter().flatten() {
            if done[m] || !open(m) {
                continue;
            }
            let at = |o: Option<usize>| o.filter(|&o| done[o]).map_or(f32::INFINITY, |o| t[o]);
            let (i, j) = (m % w, m / w);
            let a = at((i > 0).then(|| m - 1)).min(at((i + 1 < w).then(|| m + 1)));
            let b = at((j > 0).then(|| m - w)).min(at((j + 1 < w).then(|| m + w)));
            let f = slowness(m);
            let v = if (a - b).abs() < f {
                0.5 * (a + b + (2.0 * f * f - (a - b) * (a - b)).sqrt())
            } else {
                a.min(b) + f
            };
            if v < t[m] {
                t[m] = v;
                push(&mut heap, m, v);
            }
        }
    }
    t
}

/// Squared Euclidean distance from each cell of a `w × w` grid to the nearest `source` cell
/// (∞ when there is none): columns, then rows (Felzenszwalb and Huttenlocher, 2012).
fn distance_sq(source: &[bool], w: usize) -> Vec<f32> {
    let mut cols = vec![0.0f32; w * w];
    // Column pass, stored transposed (column i is row i of `cols`).
    cols.par_chunks_mut(w).enumerate().for_each(|(i, out)| {
        let f: Vec<f32> = (0..w)
            .map(|j| {
                if source[i + w * j] {
                    0.0
                } else {
                    f32::INFINITY
                }
            })
            .collect();
        edt_1d(&f, out);
    });
    let mut d = vec![0.0f32; w * w];
    d.par_chunks_mut(w).enumerate().for_each(|(j, out)| {
        let f: Vec<f32> = (0..w).map(|i| cols[j + w * i]).collect();
        edt_1d(&f, out);
    });
    d
}

/// One-dimensional squared distance transform of `f` (lower envelope of parabolas).
fn edt_1d(f: &[f32], out: &mut [f32]) {
    let n = f.len();
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f32; n + 1];
    let mut k: isize = -1;
    for q in 0..n {
        if f[q].is_infinite() {
            continue;
        }
        loop {
            if k < 0 {
                k = 0;
                v[0] = q;
                z[0] = f32::NEG_INFINITY;
                z[1] = f32::INFINITY;
                break;
            }
            let p = v[k as usize];
            let (qf, pf) = (q as f32, p as f32);
            let s = ((f[q] + qf * qf) - (f[p] + pf * pf)) / (2.0 * (qf - pf));
            if s <= z[k as usize] {
                k -= 1;
                continue;
            }
            k += 1;
            v[k as usize] = q;
            z[k as usize] = s;
            z[k as usize + 1] = f32::INFINITY;
            break;
        }
    }
    if k < 0 {
        out.fill(f32::INFINITY);
        return;
    }
    let mut k = 0usize;
    for (q, o) in out.iter_mut().enumerate() {
        let qf = q as f32;
        while z[k + 1] < qf {
            k += 1;
        }
        let p = v[k];
        let d = qf - p as f32;
        *o = d * d + f[p];
    }
}

/// IEEE half-precision bits of `v` (round to nearest; tiny values to zero, large ones to
/// the largest half).
fn f16_bits(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let a = v.abs();
    if a < 6.2e-5 {
        return sign;
    }
    if a >= 65504.0 {
        return sign | 0x7bff;
    }
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let mant = b & 0x7f_ffff;
    // 13 bits dropped, rounded to nearest (a carry into the exponent is right).
    let h = ((exp as u32) << 10) + (mant >> 13) + ((mant >> 12) & 1);
    sign | h.min(0x7bff) as u16
}

/// The debug view, for the F3 panel.
pub fn shore_ui(ui: &mut bevy_egui::egui::Ui, shore: &mut Shore) {
    use bevy_egui::egui;
    let mut debug = shore.debug;
    egui::ComboBox::from_label("rivage (débogage)")
        .selected_text(debug.label())
        .show_ui(ui, |ui| {
            for d in ShoreDebug::ALL {
                ui.selectable_value(&mut debug, d, d.label());
            }
        });
    if debug != shore.debug {
        shore.debug = debug;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nascio_core::consts::WORLD_SIZE;

    #[test]
    fn ring_divides_the_world() {
        assert_eq!(WORLD_SIZE % RING, 0);
        // Neighbouring columns across the seam are neighbouring texels.
        assert_eq!((texel(WORLD_SIZE - 1) + 1) % W, texel(0));
        assert_eq!(texel(-1), texel(WORLD_SIZE - 1));
    }

    /// The exact distances against a brute-force search.
    #[test]
    fn distances_are_exact() {
        let w = 40;
        let source: Vec<bool> = (0..w * w)
            .map(|k| (k * 7919 + k / w * 31) % 97 == 0)
            .collect();
        let d = distance_sq(&source, w);
        for k in 0..w * w {
            let (i, j) = ((k % w) as f32, (k / w) as f32);
            let best = (0..w * w)
                .filter(|&s| source[s])
                .map(|s| {
                    let (x, y) = ((s % w) as f32 - i, (s / w) as f32 - j);
                    x * x + y * y
                })
                .fold(f32::INFINITY, f32::min);
            assert_eq!(d[k], best, "cell {k}");
        }
        assert!(
            distance_sq(&vec![false; 16], 4)
                .iter()
                .all(|v| v.is_infinite())
        );
    }

    /// A straight shore: half a block either side of it, then one more per block; the zero
    /// halfway between the last dry column and the first wet one.
    #[test]
    fn signed_distance_of_a_straight_shore() {
        let w = 16;
        let depth: Vec<Option<u8>> = (0..w * w)
            .map(|k| Some(if k % w < 6 { 0 } else { 3 }))
            .collect();
        let sd = signed_distance(&depth, w, 8.0);
        let row: Vec<f32> = (0..w).map(|i| sd[i + w * 5]).collect();
        assert_eq!(row[5], -0.5);
        assert_eq!(row[6], 0.5);
        assert_eq!(row[9], 3.5);
        assert_eq!(row[0], -5.5);
        assert_eq!(row[15], 8.0, "clamped to the reach");
    }

    /// Only water and the columns held near it make a window's signature: a dry column far
    /// from the water arriving changes nothing, nor does a window without water moving.
    #[test]
    fn the_signature_follows_the_water_only() {
        let (nx, nz) = (30, 30);
        let reach = 64.0; // 3 columns with the margin
        let dry = |n: usize| vec![Some((false, 1u64)); n];
        let mut held: Vec<Option<(bool, u64)>> = vec![None; nx * nz];
        assert_eq!(window_signature(&held, nx, nz, (0, 0), reach), DRY);
        assert_eq!(window_signature(&dry(nx * nz), nx, nz, (7, 9), reach), DRY);
        held[5 + nx * 5] = Some((true, 1));
        let base = window_signature(&held, nx, nz, (0, 0), reach);
        assert_ne!(base, DRY);
        // A dry column arrives far from the water: same signature.
        held[25 + nx * 25] = Some((false, 1));
        assert_eq!(window_signature(&held, nx, nz, (0, 0), reach), base);
        // Next to it: another.
        held[7 + nx * 5] = Some((false, 1));
        let near = window_signature(&held, nx, nz, (0, 0), reach);
        assert_ne!(near, base);
        // The water column changes, or the window moves: another.
        held[5 + nx * 5] = Some((true, 3));
        assert_ne!(window_signature(&held, nx, nz, (0, 0), reach), near);
        held[5 + nx * 5] = Some((true, 1));
        assert_ne!(window_signature(&held, nx, nz, (1, 0), reach), near);
    }

    #[test]
    fn columns_not_held_are_neither() {
        let w = 8;
        let mut depth = vec![Some(5u8); w * w];
        depth[0] = None;
        let sd = signed_distance(&depth, w, 10.0);
        assert!(sd.iter().all(|&d| d == 10.0), "no shore: water everywhere");
    }

    #[test]
    fn smoothing_turns_steps_into_a_slope() {
        let w = 40;
        // Land up to x = 9, then a floor stepping down 1 m every 8 columns.
        let depth: Vec<Option<u8>> = (0..w * w)
            .map(|k| {
                let x = k % w;
                Some(if x < 10 { 0 } else { (1 + (x - 10) / 8) as u8 })
            })
            .collect();
        let s = smoothed_depth(&depth, w, 3);
        let row: Vec<f32> = (0..w).map(|i| s[i + w * 20]).collect();
        // Two blurs of radius 3 reach 6 cells.
        for i in 4..34 {
            assert!(row[i + 1] >= row[i] - 1e-4, "monotonic at {i}: {row:?}");
            assert!(row[i + 1] - row[i] < 0.5, "no step at {i}: {row:?}");
        }
        assert!(row[0] < 1e-6, "land far from the water stays 0");
        let none = smoothed_depth(&vec![None; 16], 4, 1);
        assert!(none.iter().all(|&d| d == f32::from(UNKNOWN)));
    }

    /// Over a flat floor, the travel time is the distance over the speed, round corners
    /// included (within the few percent of first-order fast marching).
    #[test]
    fn travel_time_over_a_flat_floor() {
        let w = 60;
        // Land: a square block in the middle.
        let depth: Vec<Option<u8>> = (0..w * w)
            .map(|k| {
                let (i, j) = (k % w, k / w);
                Some(if (25..35).contains(&i) && (25..35).contains(&j) {
                    0
                } else {
                    4
                })
            })
            .collect();
        let dist = signed_distance(&depth, w, 100.0);
        let h = vec![4.0f32; w * w];
        let t = travel_time(&dist, &h, w, 100.0, 20.0);
        let c = (9.81f32 * 4.0).sqrt();
        for k in 0..w * w {
            if dist[k] > 0.0 {
                let expected = dist[k] / c;
                assert!(
                    (t[k] - expected).abs() <= 0.08 * expected + 0.05,
                    "cell {k}: {} against {expected}",
                    t[k]
                );
            } else {
                assert_eq!(t[k], NO_TIME);
            }
        }
    }

    /// Slower over the shallows: farther from the shore in time than in metres.
    #[test]
    fn travel_time_slows_in_shallows() {
        let w = 40;
        let depth: Vec<Option<u8>> = (0..w * w)
            .map(|k| Some(if k % w < 2 { 0 } else { 3 }))
            .collect();
        let dist = signed_distance(&depth, w, 100.0);
        let shallow = travel_time(&dist, &vec![1.0; w * w], w, 100.0, 20.0);
        let deep = travel_time(&dist, &vec![9.0; w * w], w, 100.0, 20.0);
        let k = 30 + w * 20;
        assert!((shallow[k] / deep[k] - 3.0).abs() < 0.01);
        // Beyond the reach: not reached.
        assert_eq!(
            travel_time(&dist, &vec![1.0; w * w], w, 10.0, 20.0)[k],
            NO_TIME
        );
    }

    /// Two fronts meeting on a corner: smoothed, the time keeps its value along a straight
    /// shore and loses its corner.
    #[test]
    fn softened_time_rounds_corners() {
        let w = 120;
        // Land: the quarter x < 20, z < 20 (a concave bay corner seen from the water).
        let depth: Vec<Option<u8>> = (0..w * w)
            .map(|k| {
                let (i, j) = (k % w, k / w);
                Some(if i < 20 || j < 20 { 0 } else { 4 })
            })
            .collect();
        let dist = signed_distance(&depth, w, 200.0);
        let t = travel_time(&dist, &vec![4.0; w * w], w, 200.0, 20.0);
        let s = soften_time(&t, &dist, w);
        // Along the diagonal the raw time has a corner (min of two planes); across it, the
        // second difference shrinks once smoothed.
        let k = |i: usize, j: usize| i + w * j;
        let corner = |f: &[f32]| f[k(69, 71)] + f[k(71, 69)] - 2.0 * f[k(70, 70)];
        assert!(
            corner(&s).abs() < 0.5 * corner(&t).abs(),
            "{} {}",
            corner(&s),
            corner(&t)
        );
        // Far from the corner, on a straight front, nearly unchanged.
        assert!((s[k(100, 25)] - t[k(100, 25)]).abs() < 0.02);
        assert_eq!(s[k(5, 5)], NO_TIME);
    }

    #[test]
    fn half_floats() {
        // From the half's own bit patterns.
        assert_eq!(f16_bits(0.0), 0);
        assert_eq!(f16_bits(1.0), 0x3c00);
        assert_eq!(f16_bits(-2.0), 0xc000);
        assert_eq!(f16_bits(0.5), 0x3800);
        assert_eq!(f16_bits(255.0), 0x5bf8);
        assert_eq!(f16_bits(-64.0), 0xd400);
        assert_eq!(f16_bits(1e9), 0x7bff);
        // 3.5 = 1.75 · 2¹.
        assert_eq!(f16_bits(3.5), 0x4300);
    }

    #[test]
    fn shader_matches() {
        let src = include_str!("curvature.wesl");
        assert!(src.contains(&format!("const SHORE_RING: f32 = {RING}.0;")));
        assert!(src.contains(&format!("const CREST_LOOP: f32 = {CREST_LOOP:.1};")));
        assert!(src.contains(&format!("const LEVEL_LOOP: f32 = {LEVEL_LOOP:.1};")));
    }

    #[test]
    fn debug_names() {
        for d in ShoreDebug::ALL {
            let name = format!("{d:?}").to_lowercase();
            assert_eq!(ShoreDebug::parse(&name), Some(d));
        }
    }
}
