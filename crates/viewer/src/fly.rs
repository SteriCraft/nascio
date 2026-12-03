//! Free-flight 3D mode (spec §7): camera, chunk streaming, lighting and HUD.
//!
//! **Camera-relative rendering.** The camera position is a `WorldPos` (f64, wrapped). Bevy only
//! sees a *render origin*: an integer block position near the camera, re-centred every
//! [`REBASE_DISTANCE`] m. Every anchored entity (chunks, horizon) is placed at the torus
//! `delta` from that origin, so coordinates given to the GPU stay small and the seam is
//! handled by the same `delta` as everything else.
//!
//! **Streaming.** Chunk columns within the view distance are generated and meshed on a
//! dedicated rayon pool, nearest first, then turned into Bevy meshes on the main thread.
//!
//! **Regions.** Beyond `region_from_m`, the columns are drawn by regions of
//! [`REGION`] × [`REGION`] columns: one merged mesh per material instead of one per chunk
//! (`nascio_chunk::packed::merge`), so that the far view costs a few thousand entities
//! instead of tens of thousands. A region is merged once its columns are all meshed and
//! within its ring; a change of one of its columns (an edit, a level of detail, the
//! server's level) merges it again, the old mesh shown meanwhile. A region leaving the ring
//! has its columns meshed on their own again, kept hidden until they all are.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::NoAutoAabb;
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use bevy_egui::{EguiContexts, egui};
use nascio_chunk::lod::{CoarseTint, MeshDetail, mesh_chunk_detail};
use nascio_core::ahead::{Ahead, Steer};
use nascio_core::astro::AstroConfig;
use nascio_core::consts::{CHUNK_SIZE, CHUNKS_PER_AXIS};
use nascio_core::coords::{BlockPos, ChunkPos, WorldPos};
use nascio_core::geo::{latitude, longitude};
use nascio_core::time::GameClock;
use nascio_core::torus::{delta, delta_chunks, delta_f64};
use nascio_voxel::mesh::MeshData;
use nascio_voxel::{ChunkMesh, ColumnSet, DeltaStore, FoliageMode, Terrain};

use crate::remote::Remote;

use crate::curvature::{self, CurvedMaterial};
use crate::perf::FrameStats;

/// Distance from the render origin beyond which it is moved to the camera.
pub const REBASE_DISTANCE: f64 = 1_024.0;
/// Speed range of the camera, m/s.
pub const SPEED_MIN: f64 = 5.0;
pub const SPEED_MAX: f64 = 2_000.0;
/// View distance range, m.
pub const VIEW_MIN: f32 = 128.0;
pub const VIEW_MAX: f32 = 4_096.0;
/// Camera never goes closer to the ground than this.
const GROUND_CLEARANCE: f64 = 1.7;

/// User-facing settings of the 3D mode.
#[derive(Resource, Clone, Debug)]
pub struct FlySettings {
    pub view_distance_m: f32,
    /// Local solar hour forced for lighting (`--hour`, local world only: connected, the
    /// server's time rules); `None` follows real time (spec §2.3).
    pub fixed_hour: Option<f64>,
    /// Day of the year forced for the sky and the seasons (`--day`, local world only); `None`
    /// follows real time.
    pub fixed_day: Option<f64>,
    /// Sun shadows near the camera.
    pub shadows: bool,
    /// Dim night light so the relief stays readable (dev viewer).
    pub night_floor: bool,
    pub horizon: bool,
    /// Resolution of the horizon ("Qualité de l'horizon").
    pub horizon_quality: crate::horizon::HorizonQuality,
    /// "Qualité des nuages" ([`crate::volumetric::CloudQuality`]).
    pub cloud_quality: crate::volumetric::CloudQuality,
    /// Display curvature radius `R_vis`, m (`None`: flat). Render only.
    pub curvature_radius_m: Option<f64>,
    /// Faintest star shown (visual magnitude).
    pub star_mag_limit: f64,
    /// Anti-aliasing of the 3D view ([`apply_anti_aliasing`]).
    pub anti_aliasing: crate::settings::AntiAliasing,
    /// Vertical sync of the window (`--no-vsync` turns it off at start).
    pub vsync: bool,
    /// Borderless fullscreen.
    pub fullscreen: bool,
    /// Weather cloud cover forced everywhere (`--clouds`, captures); `None` follows the climate.
    pub fixed_clouds: Option<f64>,
    /// Precipitation forced everywhere (`--rain`, `--snow`, captures): mm/day and snow share;
    /// `None` follows the weather.
    pub fixed_precip: Option<(f64, f64)>,
    /// Rain and snow drawn around the camera ("Précipitations"); the dimmed light, the
    /// shorter view and the wet ground stay.
    pub precipitation: bool,
    /// Radius of the cut-out foliage, chunk columns ("Distance de transparence", or
    /// `[render] foliage_cutout_chunks`); negative: no transparency, all foliage opaque.
    pub foliage_cutout_chunks: i32,
    /// Shadows of the cut-out foliage cut out by its texture too; off, they are solid (no
    /// fragment shader in the shadow pass).
    pub alpha_shadows: bool,
    /// Distance of the shadows from the camera ("Distance des ombres"): the end of the last
    /// cascade; nothing casts or receives a shadow beyond it, m.
    pub shadow_distance_m: f32,
    /// Smallest distances of the levels of detail (`[render] lod_distances_m`), m.
    pub lod_distances_m: [f32; 2],
    /// Fractions of the view distance where they start at the latest
    /// (`[render] lod_view_fractions`).
    pub lod_view_fractions: [f32; 2],
    /// Distance of the cells of 8 blocks, local flight only (`[render] lod_cell8_m`), m.
    pub lod_cell8_m: f32,
    /// Loading order ahead of the camera (`[render.ahead]`).
    pub ahead: nascio_core::ahead::Ahead,
    /// Distance beyond which chunks are drawn by merged regions (`[render] region_from_m`),
    /// m; 0: never.
    pub region_from_m: f32,
}

/// The loading veil goes once the columns within this distance are shown (all of them with a
/// shorter view), m (author's decision, 2026-11-30).
pub const NEAR_LOADED_M: f32 = 512.0;

/// Range of the shadow distance, m (the default is the largest; at most 1 024 m: author's
/// decision, 2026-11-30).
pub const SHADOW_MIN: f32 = 128.0;
pub const SHADOW_MAX: f32 = 1_024.0;

/// The sun's shadow cascades for a shadow distance (three cascades; the first one a tenth of
/// the distance).
pub fn shadow_cascades(distance_m: f32) -> bevy::light::CascadeShadowConfig {
    let d = distance_m.clamp(SHADOW_MIN, SHADOW_MAX);
    bevy::light::CascadeShadowConfigBuilder {
        num_cascades: 3,
        minimum_distance: 0.1,
        first_cascade_far_bound: d / 10.0,
        maximum_distance: d,
        overlap_proportion: 0.2,
    }
    .build()
}

impl Default for FlySettings {
    fn default() -> Self {
        Self {
            view_distance_m: VIEW_MAX,
            fixed_hour: None,
            fixed_day: None,
            shadows: true,
            night_floor: true,
            horizon: true,
            horizon_quality: crate::horizon::HorizonQuality::default(),
            cloud_quality: crate::volumetric::CloudQuality::default(),
            anti_aliasing: crate::settings::AntiAliasing::default(),
            curvature_radius_m: crate::curvature::RenderConfig::default().radius(),
            star_mag_limit: crate::stars::DEFAULT_LIMIT,
            vsync: true,
            fullscreen: false,
            fixed_clouds: None,
            fixed_precip: None,
            precipitation: true,
            foliage_cutout_chunks: crate::curvature::DEFAULT_FOLIAGE_CUTOUT_CHUNKS,
            alpha_shadows: true,
            shadow_distance_m: SHADOW_MAX,
            lod_distances_m: crate::curvature::DEFAULT_LOD_DISTANCES_M,
            lod_view_fractions: crate::curvature::DEFAULT_LOD_VIEW_FRACTIONS,
            lod_cell8_m: crate::curvature::DEFAULT_LOD_CELL8_M,
            ahead: nascio_core::ahead::Ahead::default(),
            region_from_m: crate::curvature::DEFAULT_REGION_FROM_M,
        }
    }
}

/// The free camera.
#[derive(Resource, Clone, Debug)]
pub struct FlyCam {
    pub pos: WorldPos,
    /// Heading from north (−z) towards east (+x), radians.
    pub yaw: f64,
    /// Up positive, radians.
    pub pitch: f64,
    /// m/s.
    pub speed: f64,
    /// Set by scripted motion (benchmark): user input is ignored.
    pub scripted: bool,
}

impl FlyCam {
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(-self.yaw as f32) * Quat::from_rotation_x(self.pitch as f32)
    }

    pub fn forward(&self) -> [f64; 3] {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        [sy * cp, sp, -cy * cp]
    }
}

/// Integer world position Bevy's coordinates are relative to.
#[derive(Resource, Clone, Copy, Debug)]
pub struct RenderOrigin(pub BlockPos);

impl RenderOrigin {
    /// Bevy translation of an integer world position.
    pub fn translation(&self, x: i32, y: i32, z: i32) -> Vec3 {
        Vec3::new(
            delta(self.0.x, x) as f32,
            (y - self.0.y) as f32,
            delta(self.0.z, z) as f32,
        )
    }
}

/// An entity placed at an integer world position (kept relative to the render origin).
#[derive(Component, Clone, Copy, Debug)]
pub struct Anchor {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// The terrain shared with worker threads.
#[derive(Resource, Clone)]
pub struct SharedTerrain(pub Arc<Terrain>);

/// World data needed by the HUD and lighting.
#[derive(Resource, Clone)]
pub struct WorldInfo {
    pub astro: AstroConfig,
    pub clock: GameClock,
    /// The local world's seed (`None` connected: the server does not give it).
    pub seed: Option<String>,
    /// Lapse rate of the world's climate, °C per m (snow line in the shader, HUD weather).
    pub lapse_rate_c_per_m: f64,
    /// Pressure profile and air above the ground (HUD weather).
    pub atmosphere: nascio_core::AtmosphereConfig,
    /// Underground temperature (HUD below ground, local world only).
    pub geotherm: nascio_core::GeothermConfig,
    /// Connected: the game time as the server runs it (`None`: the local clock).
    pub server_time: Option<Arc<nascio_client::ServerTime>>,
}

impl WorldInfo {
    /// Before the connection: default settings, replaced by the server's `WorldSky`.
    pub fn unknown() -> Self {
        Self {
            astro: AstroConfig::default(),
            clock: GameClock::default(),
            seed: None,
            lapse_rate_c_per_m: 0.0065,
            atmosphere: Default::default(),
            geotherm: Default::default(),
            server_time: None,
        }
    }

    /// The game time now: the server's when connected, else from the local clock.
    pub fn now(&self) -> nascio_core::GameTime {
        match &self.server_time {
            Some(t) => t.now(&self.clock),
            None => self.clock.now(),
        }
    }

    /// The settings of the server's world.
    pub fn from_sky(w: &nascio_protocol::sky::SkyWorld) -> Self {
        Self {
            astro: w.astro,
            clock: w.clock,
            seed: None,
            lapse_rate_c_per_m: w.lapse_rate_c_per_m,
            atmosphere: w.atmosphere,
            geotherm: Default::default(),
            server_time: None,
        }
    }
}

/// Materials shared by every chunk.
#[derive(Resource)]
pub struct TerrainMaterials {
    pub opaque: Handle<CurvedMaterial>,
    /// Foliage: alpha mask, cut out by its texture's alpha (shadows included).
    pub foliage: Handle<CurvedMaterial>,
    pub water: Handle<CurvedMaterial>,
}

#[derive(Component)]
pub struct FlyCamera;

#[derive(Component)]
pub struct Sun;

/// Whether the mouse is over the UI (input goes to egui, not to the camera), and whether a
/// text field of the F3 panel has the keyboard (the camera keys wait).
#[derive(Resource, Default)]
pub struct UiCapture(pub bool, pub bool);

// ---------------------------------------------------------------------------------------------
// Streaming

/// Worker threads shared by chunk and horizon generation.
#[derive(Resource, Clone)]
pub struct Workers {
    pub pool: Arc<rayon::ThreadPool>,
    pub threads: usize,
}

impl Workers {
    pub fn new() -> Self {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        // Leave room for Bevy's main, render and compute threads.
        let threads = (cores / 2).max(1);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("terrain-worker-{i}"))
            .build()
            .expect("terrain worker pool");
        Self {
            pool: Arc::new(pool),
            threads,
        }
    }
}

/// The world's modifications (god mode), shared with the workers. The store locks each
/// region on its own; readers get chunk snapshots, so an edit copies at most one chunk.
#[derive(Resource, Clone)]
pub struct SharedDeltas(pub Arc<DeltaStore>);

impl SharedDeltas {
    pub fn snapshot(&self) -> Arc<DeltaStore> {
        self.0.clone()
    }
}

/// Columns of a region along x and along z. It divides [`CHUNKS_PER_AXIS`]: no region
/// crosses the seam.
pub const REGION: i32 = 5;
const _: () = assert!(CHUNKS_PER_AXIS % REGION == 0);

/// The region of column `key` (wrapped).
fn region_of(key: (i32, i32)) -> (i32, i32) {
    (key.0.div_euclid(REGION), key.1.div_euclid(REGION))
}

/// The columns of region `r`.
fn region_columns(r: (i32, i32)) -> impl Iterator<Item = (i32, i32)> {
    (0..REGION * REGION).map(move |k| (r.0 * REGION + k % REGION, r.1 * REGION + k / REGION))
}

/// Meshes of a column, with how they were meshed: `(mode, far, meshes)`.
type ColumnMeshes = (MeshDetail, bool, Vec<(i32, ChunkMesh)>);

/// A region's merged meshes, the chunk layer of their origin, and each column's mode and
/// level as merged.
type Merged = (MeshWithBounds, i32, Vec<((i32, i32), MeshDetail, bool)>);

/// A mesh with the bounds of each material's part, when the worker computed them (decoding
/// every vertex of a merged region takes milliseconds).
struct MeshWithBounds {
    mesh: ChunkMesh,
    bounds: [Option<bevy::camera::primitives::Aabb>; 3],
}

impl MeshWithBounds {
    fn new(mesh: ChunkMesh) -> Self {
        let bounds = [&mesh.opaque, &mesh.foliage, &mesh.water].map(curvature::chunk_aabb);
        Self { mesh, bounds }
    }
}

/// A merged region from the workers.
struct RegionResult {
    region: (i32, i32),
    request: u64,
    /// `None`: a column could not be meshed.
    merged: Option<Merged>,
}

/// A region drawn as one merged mesh.
struct Region {
    entities: Vec<Entity>,
    quads: usize,
    shown: bool,
    /// Merge in flight (request number).
    building: Option<u64>,
    /// A column changed since the merge in flight, or since the last one: merge again.
    dirty: bool,
    /// Left its ring: its columns are meshed on their own again, the region goes once they
    /// all are.
    leaving: bool,
    /// Frames to wait before merging again after a failure.
    cooldown: u32,
}

struct ColumnResult {
    key: (i32, i32),
    /// Request number: only the latest request of a column is kept.
    request: u64,
    /// How it was meshed (foliage, level of detail).
    mode: MeshDetail,
    /// Meshed from a far column the server sent (its level is the server's).
    far: bool,
    /// `None`: not meshable yet (network mode: a neighbouring column is missing).
    meshes: Option<Vec<(i32, ChunkMesh)>>,
    /// A copy of the meshes, made by the worker when asked (the column's region may merge).
    kept: Option<Arc<Vec<(i32, ChunkMesh)>>>,
}

enum Slot {
    Pending(u64),
    Ready {
        entities: Vec<Entity>,
        quads: usize,
        shown: bool,
        /// How it is meshed (foliage cut out near the camera, coarse cells far away).
        mode: MeshDetail,
        /// Meshed from a far column: the server decides its level, the viewer does not.
        far: bool,
        /// Its meshes are in its region's merged mesh: no entities of its own.
        merged: bool,
        /// Meshed on its own again while its region still draws it: hidden until the region
        /// goes.
        held: bool,
        /// What the horizon (or the range) wants: shown unless held.
        wanted: bool,
        /// Its meshes, kept for its region's first merge.
        kept: Option<Arc<Vec<(i32, ChunkMesh)>>>,
        /// A new mesh is on its way (after an edit): replaces this one when it arrives.
        remesh: Option<u64>,
    },
}

/// Chunk column loader.
///
/// A ready column is *shown* only once the displayed horizon has a hole for it, and stays
/// until the horizon covers it again: chunks and horizon never overlap and never leave a gap.
#[derive(Resource)]
pub struct Streamer {
    tx: Sender<ColumnResult>,
    rx: Mutex<Receiver<ColumnResult>>,
    slots: HashMap<(i32, i32), Slot>,
    in_flight: usize,
    /// Column offsets within the view radius, in loading order: nearest first, ahead of the
    /// direction before the sides and behind (`nascio_core::ahead`).
    offsets: Vec<(i32, i32)>,
    radius: i32,
    /// The direction followed, its settings, and where the camera was at the last look at
    /// its motion (position, s).
    steer: Steer,
    ahead: Ahead,
    moved_from: Option<(WorldPos, f64)>,
    /// Camera chunk column.
    center: (i32, i32),
    /// Bumped whenever the set of ready columns in range changes.
    pub version: u64,
    /// Desired columns not ready yet (0 when everything in range is meshed).
    pub missing: usize,
    /// The same within [`NEAR_LOADED_M`] of the camera (the end of the loading veil).
    pub missing_near: usize,
    pub quads: usize,
    pub ready_columns: usize,
    requests: u64,
    /// Columns to mesh again (new neighbours, foliage mode to change).
    remesh: Vec<(i32, i32)>,
    /// Columns to mesh again after an edit: before every other job.
    urgent: Vec<(i32, i32)>,
    /// Jobs waiting for a worker, edits first.
    jobs: Arc<Mutex<Jobs>>,
    /// Radius of the cut-out foliage, columns (negative: none).
    cutout: i32,
    /// Distances of the levels of detail (cells of 2, 4 and 8), m (0: level off).
    lod: [f32; 3],
    /// Regions drawn as merged meshes.
    regions: HashMap<(i32, i32), Region>,
    region_tx: Sender<RegionResult>,
    region_rx: Mutex<Receiver<RegionResult>>,
    regions_in_flight: usize,
    /// Columns closer than this are never merged (`region_from_m`), columns; `i32::MAX`:
    /// no regions.
    pub region_from: i32,
    /// Entities of the chunks and regions (statistics).
    pub entities: usize,
    /// Region merges received (statistics).
    pub merges: u64,
    /// The camera changed column, a setting changed or columns went: every column's level
    /// of detail and every region are looked at again.
    full_scan: bool,
    /// Otherwise, only these columns' levels of detail and these regions (results,
    /// requests, merges waiting).
    recheck: Vec<(i32, i32)>,
    touched: BTreeSet<(i32, i32)>,
    /// Columns whose visibility (or their region's) is looked at again by
    /// [`column_visibility`]; all of them when what it read last changed.
    vis_keys: Vec<(i32, i32)>,
    vis_seen: Option<((i32, i32), i32, u64, bool)>,
    /// Columns went (or the camera moved): the missing columns are looked for again even
    /// when none was missing.
    scan_missing: bool,
}

impl Streamer {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let (region_tx, region_rx) = channel();
        Self {
            tx,
            rx: Mutex::new(rx),
            slots: HashMap::new(),
            in_flight: 0,
            offsets: Vec::new(),
            radius: -1,
            steer: Steer::default(),
            ahead: Ahead::default(),
            moved_from: None,
            center: (i32::MIN, i32::MIN),
            version: 0,
            missing: usize::MAX,
            missing_near: usize::MAX,
            quads: 0,
            ready_columns: 0,
            requests: 0,
            remesh: Vec::new(),
            urgent: Vec::new(),
            jobs: Arc::default(),
            cutout: 0,
            lod: [0.0; 3],
            regions: HashMap::new(),
            region_tx,
            region_rx: Mutex::new(region_rx),
            regions_in_flight: 0,
            region_from: i32::MAX,
            entities: 0,
            merges: 0,
            full_scan: true,
            recheck: Vec::new(),
            touched: BTreeSet::new(),
            vis_keys: Vec::new(),
            vis_seen: None,
            scan_missing: true,
        }
    }

    /// Forgets every column (back to the menu): their entities go, the loader starts over.
    pub fn reset(&mut self, commands: &mut Commands) {
        for slot in self.slots.values() {
            if let Slot::Ready { entities, .. } = slot {
                for &e in entities {
                    commands.entity(e).despawn();
                }
            }
        }
        for r in self.regions.values() {
            for &e in &r.entities {
                commands.entity(e).despawn();
            }
        }
        *self = Self::new();
    }

    /// Meshes these columns again, if loaded or loading.
    pub fn request_remesh(&mut self, keys: impl IntoIterator<Item = (i32, i32)>) {
        self.remesh.extend(keys);
    }

    /// Meshes these columns again after an edit, before any other column.
    pub fn request_edit_remesh(&mut self, keys: impl IntoIterator<Item = (i32, i32)>) {
        self.urgent.extend(keys);
    }

    fn set_radius(&mut self, radius: i32, ahead: Ahead) {
        if radius == self.radius && ahead == self.ahead {
            return;
        }
        self.ahead = ahead;
        if radius != self.radius {
            self.radius = radius;
            self.version += 1;
            let r2 = radius * radius;
            self.offsets = (-radius..=radius)
                .flat_map(|dz| (-radius..=radius).map(move |dx| (dx, dz)))
                .filter(|(dx, dz)| dx * dx + dz * dz <= r2)
                .collect();
        }
        self.sort_offsets();
    }

    fn sort_offsets(&mut self) {
        let sector = self.steer.sector.filter(|_| self.ahead.weight > 0.0);
        nascio_core::ahead::sort(
            &mut self.offsets,
            sector,
            &self.ahead,
            f64::from(CHUNK_SIZE),
        );
    }

    /// Follows the camera's direction: its motion over the last half second, else its gaze
    /// (`time` s); orders the columns again when it turns.
    fn steer(&mut self, cam: &FlyCam, time: f64) {
        let Some((from, t)) = self.moved_from else {
            self.moved_from = Some((cam.pos, time));
            return;
        };
        if time - t < 0.5 {
            return;
        }
        self.moved_from = Some((cam.pos, time));
        let dt = time - t;
        let (vx, vz) = (
            delta_f64(from.x, cam.pos.x) / dt,
            delta_f64(from.z, cam.pos.z) / dt,
        );
        let (x, z) = if vx.hypot(vz) >= self.ahead.moving_m_s {
            (vx, vz)
        } else {
            nascio_core::ahead::yaw_dir(cam.yaw)
        };
        if self.steer.follow(x, z) && self.ahead.weight > 0.0 {
            self.sort_offsets();
            self.scan_missing = true;
        }
    }

    /// Whether column `key` lies within `radius` columns of the camera column.
    fn within(&self, key: (i32, i32), radius: i32) -> bool {
        let (dx, dz) = (
            delta_chunks(self.center.0, key.0),
            delta_chunks(self.center.1, key.1),
        );
        dx * dx + dz * dz <= radius * radius
    }

    /// The columns meshed and within the view distance, in no particular order: the horizon
    /// leaves a hole for exactly these columns.
    pub fn hole_columns(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.slots
            .iter()
            .filter(|(k, slot)| matches!(slot, Slot::Ready { .. }) && self.within(**k, self.radius))
            .map(|(&k, _)| k)
    }

    /// How column `key` should be meshed, now meshed as `current`: coarse cells beyond the
    /// level-of-detail distances (with [`LOD_HYSTERESIS_M`] around them, so that a column
    /// near a ring does not flip at each step), foliage cut out within the cut-out radius
    /// (none if it is negative).
    fn detail(&self, key: (i32, i32), current: Option<MeshDetail>) -> MeshDetail {
        // A column of a merged region takes the level of the region's centre: the region
        // changes level at once instead of column by column (one merge, not five).
        let region = region_of(key);
        let at = if self.region_in_ring(region, 1) {
            (
                region.0 * REGION + REGION / 2,
                region.1 * REGION + REGION / 2,
            )
        } else {
            key
        };
        let (dx, dz) = (
            delta_chunks(self.center.0, at.0),
            delta_chunks(self.center.1, at.1),
        );
        let dist = f64::from(dx * dx + dz * dz).sqrt() * f64::from(CHUNK_SIZE);
        let level = |d: f64| {
            self.lod
                .iter()
                .filter(|&&r| r > 0.0 && d > f64::from(r))
                .count() as u32
        };
        let mut l = level(dist);
        if let Some(c) = current {
            let now = c.cell.trailing_zeros();
            if (level(dist - LOD_HYSTERESIS_M)..=level(dist + LOD_HYSTERESIS_M)).contains(&now) {
                l = now;
            }
        }
        let foliage = if l == 0 && self.cutout >= 0 && self.within(key, self.cutout) {
            FoliageMode::CutOut
        } else {
            FoliageMode::Opaque
        };
        MeshDetail {
            foliage,
            cell: 1 << l,
        }
    }

    /// Whether region `r` lies in the ring of the merged regions: its columns between
    /// `region_from - slack` and `radius - 1 + slack` columns from the camera (slack 0 to
    /// enter, a margin to stay).
    fn region_in_ring(&self, r: (i32, i32), slack: i32) -> bool {
        if self.region_from == i32::MAX {
            return false;
        }
        let (inner, outer) = (
            (self.region_from - 2 * slack).max(0),
            self.radius - 1 + slack,
        );
        // Offsets of the region's first and last columns from the camera column along each
        // axis (a region never crosses the seam: its offsets follow each other).
        let span = |c: i32, first: i32| {
            let d0 = delta_chunks(c, first);
            let d1 = d0 + REGION - 1;
            let near = if d0 <= 0 && d1 >= 0 {
                0
            } else {
                d0.abs().min(d1.abs())
            };
            (near, d0.abs().max(d1.abs()))
        };
        let (nx, fx) = span(self.center.0, r.0 * REGION);
        let (nz, fz) = span(self.center.1, r.1 * REGION);
        nx * nx + nz * nz >= inner * inner && fx * fx + fz * fz <= outer * outer
    }

    /// How column `key` is meshed now, if it is.
    fn current_detail(&self, key: (i32, i32)) -> Option<MeshDetail> {
        match self.slots.get(&key) {
            Some(Slot::Ready { mode, .. }) => Some(*mode),
            _ => None,
        }
    }
}

/// Column meshing jobs queued per worker at most.
const MESH_JOBS_PER_WORKER: usize = 8;

/// Time a frame spends at most taking finished columns (their entities and meshes), ms.
const RESULTS_BUDGET_MS: f64 = 2.0;

/// Margin around the level-of-detail distances before a column changes level, m.
const LOD_HYSTERESIS_M: f64 = 32.0;

/// A meshing job.
type Job = Box<dyn FnOnce() + Send>;

/// Meshing jobs waiting for a worker: each task given to the pool runs the first one, so
/// the remeshes of edits overtake the columns queued before them.
#[derive(Default)]
struct Jobs {
    urgent: VecDeque<Job>,
    normal: VecDeque<Job>,
}

/// Queues `job` (first if `urgent`) and gives the pool a task that runs the first job.
fn submit(workers: &Workers, jobs: &Arc<Mutex<Jobs>>, urgent: bool, job: Job) {
    {
        let mut q = jobs.lock().unwrap_or_else(|e| e.into_inner());
        if urgent {
            q.urgent.push_back(job);
        } else {
            q.normal.push_back(job);
        }
    }
    let jobs = jobs.clone();
    workers.pool.spawn(move || {
        let job = {
            let mut q = jobs.lock().unwrap_or_else(|e| e.into_inner());
            q.urgent.pop_front().or_else(|| q.normal.pop_front())
        };
        if let Some(job) = job {
            job();
        }
    });
}

/// Where the columns come from.
#[derive(Clone)]
enum ColumnSource {
    /// Generated here, with the local deltas (local flight).
    Local(Arc<Terrain>, Arc<DeltaStore>, Arc<nascio_chunk::Blocks>),
    /// Sent by the server.
    Remote(Remote),
}

/// Meshes column `key` now (generated with its deltas, or from the server's columns):
/// `None` while it cannot be (network mode: a neighbouring column is missing).
fn mesh_column_now(
    source: &ColumnSource,
    key: (i32, i32),
    mode: MeshDetail,
) -> Option<ColumnMeshes> {
    let (terrain, deltas, blocks) = match source {
        ColumnSource::Remote(remote) => {
            return remote
                .mesh_column(key, mode)
                .map(|c| (c.mode, c.far, c.meshes));
        }
        ColumnSource::Local(t, d, b) => (t, d, b),
    };
    let underground = terrain.config().underground_chunks;
    let col = ColumnSet::new(terrain, key.0, key.1);
    let mut tint = terrain.chunk_tint(key.0, key.1);
    tint.water_depth = col.water_depths();
    let touched = deltas.touched_ys(key.0, key.1);
    let ys: BTreeSet<i32> = col
        .chunk_range(underground)
        .filter(|&cy| col.may_have_faces(cy))
        .chain(touched.iter().copied())
        .collect();
    // Coarse cells: the chunks no edit reaches are resampled without filling them, as the
    // server does (the same cells, so the same meshes).
    let (edited, plain): (Vec<i32>, Vec<i32>) = if mode.cell > 1 {
        ys.into_iter().partition(|cy| touched.contains(cy))
    } else {
        (ys.into_iter().collect(), Vec::new())
    };
    let mut meshes: Vec<(i32, ChunkMesh)> = edited
        .into_iter()
        .map(|cy| {
            let mut p = col.padded_chunk(terrain, cy);
            deltas.apply_padded(ChunkPos::new(key.0, cy, key.1), &mut p);
            (cy, mesh_chunk_detail(&p, blocks, &tint, mode))
        })
        .collect();
    if mode.cell > 1 {
        let t = CoarseTint::new(&tint, mode.cell).tint();
        let coarse = col.coarse_chunks(terrain, plain.iter().copied(), mode.cell);
        meshes.extend(
            plain
                .into_iter()
                .zip(coarse)
                .map(|(cy, c)| (cy, c.mesh(blocks, &t))),
        );
    }
    meshes.retain(|(_, m)| !m.is_empty());
    meshes.sort_unstable_by_key(|m| m.0);
    Some((mode, false, meshes))
}

/// Meshes column `key` on the worker pool.
#[allow(clippy::too_many_arguments)]
fn spawn_column(
    workers: &Workers,
    jobs: &Arc<Mutex<Jobs>>,
    urgent: bool,
    source: ColumnSource,
    tx: Sender<ColumnResult>,
    key: (i32, i32),
    request: u64,
    mode: MeshDetail,
    keep: bool,
) {
    submit(
        workers,
        jobs,
        urgent,
        Box::new(move || {
            let (mode, far, meshes) = match mesh_column_now(&source, key, mode) {
                Some((m, far, meshes)) => (m, far, Some(meshes)),
                None => (mode, false, None),
            };
            let kept = meshes
                .as_ref()
                .filter(|_| keep)
                .map(|m| Arc::new(m.clone()));
            let _ = tx.send(ColumnResult {
                key,
                request,
                mode,
                far,
                meshes,
                kept,
            });
        }),
    );
}

/// A column to merge into its region: its key, the mode to mesh it with, and its meshes
/// when they are already made in that mode (with their level).
type RegionColumn = (
    (i32, i32),
    MeshDetail,
    Option<(bool, Arc<Vec<(i32, ChunkMesh)>>)>,
);

/// Meshes the columns of region `region` (or takes the meshes kept) and merges them, on the
/// worker pool.
#[allow(clippy::too_many_arguments)]
fn spawn_region(
    workers: &Workers,
    jobs: &Arc<Mutex<Jobs>>,
    urgent: bool,
    source: ColumnSource,
    tx: Sender<RegionResult>,
    region: (i32, i32),
    request: u64,
    columns: Vec<RegionColumn>,
) {
    submit(
        workers,
        jobs,
        urgent,
        Box::new(move || {
            let merged = merge_region(&source, region, columns);
            let _ = tx.send(RegionResult {
                region,
                request,
                merged,
            });
        }),
    );
}

/// The merged meshes of a region's columns (see [`spawn_region`]); `None` when a column
/// cannot be meshed or the region spans more chunk layers than a merged mesh holds.
fn merge_region(
    source: &ColumnSource,
    region: (i32, i32),
    columns: Vec<RegionColumn>,
) -> Option<Merged> {
    let mut made = Vec::with_capacity(columns.len());
    let mut modes = Vec::with_capacity(columns.len());
    for (key, mode, kept) in columns {
        let (mode, far, meshes) = match kept {
            Some((far, m)) => (mode, far, m),
            None => {
                let (m, far, meshes) = mesh_column_now(source, key, mode)?;
                (m, far, Arc::new(meshes))
            }
        };
        modes.push((key, mode, far));
        made.push((key, meshes));
    }
    let ys = made.iter().flat_map(|(_, m)| m.iter().map(|c| c.0));
    let (lo, hi) = ys.fold((i32::MAX, i32::MIN), |(lo, hi), y| (lo.min(y), hi.max(y)));
    let lo = if lo == i32::MAX { 0 } else { lo };
    if hi != i32::MIN && (hi - lo) as u32 > nascio_chunk::packed::MAX_MERGE_LAYERS {
        return None;
    }
    let parts: Vec<([u32; 3], &ChunkMesh)> = made
        .iter()
        .flat_map(|(key, m)| {
            let (dx, dz) = (
                (key.0 - region.0 * REGION) as u32,
                (key.1 - region.1 * REGION) as u32,
            );
            m.iter().map(move |(cy, c)| ([dx, (cy - lo) as u32, dz], c))
        })
        .collect();
    Some((MeshWithBounds::new(ChunkMesh::merge(&parts)), lo, modes))
}

/// Spawns the Bevy entities of a meshed column; returns them and their quad count.
fn spawn_meshes(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &TerrainMaterials,
    origin: &RenderOrigin,
    key: (i32, i32),
    column: Vec<(i32, ChunkMesh)>,
    shown: bool,
) -> (Vec<Entity>, usize) {
    let mut entities = Vec::new();
    let mut quads = 0;
    for (cy, m) in column {
        let anchor = Anchor {
            x: key.0 * CHUNK_SIZE,
            y: cy * CHUNK_SIZE,
            z: key.1 * CHUNK_SIZE,
        };
        quads += spawn_mesh(
            commands,
            meshes,
            materials,
            origin,
            anchor,
            MeshWithBounds {
                mesh: m,
                bounds: [None; 3],
            },
            shown,
            &mut entities,
        );
    }
    (entities, quads)
}

/// Spawns the entities of one mesh (a chunk's, or a region's merged one) at `anchor`, one per
/// material; returns its quad count.
#[allow(clippy::too_many_arguments)]
fn spawn_mesh(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &TerrainMaterials,
    origin: &RenderOrigin,
    anchor: Anchor,
    m: MeshWithBounds,
    shown: bool,
    entities: &mut Vec<Entity>,
) -> usize {
    let t = Transform::from_translation(origin.translation(anchor.x, anchor.y, anchor.z));
    let quads = m.mesh.quad_count();
    let [b0, b1, b2] = m.bounds;
    for (data, bounds, material, water) in [
        (m.mesh.opaque, b0, &materials.opaque, false),
        (m.mesh.foliage, b1, &materials.foliage, false),
        (m.mesh.water, b2, &materials.water, true),
    ] {
        if data.is_empty() {
            continue;
        }
        // Bounds deep enough for the display curvature (no recomputation by Bevy).
        let aabb = bounds
            .or_else(|| curvature::chunk_aabb(&data))
            .unwrap_or_default();
        let mesh = packed_to_bevy_mesh(data);
        let h = meshes.add(mesh);
        let mut e = commands.spawn((
            Mesh3d(h),
            MeshMaterial3d(material.clone()),
            t,
            anchor,
            aabb,
            NoAutoAabb,
            if shown {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            },
        ));
        if water {
            e.insert(bevy::light::NotShadowCaster);
        }
        entities.push(e.id());
    }
    quads
}

pub fn to_bevy_mesh(m: MeshData) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, m.positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, m.normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, m.colors)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, m.material);
    // Chunks carry their texture coordinates (UV_1); the horizon has none.
    if !m.uv.is_empty() {
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, m.uv);
    }
    mesh.insert_indices(Indices::U32(m.indices));
    mesh
}

/// A chunk mesh in the compact format: one packed attribute (`curvature::ATTRIBUTE_PACKED`),
/// 16-bit indices when they fit.
pub fn packed_to_bevy_mesh(m: nascio_chunk::packed::PackedMesh) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(curvature::ATTRIBUTE_PACKED, m.vertices);
    mesh.insert_indices(match m.indices {
        nascio_chunk::packed::MeshIndices::U16(v) => Indices::U16(v),
        nascio_chunk::packed::MeshIndices::U32(v) => Indices::U32(v),
    });
    mesh
}

/// Receives finished columns and requests missing ones, nearest first, ahead of the camera
/// before the sides and behind.
#[allow(clippy::too_many_arguments)]
pub fn stream_chunks(
    mut commands: Commands,
    mut streamer: ResMut<Streamer>,
    workers: Res<Workers>,
    terrain: Option<Res<SharedTerrain>>,
    deltas: Option<Res<SharedDeltas>>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    origin: Res<RenderOrigin>,
    materials: Res<TerrainMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    remote: Option<Res<Remote>>,
    render: Option<Res<crate::textures::RenderBlocks>>,
    time: Res<Time<Real>>,
) {
    let remote = remote.map(|r| r.clone());
    // Connected: the server's columns; else the local world (none: nothing to show yet).
    let source = match (&remote, &terrain, &deltas) {
        (Some(r), _, _) => ColumnSource::Remote(r.clone()),
        (None, Some(t), Some(d)) => match &render {
            Some(b) => ColumnSource::Local(t.0.clone(), d.snapshot(), b.0.clone()),
            None => return,
        },
        _ => return,
    };
    let s = &mut *streamer;
    let before = (s.radius, s.cutout, s.lod, s.region_from);
    s.set_radius(
        (settings.view_distance_m / CHUNK_SIZE as f32).ceil() as i32,
        settings.ahead,
    );
    s.steer(&cam, time.elapsed_secs_f64());
    s.cutout = settings.foliage_cutout_chunks;
    let [l2, l4] = crate::curvature::lod_starts(
        settings.lod_distances_m,
        settings.lod_view_fractions,
        settings.view_distance_m,
    );
    // Cells of 8 for the columns generated here; the server's far columns otherwise.
    let l8 = if remote.is_some() {
        0.0
    } else {
        settings.lod_cell8_m
    };
    s.lod = [l2, l4, l8];
    s.region_from = if settings.region_from_m > 0.0 {
        (settings.region_from_m / CHUNK_SIZE as f32).ceil() as i32
    } else {
        i32::MAX
    };
    let cam_block = cam.pos.block();
    let center = (
        cam_block.x.div_euclid(CHUNK_SIZE),
        cam_block.z.div_euclid(CHUNK_SIZE),
    );
    if before != (s.radius, s.cutout, s.lod, s.region_from) {
        s.full_scan = true;
        s.scan_missing = true;
    }
    if center != s.center {
        s.center = center;
        s.full_scan = true;
        s.scan_missing = true;
        s.version += 1;
    }
    let keep = s.radius + 2;

    // 1. Finished columns (spawned hidden: the horizon decides when they appear); new meshes
    // of edited columns replace the old ones. A column of a region still drawn stays hidden
    // (held) until the region goes; one in the ring of the regions keeps its meshes for the
    // region's first merge.
    // Within a time budget: the columns arrive in bursts after a chunk crossing, and their
    // entities and meshes cost the frame (the rest waits for the next frames).
    let budget = std::time::Instant::now();
    loop {
        if budget.elapsed().as_secs_f64() * 1000.0 > RESULTS_BUDGET_MS {
            break;
        }
        let Ok(r) = s.rx.lock().expect("channel").try_recv() else {
            break;
        };
        s.in_flight -= 1;
        s.recheck.push(r.key);
        s.vis_keys.push(r.key);
        s.touched.insert(region_of(r.key));
        let in_range = s.within(r.key, keep);
        let Some(column_meshes) = r.meshes else {
            // Not meshable yet: a pending column is asked again later; a shown one keeps its
            // mesh until the next change.
            match s.slots.get_mut(&r.key) {
                Some(Slot::Pending(q)) if *q == r.request => {
                    s.slots.remove(&r.key);
                    s.scan_missing = true;
                }
                Some(Slot::Ready { remesh, .. }) if *remesh == Some(r.request) => *remesh = None,
                _ => {}
            }
            continue;
        };
        let region = region_of(r.key);
        let region_drawn = s
            .regions
            .get(&region)
            .is_some_and(|g| !g.entities.is_empty());
        match s.slots.get_mut(&r.key) {
            Some(Slot::Pending(q)) if *q == r.request => {
                if !in_range {
                    s.slots.remove(&r.key);
                    continue;
                }
                let kept = r.kept;
                let (entities, quads) = spawn_meshes(
                    &mut commands,
                    &mut meshes,
                    &materials,
                    &origin,
                    r.key,
                    column_meshes,
                    false,
                );
                s.quads += quads;
                s.version += 1;
                s.slots.insert(
                    r.key,
                    Slot::Ready {
                        entities,
                        quads,
                        shown: false,
                        mode: r.mode,
                        far: r.far,
                        merged: false,
                        held: region_drawn,
                        wanted: false,
                        kept,
                        remesh: None,
                    },
                );
            }
            Some(Slot::Ready {
                entities,
                quads,
                shown,
                mode,
                far,
                merged,
                held,
                kept,
                remesh,
                ..
            }) if *remesh == Some(r.request) => {
                for &e in entities.iter() {
                    commands.entity(e).despawn();
                }
                *kept = r.kept;
                // Meshed on its own again (its region leaving): hidden while the region shows.
                if *merged {
                    *merged = false;
                    *held = region_drawn;
                    *shown = false;
                }
                let (new, n) = spawn_meshes(
                    &mut commands,
                    &mut meshes,
                    &materials,
                    &origin,
                    r.key,
                    column_meshes,
                    *shown && !*held,
                );
                s.quads = s.quads - *quads + n;
                *entities = new;
                *quads = n;
                *mode = r.mode;
                *far = r.far;
                *remesh = None;
            }
            _ => {}
        }
    }

    // Merged regions: replace the region's mesh (or the columns' own meshes).
    let merged: Vec<RegionResult> = s.region_rx.lock().expect("channel").try_iter().collect();
    let full = std::mem::take(&mut s.full_scan);
    for r in merged {
        s.regions_in_flight -= 1;
        s.touched.insert(r.region);
        s.vis_keys.extend(region_columns(r.region));
        s.merges += 1;
        let busy = r.merged.as_ref().is_some_and(|(_, _, cols)| {
            cols.iter()
                .any(|(k, ..)| !matches!(s.slots.get(k), Some(Slot::Ready { remesh: None, .. })))
        });
        let Some(g) = s.regions.get_mut(&r.region) else {
            continue;
        };
        if g.building != Some(r.request) {
            continue;
        }
        g.building = None;
        if g.leaving {
            continue; // going: this mesh is not needed
        }
        // A column being meshed again would come back over the region: merge again later.
        if busy {
            g.dirty = true;
            continue;
        }
        let Some((mesh, base, columns)) = r.merged else {
            g.cooldown = 120;
            if g.entities.is_empty() {
                s.regions.remove(&r.region);
            }
            continue;
        };
        let shown = g.shown;
        for &e in &g.entities {
            commands.entity(e).despawn();
        }
        let mut entities = Vec::new();
        let anchor = Anchor {
            x: r.region.0 * REGION * CHUNK_SIZE,
            y: base * CHUNK_SIZE,
            z: r.region.1 * REGION * CHUNK_SIZE,
        };
        let n = spawn_mesh(
            &mut commands,
            &mut meshes,
            &materials,
            &origin,
            anchor,
            mesh,
            shown,
            &mut entities,
        );
        let old = std::mem::replace(&mut g.quads, n);
        g.entities = entities;
        s.quads = s.quads - old + n;
        // The columns' own meshes go: the region draws them.
        for (key, m, f) in columns {
            if let Some(Slot::Ready {
                entities,
                quads,
                mode,
                far,
                merged,
                held,
                kept,
                ..
            }) = s.slots.get_mut(&key)
            {
                for &e in entities.iter() {
                    commands.entity(e).despawn();
                }
                entities.clear();
                s.quads -= *quads;
                *quads = 0;
                (*mode, *far, *merged, *held, *kept) = (m, f, true, false, None);
            }
        }
    }

    // Columns that crossed the cut-out radius or a level of detail: mesh them again (a
    // merged one, once its region is not being merged).
    let recheck = std::mem::take(&mut s.recheck);
    let crossed: Vec<(i32, i32)> = {
        let keys: Box<dyn Iterator<Item = (i32, i32)>> = if full {
            Box::new(s.slots.keys().copied())
        } else {
            Box::new(recheck.into_iter())
        };
        keys.filter_map(|k| Some((k, s.slots.get(&k)?)))
            .filter(|&(k, slot)| match slot {
                Slot::Ready {
                    mode,
                    remesh,
                    far,
                    merged,
                    ..
                } => {
                    !*far
                        && remesh.is_none()
                        && *mode != s.detail(k, Some(*mode))
                        && !(*merged
                            && s.regions
                                .get(&region_of(k))
                                .is_some_and(|g| g.dirty || g.building.is_some()))
                }
                Slot::Pending(_) => false,
            })
            .map(|(k, _)| k)
            .collect()
    };
    s.remesh.extend(crossed);

    // Edited columns first (their own queue), then the others: request a new mesh (a pending
    // request is superseded). A column drawn by its region merges the region again instead;
    // a region being merged for the first time is merged again after the column.
    let urgent: BTreeSet<(i32, i32)> = std::mem::take(&mut s.urgent).into_iter().collect();
    let normal: BTreeSet<(i32, i32)> = std::mem::take(&mut s.remesh)
        .into_iter()
        .filter(|k| !urgent.contains(k))
        .collect();
    let jobs = s.jobs.clone();
    let remeshes = urgent
        .into_iter()
        .map(|k| (k, true))
        .chain(normal.into_iter().map(|k| (k, false)));
    let mut urgent_regions = BTreeSet::new();
    for (key, first) in remeshes {
        let region = region_of(key);
        s.touched.insert(region);
        let merged = matches!(s.slots.get(&key), Some(Slot::Ready { merged: true, .. }));
        if let Some(g) = s.regions.get_mut(&region)
            && !g.leaving
        {
            g.dirty = true;
            if first {
                urgent_regions.insert(region);
            }
            if merged {
                continue;
            }
        }
        s.requests += 1;
        let request = s.requests;
        let mode = s.detail(key, s.current_detail(key));
        match s.slots.get_mut(&key) {
            Some(Slot::Pending(q)) => *q = request,
            Some(Slot::Ready { remesh, kept, .. }) => {
                *remesh = Some(request);
                *kept = None;
            }
            None => continue,
        }
        s.in_flight += 1;
        let keep = s.region_in_ring(region, 1);
        spawn_column(
            &workers,
            &jobs,
            first,
            source.clone(),
            s.tx.clone(),
            key,
            request,
            mode,
            keep,
        );
    }

    // Regions: those that left the range go, those that left their ring leave, the dirty
    // ones merge again, and the regions of the ring whose columns are all meshed merge.
    regions_step(
        s,
        &mut commands,
        &workers,
        &source,
        &urgent_regions,
        keep,
        full,
    );

    // 2. Forget pending columns that left the range (their results will be discarded).
    let center_now = s.center;
    s.slots.retain(|&k, slot| {
        if !matches!(slot, Slot::Pending(_)) {
            return true;
        }
        let (dx, dz) = (
            delta_chunks(center_now.0, k.0),
            delta_chunks(center_now.1, k.1),
        );
        dx * dx + dz * dz <= keep * keep
    });

    // 3. Request missing columns, nearest first (only while some are missing, or after a
    // change that may make some).
    if s.missing == 0 && !std::mem::take(&mut s.scan_missing) {
        return;
    }
    // Jobs queued at most: enough for the workers between two frames even when far columns
    // mesh in a fraction of a millisecond (a 4 096 m view holds 50 000 columns).
    let max_in_flight = workers.threads * MESH_JOBS_PER_WORKER;
    let mut missing = 0;
    let mut missing_near = 0;
    let near = (NEAR_LOADED_M / CHUNK_SIZE as f32).ceil() as i32;
    let mut ready = 0;
    // Connected: the mirror is locked once for the whole scan (the network and the meshing
    // workers hold it too; locked per column, the frame waited 10 to 40 ms after a chunk
    // crossing).
    let mut mirror = None;
    for i in 0..s.offsets.len() {
        let (dx, dz) = s.offsets[i];
        let is_near = dx * dx + dz * dz <= near * near;
        let key = (
            (center.0 + dx).rem_euclid(CHUNKS_PER_AXIS),
            (center.1 + dz).rem_euclid(CHUNKS_PER_AXIS),
        );
        match s.slots.get(&key) {
            Some(Slot::Ready { .. }) => ready += 1,
            Some(Slot::Pending(_)) => {
                missing += 1;
                missing_near += usize::from(is_near);
            }
            None => {
                missing += 1;
                missing_near += usize::from(is_near);
                if s.in_flight >= max_in_flight {
                    continue;
                }
                if let Some(r) = &remote {
                    let m = mirror
                        .get_or_insert_with(|| r.mirror.lock().unwrap_or_else(|e| e.into_inner()));
                    if m.get_far(key.0, key.1).is_none() && !m.can_mesh(key.0, key.1) {
                        continue;
                    }
                }
                s.in_flight += 1;
                s.requests += 1;
                let request = s.requests;
                s.slots.insert(key, Slot::Pending(request));
                let mode = s.detail(key, None);
                let keep = s.region_in_ring(region_of(key), 1);
                spawn_column(
                    &workers,
                    &jobs,
                    false,
                    source.clone(),
                    s.tx.clone(),
                    key,
                    request,
                    mode,
                    keep,
                );
            }
        }
    }
    s.missing = missing;
    s.missing_near = missing_near;
    s.ready_columns = ready;
}

/// The life of the merged regions, each frame (see the module).
fn regions_step(
    s: &mut Streamer,
    commands: &mut Commands,
    workers: &Workers,
    source: &ColumnSource,
    urgent: &BTreeSet<(i32, i32)>,
    keep: i32,
    full: bool,
) {
    let jobs = s.jobs.clone();
    // Every region and every region of a column on its own after a move or a change of the
    // settings; else only the regions touched since the last frame.
    let touched = std::mem::take(&mut s.touched);
    let looked: BTreeSet<(i32, i32)> = if full {
        s.regions
            .keys()
            .copied()
            .chain(
                s.slots
                    .iter()
                    .filter(|(_, slot)| {
                        matches!(
                            slot,
                            Slot::Ready {
                                merged: false,
                                held: false,
                                ..
                            }
                        )
                    })
                    .map(|(&k, _)| region_of(k)),
            )
            .collect()
    } else {
        touched
    };
    let mut candidates = Vec::new();
    for r in looked {
        if !s.regions.contains_key(&r) {
            candidates.push(r);
            continue;
        }
        let near = region_columns(r).any(|k| s.within(k, keep));
        let complete = region_columns(r)
            .all(|k| matches!(s.slots.get(&k), Some(Slot::Ready { .. })) || !s.within(k, s.radius));
        let in_ring = s.region_in_ring(r, 1);
        let g = s.regions.get_mut(&r).expect("region");
        g.cooldown = g.cooldown.saturating_sub(1);
        // Out of range (a jump), or a column of it gone: the region goes, and its merged
        // columns are meshed again on their own.
        if !near || (!complete && !g.leaving) {
            let g = s.regions.remove(&r).expect("region");
            for &e in &g.entities {
                commands.entity(e).despawn();
            }
            s.quads -= g.quads;
            for k in region_columns(r) {
                if let Some(Slot::Ready { merged: true, .. }) = s.slots.get(&k) {
                    s.slots.remove(&k);
                } else if let Some(Slot::Ready { held, .. }) = s.slots.get_mut(&k) {
                    *held = false;
                }
            }
            s.vis_keys.extend(region_columns(r));
            s.scan_missing = true;
            s.version += 1;
            continue;
        }
        if !g.leaving && !in_ring {
            if g.entities.is_empty() {
                // Never drawn: nothing to take back.
                s.regions.remove(&r);
                continue;
            }
            g.leaving = true;
            // Its columns in range, meshed on their own again; the others drop their mesh.
            for k in region_columns(r) {
                let wanted = s.within(k, s.radius);
                let mode = s.detail(k, s.current_detail(k));
                let Some(Slot::Ready { merged, remesh, .. }) = s.slots.get_mut(&k) else {
                    continue;
                };
                if !*merged {
                    continue;
                }
                if !wanted {
                    *merged = false;
                    continue;
                }
                s.requests += 1;
                *remesh = Some(s.requests);
                s.in_flight += 1;
                spawn_column(
                    workers,
                    &jobs,
                    false,
                    source.clone(),
                    s.tx.clone(),
                    k,
                    s.requests,
                    mode,
                    false,
                );
            }
        }
        let g = s.regions.get_mut(&r).expect("region");
        if g.leaving {
            // Gone once its columns all draw themselves again.
            let back = region_columns(r)
                .all(|k| !matches!(s.slots.get(&k), Some(Slot::Ready { merged: true, .. })));
            if back && g.building.is_none() {
                let g = s.regions.remove(&r).expect("region");
                for &e in &g.entities {
                    commands.entity(e).despawn();
                }
                s.quads -= g.quads;
                for k in region_columns(r) {
                    if let Some(Slot::Ready { held, .. }) = s.slots.get_mut(&k) {
                        *held = false;
                    }
                }
                s.vis_keys.extend(region_columns(r));
            }
            continue;
        }
        if g.dirty && g.building.is_none() {
            if g.cooldown == 0 {
                launch_region(s, workers, source, r, urgent.contains(&r));
            }
            // Not launched (busy columns, workers, cooldown): look again next frame.
            if s.regions.get(&r).is_some_and(|g| g.dirty) {
                s.touched.insert(r);
            }
        }
    }
    // New regions: in the ring, every column meshed and not being meshed again.
    for r in candidates {
        if s.regions_in_flight >= workers.threads {
            s.touched.insert(r);
            continue;
        }
        if s.region_in_ring(r, 0) {
            s.regions.insert(
                r,
                Region {
                    entities: Vec::new(),
                    quads: 0,
                    shown: false,
                    building: None,
                    dirty: true,
                    leaving: false,
                    cooldown: 0,
                },
            );
            launch_region(s, workers, source, r, false);
        }
    }
}

/// Merges region `r` on the workers, when its columns are all meshed and none is being
/// meshed again (else it stays dirty and is tried at the next frame).
fn launch_region(
    s: &mut Streamer,
    workers: &Workers,
    source: &ColumnSource,
    r: (i32, i32),
    urgent: bool,
) {
    if s.regions_in_flight >= workers.threads {
        return;
    }
    let mut columns = Vec::with_capacity((REGION * REGION) as usize);
    for k in region_columns(r) {
        let want = s.detail(k, s.current_detail(k));
        let Some(Slot::Ready {
            mode,
            far,
            remesh: None,
            kept,
            ..
        }) = s.slots.get(&k)
        else {
            return;
        };
        let kept = kept
            .as_ref()
            .filter(|_| *mode == want || *far)
            .map(|m| (*far, m.clone()));
        columns.push((k, if kept.is_some() { *mode } else { want }, kept));
    }
    s.requests += 1;
    let request = s.requests;
    let g = s.regions.get_mut(&r).expect("region");
    g.building = Some(request);
    g.dirty = false;
    s.regions_in_flight += 1;
    spawn_region(
        workers,
        &s.jobs.clone(),
        urgent,
        source.clone(),
        s.region_tx.clone(),
        r,
        request,
        columns,
    );
}

/// Shows the columns the horizon has a hole for (or, without horizon, those in range) and
/// despawns far columns once the horizon covers them.
pub fn column_visibility(
    mut commands: Commands,
    mut streamer: ResMut<Streamer>,
    settings: Res<FlySettings>,
    horizon: Res<crate::horizon::Horizon>,
    mut vis: Query<&mut Visibility, With<Anchor>>,
) {
    let s = &mut *streamer;
    let use_horizon = settings.horizon && horizon.is_displayed();
    let (radius, keep, center) = (s.radius, s.radius + 2, s.center);
    let within = |k: (i32, i32), r: i32| {
        let (dx, dz) = (delta_chunks(center.0, k.0), delta_chunks(center.1, k.1));
        dx * dx + dz * dz <= r * r
    };
    // Every column when what decides it changed (the camera's column, the range, the
    // horizon's hole); else only the columns and regions touched since the last frame.
    let seen = (center, radius, horizon.hole_version, use_horizon);
    let full = s.vis_seen != Some(seen);
    s.vis_seen = Some(seen);
    let keys: Vec<(i32, i32)> = if full {
        s.vis_keys.clear();
        s.slots.keys().copied().collect()
    } else {
        let mut k = std::mem::take(&mut s.vis_keys);
        k.sort_unstable();
        k.dedup();
        k
    };
    let mut removed = 0;
    let mut regions = BTreeSet::new();
    for key in keys {
        let Some(Slot::Ready {
            entities,
            quads,
            shown,
            held,
            wanted,
            ..
        }) = s.slots.get_mut(&key)
        else {
            continue;
        };
        regions.insert(region_of(key));
        let holed = use_horizon && horizon.has_hole(key);
        *wanted = if use_horizon {
            holed
        } else {
            within(key, radius)
        };
        if full && !within(key, keep) && !holed {
            removed += *quads;
            for &e in entities.iter() {
                commands.entity(e).despawn();
            }
            s.slots.remove(&key);
            continue;
        }
        // Held: its region still draws it.
        let want = *wanted && !*held;
        if want != *shown {
            *shown = want;
            for &e in entities.iter() {
                if let Ok(mut v) = vis.get_mut(e) {
                    *v = if want {
                        Visibility::Inherited
                    } else {
                        Visibility::Hidden
                    };
                }
            }
        }
    }
    // A region shows when one of its columns is wanted (the ring keeps it within the view).
    let looked: Vec<(i32, i32)> = if full {
        s.regions.keys().copied().collect()
    } else {
        regions.into_iter().collect()
    };
    for r in looked {
        let want = region_columns(r)
            .any(|k| matches!(s.slots.get(&k), Some(Slot::Ready { wanted: true, .. })));
        let Some(g) = s.regions.get_mut(&r) else {
            continue;
        };
        if want != g.shown {
            g.shown = want;
            for &e in &g.entities {
                if let Ok(mut v) = vis.get_mut(e) {
                    *v = if want {
                        Visibility::Inherited
                    } else {
                        Visibility::Hidden
                    };
                }
            }
        }
    }
    if full {
        s.entities = s
            .slots
            .values()
            .map(|slot| match slot {
                Slot::Ready { entities, .. } => entities.len(),
                Slot::Pending(_) => 0,
            })
            .sum::<usize>()
            + s.regions.values().map(|g| g.entities.len()).sum::<usize>();
    }
    if removed > 0 {
        s.quads -= removed;
        s.version += 1;
        s.full_scan = true;
        s.scan_missing = true;
    }
}

// ---------------------------------------------------------------------------------------------
// Camera

/// Mouse look (right button held; captured for good in god mode, and connected while alive),
/// WASD/ZQSD + Space/Shift, wheel for speed. Connected, the keys move the player instead
/// ([`crate::player::walk`]) and the wheel does nothing (fixed flight speed).
#[allow(clippy::too_many_arguments)]
pub fn fly_input(
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    ui: Res<UiCapture>,
    terrain: Option<Res<SharedTerrain>>,
    deltas: Option<Res<SharedDeltas>>,
    remote: Option<Res<Remote>>,
    mut god: ResMut<crate::god::God>,
    mut cam: ResMut<FlyCam>,
    mut cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    chat: Res<crate::chat::ChatBox>,
    pause: Res<crate::pause::Pause>,
    life: Res<crate::player::Life>,
    loading: Res<crate::loading::Loading>,
) {
    // Taken every frame, so that a dialog seen during the load does not linger.
    let dialog = crate::theme::dialog_shown();
    // The camera stays put while the first load lasts.
    if cam.scripted || !loading.done {
        return;
    }
    // God mode captures the mouse (cross at the centre, right click places), and so does
    // playing connected; the in-game menu, the chat and every dialog (death, disconnection…)
    // free it in both modes.
    let playing = remote.is_some() && life.playing();
    let looking = !pause.open
        && !chat.open
        && !dialog
        && (god.on || playing || (buttons.pressed(MouseButton::Right) && !ui.0));
    if let Ok(mut c) = cursor.single_mut() {
        let (grab, visible) = if looking {
            (CursorGrabMode::Locked, false)
        } else {
            (CursorGrabMode::None, true)
        };
        if c.grab_mode != grab {
            c.grab_mode = grab;
            c.visible = visible;
        }
    }
    if looking {
        let d = motion.delta;
        cam.yaw = (cam.yaw + f64::from(d.x) * 0.0025).rem_euclid(TAU);
        cam.pitch =
            (cam.pitch - f64::from(d.y) * 0.0025).clamp(-FRAC_PI_2 + 0.01, FRAC_PI_2 - 0.01);
    }
    if remote.is_none() && !ui.0 && !god.on && !pause.open && scroll.delta.y != 0.0 {
        let notches = match scroll.unit {
            MouseScrollUnit::Line => f64::from(scroll.delta.y),
            MouseScrollUnit::Pixel => f64::from(scroll.delta.y) / 40.0,
        };
        cam.speed = (cam.speed * 1.25f64.powf(notches)).clamp(SPEED_MIN, SPEED_MAX);
    }

    if chat.open || pause.open || ui.1 || remote.is_some() {
        // The keyboard writes in the chat or a field of the F3 panel, or the menu is open;
        // connected, it moves the player.
        return;
    }
    // Physical keys: KeyW is Z on an AZERTY keyboard.
    let axis = |pos: KeyCode, neg: KeyCode| {
        f64::from(u8::from(keys.pressed(pos))) - f64::from(u8::from(keys.pressed(neg)))
    };
    let fwd = axis(KeyCode::KeyW, KeyCode::KeyS);
    let right = axis(KeyCode::KeyD, KeyCode::KeyA);
    let up = axis(KeyCode::Space, KeyCode::ShiftLeft);
    if fwd == 0.0 && right == 0.0 && up == 0.0 {
        return;
    }
    let f = cam.forward();
    let (sy, cy) = cam.yaw.sin_cos();
    let r = [cy, 0.0, sy];
    let mut v = [
        f[0] * fwd + r[0] * right,
        f[1] * fwd + up,
        f[2] * fwd + r[2] * right,
    ];
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let step = cam.speed * time.delta_secs_f64() / len;
    v = v.map(|c| c * step);
    let mut p = cam.pos.translate(v);
    // Floor: the generated ground, or the first solid block below the camera where blocks
    // were modified (dug pits, placed blocks). Walls and ceilings do not stop the camera.
    let (cx, cz) = (
        (p.x.floor() as i32).div_euclid(CHUNK_SIZE),
        (p.z.floor() as i32).div_euclid(CHUNK_SIZE),
    );
    // From the higher of the old and new heights: a fast fall cannot start inside a block.
    let from = p.y.max(cam.pos.y);
    let ground = match (&remote, &terrain, &deltas) {
        // Connected: the blocks the server sent (no floor where nothing came yet).
        (Some(r), _, _) => r.floor_below(p.x, from, p.z).unwrap_or(f64::NEG_INFINITY),
        (None, Some(terrain), Some(deltas)) => {
            let store = deltas.snapshot();
            if store.column_modified(cx, cz) {
                god.floor_below(&terrain.0, &store, p.x, from, p.z)
                    .unwrap_or(f64::NEG_INFINITY)
            } else {
                terrain.0.height(p.x, p.z)
            }
        }
        _ => f64::NEG_INFINITY,
    };
    p.y = p.y.max(ground.max(0.0) + GROUND_CLEARANCE);
    cam.pos = p;
}

/// Moves the render origin when the camera is far from it, and places everything.
pub fn place_camera(
    cam: Res<FlyCam>,
    mut origin: ResMut<RenderOrigin>,
    mut camera: Query<&mut Transform, With<FlyCamera>>,
    mut anchored: Query<(&Anchor, &mut Transform), Without<FlyCamera>>,
) {
    let o = WorldPos::new(
        f64::from(origin.0.x),
        f64::from(origin.0.y),
        f64::from(origin.0.z),
    );
    let rel = cam.pos.relative_to(o);
    if f64::from(rel[0]).hypot(f64::from(rel[2])) > REBASE_DISTANCE || origin.is_changed() {
        let b = cam.pos.block();
        origin.0 = BlockPos::new(
            b.x.div_euclid(CHUNK_SIZE) * CHUNK_SIZE,
            0,
            b.z.div_euclid(CHUNK_SIZE) * CHUNK_SIZE,
        );
        for (a, mut t) in &mut anchored {
            t.translation = origin.translation(a.x, a.y, a.z);
        }
    }
    let o = WorldPos::new(
        f64::from(origin.0.x),
        f64::from(origin.0.y),
        f64::from(origin.0.z),
    );
    if let Ok(mut t) = camera.single_mut() {
        t.translation = Vec3::from_array(cam.pos.relative_to(o));
        t.rotation = cam.rotation();
    }
}

// ---------------------------------------------------------------------------------------------
// Lighting

// ---------------------------------------------------------------------------------------------
// HUD

#[derive(Resource)]
pub struct HudState {
    /// The debug panel is shown (F3).
    pub shown: bool,
    /// Local flight only: the teleport fields (x, z), as typed.
    pub teleport: (String, String),
    /// Camera position at the previous frame, and the measured speed (m/s, smoothed).
    pub last_pos: Option<WorldPos>,
    pub speed: f64,
}

/// Smoothing time of the speed shown, s.
const SPEED_SMOOTHING_S: f64 = 0.25;

impl HudState {
    /// Measures the camera's speed from its motion since the previous frame (`dt` s), on the
    /// torus.
    fn measure(&mut self, p: WorldPos, dt: f64) {
        if let Some(q) = self.last_pos
            && dt > 0.0
        {
            let d = [
                nascio_core::torus::delta_f64(q.x, p.x),
                p.y - q.y,
                nascio_core::torus::delta_f64(q.z, p.z),
            ];
            let v = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() / dt;
            let k = 1.0 - (-dt / SPEED_SMOOTHING_S).exp();
            self.speed += (v - self.speed) * k;
        }
        self.last_pos = Some(p);
    }
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            shown: false,
            teleport: ("50000".into(), "50000".into()),
            last_pos: None,
            speed: 0.0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn hud(
    mut contexts: EguiContexts,
    mut cam: ResMut<FlyCam>,
    settings: Res<FlySettings>,
    mut hud: ResMut<HudState>,
    mut capture: ResMut<UiCapture>,
    streamer: Res<Streamer>,
    workers: Res<Workers>,
    horizon: Option<Res<crate::horizon::HorizonStats>>,
    stats: Res<FrameStats>,
    terrain: Option<Res<SharedTerrain>>,
    remote: Option<Res<Remote>>,
    info: Res<WorldInfo>,
    climate: Option<Res<crate::sky::ClimateMaps>>,
    time: Res<Time<Real>>,
    water: Res<crate::underwater::Submersion>,
    weather: Res<crate::weather::Weather>,
) -> Result {
    let ctx = contexts.ctx_mut()?;
    let p = cam.pos;
    hud.measure(p, time.delta_secs_f64());
    let speed = hud.speed;
    let avg = stats.average();
    // Ground height under the camera: the local terrain, or the blocks the server sent.
    let surface = match (&remote, &terrain) {
        (Some(r), _) => r.surface(p.x, p.z).map(|(y, _)| f64::from(y + 1)),
        (None, Some(t)) => Some(t.0.height(p.x, p.z)),
        _ => None,
    };
    if ctx.input(|i| i.key_pressed(egui::Key::F3)) {
        hud.shown = !hud.shown;
    }
    let mut shown = hud.shown;
    egui::Window::new("Nascio — 3D (F3)")
        .default_pos([10.0, 10.0])
        .resizable(false)
        .open(&mut shown)
        .show(ctx, |ui| {
            ui.monospace(format!("x {:>9.1}  y {:>7.1}  z {:>9.1}", p.x, p.y, p.z));
            ui.monospace(format!(
                "lat {:+7.2}°  lon {:6.2}°",
                latitude(p.z).to_degrees(),
                longitude(p.x).to_degrees()
            ));
            match &surface {
                Some(h) => {
                    ui.monospace(format!(
                        "ground {h:7.1} m   heading {:5.1}°",
                        cam.yaw.to_degrees()
                    ));
                    ui.monospace(format!("speed {speed:7.1} m/s"));
                }
                None => {
                    ui.monospace(format!(
                        "ground   (not loaded)   heading {:5.1}°",
                        cam.yaw.to_degrees()
                    ));
                    ui.monospace(format!("speed {speed:7.1} m/s"));
                }
            }
            // Local flight only: connected, the server places the player (and refuses a jump).
            if remote.is_none()
                && let Some(t) = &terrain
            {
                ui.horizontal(|ui| {
                    ui.label("x");
                    ui.add(egui::TextEdit::singleline(&mut hud.teleport.0).desired_width(60.0));
                    ui.label("z");
                    ui.add(egui::TextEdit::singleline(&mut hud.teleport.1).desired_width(60.0));
                    if ui.button("Teleport").clicked()
                        && let Some((x, z)) = parse_teleport(&hud.teleport)
                    {
                        cam.pos = WorldPos::new(x, t.0.height(x, z).max(0.0) + TELEPORT_ABOVE_M, z);
                    }
                });
            }
            ui.separator();
            ui.monospace(format!(
                "frame {:6.2} ms  ({:5.1} i/s)",
                avg.frame_ms,
                1_000.0 / avg.frame_ms.max(1e-3)
            ));
            ui.monospace(format!(
                "CPU   {:6.2} ms  render CPU {:5.2} ms",
                avg.cpu_ms, avg.render_cpu_ms
            ));
            match avg.gpu_ms {
                Some(g) => ui.monospace(format!("GPU   {g:6.2} ms (timed passes)")),
                None => ui.monospace("GPU      n/a (no timestamp queries)"),
            };
            ui.monospace(format!(
                "columns {} ready, {} missing · {} k quads · {} workers",
                streamer.ready_columns,
                streamer.missing,
                streamer.quads / 1_000,
                workers.threads
            ));
            if let Some(h) = &horizon {
                ui.monospace(format!(
                    "horizon {}/{} levels, {} k triangles, {:.1} / {:.0} km",
                    h.shown_levels,
                    h.levels,
                    h.triangles / 1_000,
                    h.range_m / 1_000.0,
                    h.extent_m / 1_000.0
                ));
            }
            ui.separator();
            ui.small(if remote.is_some() {
                "ZQSD: walk · Z twice: run · Space: jump · Shift: crouch · Left click: break · right click: place · wheel: slot · /god: god mode (administrators) · Space twice: fly (god mode) · F3: this panel · Esc: menu".to_owned()
            } else {
                format!(
                    "Right drag: look · WASD/ZQSD: move · Space/Shift: up/down · F3: this panel · Esc: menu{}",
                    info.seed.as_ref().map_or(String::new(), |s| format!(" · seed {s}"))
                )
            });
        });
    hud.shown = shown;
    let ground = surface.map_or(0.0, |s| s.max(0.0));
    let under = match (&remote, &terrain) {
        (Some(r), _) => remote_underground(r, p),
        (None, Some(t)) => underground(&t.0, &info, climate.as_deref(), p),
        _ => None,
    };
    clock(
        ctx,
        &info,
        &settings,
        &cam,
        climate.as_deref(),
        weather.0.as_deref(),
        ground,
        under,
        water.depth_m,
    );
    capture.0 = ctx.egui_wants_pointer_input() || ctx.is_pointer_over_egui();
    capture.1 = ctx.egui_wants_keyboard_input();
    Ok(())
}

/// Height of a teleport above the ground (or the sea), m.
const TELEPORT_ABOVE_M: f64 = 60.0;

/// The teleport fields as a point of the torus (wrapped), or `None` if one is not a number.
fn parse_teleport(fields: &(String, String)) -> Option<(f64, f64)> {
    let x = fields
        .0
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())?;
    let z = fields
        .1
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())?;
    Some((
        nascio_core::torus::wrap_f64(x),
        nascio_core::torus::wrap_f64(z),
    ))
}

/// Applies the vsync and fullscreen settings to the window.
pub fn apply_window(
    settings: Res<FlySettings>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
) {
    let want = if settings.vsync {
        bevy::window::PresentMode::AutoVsync
    } else {
        bevy::window::PresentMode::AutoNoVsync
    };
    let mode = if settings.fullscreen {
        bevy::window::WindowMode::BorderlessFullscreen(bevy::window::MonitorSelection::Primary)
    } else {
        bevy::window::WindowMode::Windowed
    };
    for mut w in &mut windows {
        if w.present_mode != want {
            w.present_mode = want;
        }
        if w.mode != mode {
            w.mode = mode;
        }
    }
}

/// The anti-aliasing components of a camera.
type AntiAliasingState = (
    Entity,
    Option<&'static Msaa>,
    Has<bevy::anti_alias::fxaa::Fxaa>,
    Has<bevy::anti_alias::smaa::Smaa>,
);

/// Applies the anti-aliasing setting to the 3D camera: multisampling, or FXAA or SMAA on a
/// camera without it. MSAA 8x falls back to 4x where the colour or depth format does not
/// allow it.
pub fn apply_anti_aliasing(
    mut commands: Commands,
    settings: Res<FlySettings>,
    adapter: Option<Res<bevy::render::renderer::RenderAdapter>>,
    cams: Query<AntiAliasingState, With<FlyCamera>>,
    mut warned: Local<bool>,
) {
    use crate::settings::AntiAliasing;
    use bevy::render::render_resource::TextureFormat;
    let mut samples = settings.anti_aliasing.samples();
    if samples == 8 {
        let ok = adapter.as_deref().is_some_and(|a| {
            // The main image (8-bit or HDR, whichever Bevy picks) and the depth.
            [
                TextureFormat::Rgba8UnormSrgb,
                TextureFormat::Rgba16Float,
                TextureFormat::Depth32Float,
            ]
            .iter()
            .all(|&f| {
                a.get_texture_format_features(f)
                    .flags
                    .sample_count_supported(8)
            })
        });
        if !ok {
            if !std::mem::replace(&mut *warned, true) {
                warn!("MSAA 8x not supported by this graphics card: 4x");
            }
            samples = 4;
        }
    }
    let msaa = Msaa::from_samples(samples);
    let fxaa = settings.anti_aliasing == AntiAliasing::Fxaa;
    let smaa = settings.anti_aliasing == AntiAliasing::Smaa;
    for (e, current, has_fxaa, has_smaa) in &cams {
        let mut c = commands.entity(e);
        if current != Some(&msaa) {
            c.insert(msaa);
        }
        if fxaa != has_fxaa {
            if fxaa {
                c.insert(bevy::anti_alias::fxaa::Fxaa::default());
            } else {
                c.remove::<bevy::anti_alias::fxaa::Fxaa>();
            }
        }
        if smaa != has_smaa {
            if smaa {
                c.insert(bevy::anti_alias::smaa::Smaa::default());
            } else {
                c.remove::<bevy::anti_alias::smaa::Smaa>();
            }
        }
    }
}

/// `hh:mm` of a day fraction.
fn hhmm(frac: f64) -> String {
    let minutes = (frac.rem_euclid(1.0) * 1_440.0).floor() as u32 % 1_440;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// Below the ground, connected: depth under the highest solid block and the block at the
/// camera, from the blocks the server sent (no geology: no rock temperature).
fn remote_underground(r: &Remote, p: WorldPos) -> Option<(f64, Option<f64>, String, bool)> {
    let (top, _) = r.surface(p.x, p.z)?;
    let top = f64::from(top + 1);
    if p.y >= top {
        return None;
    }
    let at = nascio_core::coords::BlockPos::new(
        p.x.floor() as i32,
        p.y.floor() as i32,
        p.z.floor() as i32,
    );
    let name = r
        .block(at)
        .map_or_else(|| "?".to_owned(), |b| r.blocks.def(b).name.clone());
    Some(((top - p.y).floor(), None, name, false))
}

/// Top-right clock: local solar time at the camera and time of the origin meridian (λ = 0,
/// the game's reference time, spec §2.3), with the game date. Follows the fixed hour and day.
/// Below the time: air temperature, relative humidity and pressure at the camera (§4.3); under
/// water, the depth and the water's pressure (no water temperature yet).
/// Below the ground: `(depth m, rock temperature °C, block name, in magma)`.
fn underground(
    terrain: &Terrain,
    info: &WorldInfo,
    climate: Option<&crate::sky::ClimateMaps>,
    p: WorldPos,
) -> Option<(f64, Option<f64>, String, bool)> {
    let top = terrain.height(p.x, p.z).floor();
    if p.y >= top + 1.0 {
        return None;
    }
    let top_i = top as i32;
    let moho = terrain.moho_y(p.x, p.z, top_i);
    let depth = top - p.y.floor();
    let y = p.y.floor() as i32;
    // Mean annual surface temperature: the four quarter days cancel both harmonics.
    let air = climate
        .and_then(|c| {
            let v: Option<Vec<f64>> = [0.0, 91.25, 182.5, 273.75]
                .iter()
                .map(|&d| {
                    c.surface_at(p.x, p.z, d, top.max(0.0), info.lapse_rate_c_per_m)
                        .map(|s| s.temperature_c)
                })
                .collect();
            v.map(|v| v.iter().sum::<f64>() / 4.0)
        })
        .unwrap_or(10.0);
    let water = (terrain.water_level(p.x, p.z) - top).max(0.0);
    let ts = info.geotherm.surface_c(air, water);
    let magma = y < moho;
    let t = if magma {
        info.geotherm.moho_c
    } else {
        info.geotherm
            .temperature(ts, depth, f64::from((top_i - moho).max(1)))
    };
    let blocks = terrain.blocks();
    let (bx, bz) = (
        nascio_core::torus::wrap(p.x.floor() as i32),
        nascio_core::torus::wrap(p.z.floor() as i32),
    );
    let col = terrain.column_geo(p.x, p.z);
    let block = if magma {
        blocks.ids.magma
    } else {
        terrain
            .rock_block(&col, bx, bz, top_i, 0.0, moho, depth as i32)
            .0
    };
    Some((depth, Some(t), blocks.def(block).name.clone(), magma))
}

#[allow(clippy::too_many_arguments)]
fn clock(
    ctx: &egui::Context,
    info: &WorldInfo,
    settings: &FlySettings,
    cam: &FlyCam,
    climate: Option<&crate::sky::ClimateMaps>,
    weather: Option<&nascio_weather::WeatherModel>,
    ground: f64,
    under: Option<(f64, Option<f64>, String, bool)>,
    water_depth: Option<f64>,
) {
    let (day, t_days, h) = crate::sky::instant(info, settings, cam.pos.x);
    let local = (h + std::f64::consts::PI) / TAU;
    let origin = day.rem_euclid(1.0);
    let year = (t_days / 365.0).floor();
    let p = cam.pos;
    // Under water, the air is the one at the surface above.
    let air_h = p.y + water_depth.unwrap_or(0.0);
    // The weather at the camera (spec §4.7): its pressure anomaly scales the air's pressure.
    let w = weather.map(|m| {
        let mut w = m.point(t_days, p.x, p.z);
        // Forced precipitation (`--rain`), as drawn.
        if let Some((mm, snow)) = settings.fixed_precip {
            w.precip_mm_day = mm;
            w.snow_share = snow;
        }
        w
    });
    let anomaly = w.map_or(1.0, |w| w.pressure_hpa / info.atmosphere.sea_level_hpa);
    let air = climate
        .and_then(|c| c.surface_at(p.x, p.z, day, ground, info.lapse_rate_c_per_m))
        .map(|s| {
            let mut a = info
                .atmosphere
                .air(&s, air_h, local, info.lapse_rate_c_per_m);
            a.pressure_hpa *= anomaly;
            a
        });
    egui::Area::new(egui::Id::new("clock"))
        .anchor(egui::Align2::RIGHT_TOP, [-10.0, 10.0])
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.monospace(format!(
                    "local  {}  (λ {:5.1}°)",
                    hhmm(local),
                    longitude(cam.pos.x).to_degrees()
                ));
                ui.monospace(format!("origin {}  (λ   0.0°)", hhmm(origin)));
                ui.monospace(format!("year {year:.0} · day {:.0}", day.floor()));
                ui.separator();
                if let Some((depth, t, block, magma)) = &under {
                    ui.monospace(format!("underground {depth:6.0} m ({block})"));
                    if let Some(t) = t {
                        ui.monospace(format!("rock        {t:6.0} °C"));
                    }
                    if *magma {
                        ui.colored_label(egui::Color32::from_rgb(255, 90, 40), "MAGMA: DEADLY");
                    } else if t.is_some_and(|t| t > 60.0) {
                        ui.colored_label(egui::Color32::from_rgb(255, 160, 60), "hot rock");
                    }
                    return;
                }
                if let Some(d) = water_depth {
                    let surface =
                        air.map_or_else(|| info.atmosphere.pressure_hpa(air_h), |a| a.pressure_hpa);
                    ui.monospace(format!("under water {d:6.1} m"));
                    ui.monospace(format!(
                        "pressure    {:6.0} hPa",
                        crate::underwater::water_pressure_hpa(surface, d)
                    ));
                    return;
                }
                match air {
                    Some(a) => {
                        ui.monospace(format!("temperature {:6.1} °C", a.temperature_c));
                        ui.monospace(format!("humidity    {:6.0} %", a.humidity * 100.0));
                        ui.monospace(format!("pressure    {:6.1} hPa", a.pressure_hpa));
                        if let Some(w) = &w {
                            weather_lines(ui, w);
                        }
                    }
                    None => {
                        ui.monospace(format!(
                            "pressure    {:6.1} hPa",
                            info.atmosphere.pressure_hpa(p.y)
                        ));
                    }
                }
            });
        });
}

/// Wind, clouds and precipitation at the camera (spec §4.7).
fn weather_lines(ui: &mut egui::Ui, w: &nascio_weather::Weather) {
    let (u, v) = w.wind;
    ui.monospace(format!(
        "wind        {:6.1} m/s from {}",
        u.hypot(v),
        crate::weather::wind_from(u, v)
    ));
    ui.monospace(format!(
        "clouds      {:6.0} %  (mid {:.0}, high {:.0})",
        w.cover_low * 100.0,
        w.cover_mid * 100.0,
        w.cover_high * 100.0
    ));
    if w.precip_mm_day < 0.05 {
        ui.monospace("precip.       none");
    } else {
        let kind = if w.snow_share > 0.66 {
            "snow"
        } else if w.snow_share > 0.33 {
            "sleet"
        } else {
            "rain"
        };
        ui.monospace(format!("{kind:<11} {:6.1} mm/day", w.precip_mm_day));
    }
}

/// Entering the 3D mode: every column is re-evaluated by [`column_visibility`].
pub fn reset_visibility(mut streamer: ResMut<Streamer>) {
    for slot in streamer.slots.values_mut() {
        if let Slot::Ready { shown, .. } = slot {
            *shown = false;
        }
    }
    for g in streamer.regions.values_mut() {
        g.shown = false;
    }
    streamer.vis_seen = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Teleport fields: numbers are wrapped onto the torus, anything else is refused.
    #[test]
    fn teleport_fields() {
        let f = |x: &str, z: &str| parse_teleport(&(x.into(), z.into()));
        assert_eq!(f(" 50000 ", "120"), Some((50_000.0, 120.0)));
        assert_eq!(f("-10", "100000"), Some((99_990.0, 0.0)));
        assert_eq!(f("abc", "0"), None);
        assert_eq!(f("0", "inf"), None);
    }

    /// Regions tile the torus without crossing the seam.
    #[test]
    fn regions_tile_the_torus() {
        let mut seen = std::collections::HashSet::new();
        for r in [(0, 0), (CHUNKS_PER_AXIS / REGION - 1, 0), (7, 300)] {
            for k in region_columns(r) {
                assert_eq!(region_of(k), r);
                assert!((0..CHUNKS_PER_AXIS).contains(&k.0) && (0..CHUNKS_PER_AXIS).contains(&k.1));
                assert!(seen.insert(k));
            }
        }
        assert_eq!(seen.len(), 3 * 25);
    }

    /// The ring test by the region's extreme offsets equals the test of each column, the
    /// camera on both sides of the seam.
    #[test]
    fn the_ring_test_matches_every_column() {
        let mut s = Streamer::new();
        s.region_from = 16;
        s.radius = 64;
        let n = CHUNKS_PER_AXIS;
        for center in [(0, 0), (n - 1, 3), (40, n - 2), (1_500, 1_500)] {
            s.center = center;
            let mut inside = 0;
            for rz in -16..16 {
                for rx in -16..16 {
                    let r = (
                        (center.0 / REGION + rx).rem_euclid(n / REGION),
                        (center.1 / REGION + rz).rem_euclid(n / REGION),
                    );
                    for slack in [0, 1] {
                        let (inner, outer) =
                            ((s.region_from - 2 * slack).max(0), s.radius - 1 + slack);
                        let brute = region_columns(r).all(|k| {
                            let (dx, dz) =
                                (delta_chunks(center.0, k.0), delta_chunks(center.1, k.1));
                            let d2 = dx * dx + dz * dz;
                            d2 >= inner * inner && d2 <= outer * outer
                        });
                        assert_eq!(
                            s.region_in_ring(r, slack),
                            brute,
                            "{center:?} {r:?} {slack}"
                        );
                        inside += usize::from(brute);
                    }
                }
            }
            assert!(inside > 100, "{inside}");
        }
        s.region_from = i32::MAX;
        assert!(!s.region_in_ring((0, 0), 0));
    }
}
