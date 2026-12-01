//! Horizon: nested height-mesh levels beyond the chunks (spec §7).
//!
//! Level `L` is a grid of `cells × cells` quads of `16 · 2^(first_level + L) / 2^q` metres, `q`
//! the geometry of the quality ([`HorizonQuality`]: 0 low, 1 high and ultra) and
//! `cells = 292 · 2^q`: each level covers the same square whatever the quality, in cells 2^q
//! times finer. The ultra quality has the high one's geometry, coloured by a texture per level
//! twice finer than its vertices, with mipmaps (no shimmer far away). The first level is
//! chosen so that level 0 covers the view distance ([`HorizonConfig::for_view`]: cells of
//! 16 m / 2^q up to 2 048 m of view, of 32 m / 2^q beyond), the last one always of 256 m / 2^q
//! (about 37 km of reach). All levels share one centre, snapped to 512 m whatever the quality,
//! so each level's hole is exactly the square covered by the level inside it, and all levels
//! are rebuilt and swapped together when the centre moves. The first horizon (connection,
//! change of layout) is filled level by level instead: the tiles are asked coarsest level
//! first, each level shows as soon as its tiles are here, and in ultra quality its geometry
//! shows with the vertex colours before its texture's tiles come. Level 0 also has a hole for every chunk column that is
//! meshed and within the view distance; the streamer shows a column only once the displayed
//! level 0 has a hole for it, and keeps it until the horizon covers it again. Skirts hide the
//! cracks between levels and along the chunk boundary.
//!
//! The vertices come from horizon tiles ([`crate::tiles`]): a level of spacing `s` lies on the
//! fixed lattice of tile level `log2(s / 4)` (the shared centre is a multiple of every spacing,
//! never wrapped), so a tile serves every centre that covers it. Under water (sea or lake) the
//! mesh is flattened to the water surface and coloured by depth (opaque distant water).

use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use bevy::camera::visibility::NoFrustumCulling;
use bevy::prelude::*;
use nascio_chunk::horizon::{HorizonTile, HorizonVertex, Surface, TileKey, water_color};
use nascio_core::consts::{CHUNK_SIZE, CHUNKS_PER_AXIS, WORLD_SIZE_F64};
use nascio_core::torus::wrap_f64;
use nascio_voxel::mesh::{MATERIAL_GROUND, MATERIAL_WATER, MeshData, NO_TEXTURE};

use crate::curvature::{CurvedMaterial, visible_range};
use crate::fly::{Anchor, FlyCam, FlySettings, Streamer, Workers, to_bevy_mesh};
use crate::tiles::{TileStore, Tiles};

/// Resolution of the horizon ("Qualité de l'horizon"): cells 2^q times finer than the low
/// quality's, on every level, for the same reach; the ultra quality adds a colour texture
/// twice finer than its cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HorizonQuality {
    /// Cells of 16 m to 256 m ("Basse").
    #[default]
    Low,
    /// Twice finer: 8 m to 128 m ("Haute").
    High,
    /// The high quality's cells, coloured by a texture of 4 m to 64 m ("Élevée").
    Ultra,
}

impl HorizonQuality {
    pub const ALL: [Self; 3] = [Self::Low, Self::High, Self::Ultra];

    /// `q`: cells `2^q` times finer than the low quality's.
    pub fn shift(self) -> usize {
        match self {
            Self::Low => 0,
            Self::High | Self::Ultra => 1,
        }
    }

    /// Whether the levels are coloured by a texture twice finer than their cells (from the
    /// tiles one level finer) instead of their vertices.
    pub fn color_texture(self) -> bool {
        self == Self::Ultra
    }

    /// Name in the settings.
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Basse",
            Self::High => "Haute",
            Self::Ultra => "Élevée",
        }
    }
}

impl std::str::FromStr for HorizonQuality {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "low" => Ok(Self::Low),
            "high" => Ok(Self::High),
            "ultra" => Ok(Self::Ultra),
            _ => Err(format!("horizon quality {s:?}: low, high or ultra")),
        }
    }
}

/// Quads per side of each level at the low quality (even).
const LOW_CELLS: usize = 292;
/// Spacing of the low quality's finest level, m.
const LOW_SPACING_M: f64 = 16.0;

/// Horizon layout.
#[derive(Clone, Debug)]
pub struct HorizonConfig {
    pub quality: HorizonQuality,
    /// Quads per side of each level (even): `LOW_CELLS · 2^q`.
    pub cells: usize,
    /// Level 0 has cells of `16 · 2^first_level / 2^q` m.
    pub first_level: usize,
    pub levels: usize,
    /// Minimum delay between two rebuilds of level 0's hole, s.
    pub mask_interval_s: f64,
}

impl Default for HorizonConfig {
    fn default() -> Self {
        Self::with_quality(HorizonQuality::Low)
    }
}

/// Coarsest horizon level, counted from cells of 16 m / 2^q (cells of 256 m / 2^q: about
/// 37 km of reach).
const TOP_LEVEL: usize = 4;

impl HorizonConfig {
    /// Every level from the finest, at `quality`.
    pub fn with_quality(quality: HorizonQuality) -> Self {
        Self {
            quality,
            cells: LOW_CELLS << quality.shift(),
            first_level: 0,
            levels: TOP_LEVEL + 1,
            mask_interval_s: 0.1,
        }
    }

    /// The layout for a view distance: the finest first level whose level 0 covers it.
    pub fn for_view(view_m: f32, quality: HorizonQuality) -> Self {
        let base = Self::with_quality(quality);
        let at = |first: usize| Self {
            first_level: first,
            levels: TOP_LEVEL + 1 - first,
            ..base.clone()
        };
        (0..=TOP_LEVEL)
            .map(at)
            .find(|c| c.reach() >= f64::from(view_m))
            .unwrap_or_else(|| at(TOP_LEVEL))
    }

    /// Farthest chunk column level 0 leaves room for, whatever the camera's place between
    /// two snapped centres, m.
    pub fn reach(&self) -> f64 {
        self.half_extent(0) - self.snap() / 2.0 - f64::from(CHUNK_SIZE)
    }

    /// Tile level of horizon level `level` (tile level 0: cells of
    /// [`nascio_chunk::horizon::BASE_SPACING_M`]).
    fn tile_level(&self, level: usize) -> u8 {
        (self.first_level + level + 2 - self.quality.shift()) as u8
    }

    /// Tile level of the colour texture of horizon level `level`, if the quality has one.
    fn color_tile_level(&self, level: usize) -> Option<u8> {
        self.quality
            .color_texture()
            .then(|| self.tile_level(level) - 1)
    }

    pub fn spacing(&self, level: usize) -> f64 {
        LOW_SPACING_M * f64::from(1u32 << (self.first_level + level))
            / f64::from(1u32 << self.quality.shift())
    }

    pub fn half_extent(&self, level: usize) -> f64 {
        self.cells as f64 / 2.0 * self.spacing(level)
    }

    /// Distance covered around the centre.
    pub fn extent(&self) -> f64 {
        self.half_extent(self.levels - 1)
    }

    /// Grid the shared centre snaps to: 512 m whatever the quality and the view (twice the
    /// low quality's coarsest spacing), so that the horizon is rebuilt as often.
    fn snap(&self) -> f64 {
        2.0 * LOW_SPACING_M * f64::from(1u32 << TOP_LEVEL)
    }

    /// Chunk columns along one side of level 0.
    fn l0_columns(&self) -> i32 {
        (2.0 * self.half_extent(0) / f64::from(CHUNK_SIZE)) as i32
    }
}

/// Figures shown in the HUD.
#[derive(Resource, Default, Clone, Debug)]
pub struct HorizonStats {
    pub levels: usize,
    pub triangles: usize,
    pub extent_m: f64,
    /// Levels drawn (the others lie beyond the curvature's visible range).
    pub shown_levels: usize,
    /// Visible range with the display curvature, capped by the extent, m.
    pub range_m: f64,
    /// Rebuilds waiting (0 when the displayed horizon is up to date).
    pub pending: usize,
}

/// A level's vertices, with a one-vertex margin for normals.
struct Heights {
    side: usize,
    v: Vec<HorizonVertex>,
    /// Highest vertex, m.
    max: f32,
    /// Ultra quality: the vertices of the lattice twice finer, without margin
    /// (`(2 · cells + 1)²`, row-major in z), for the colour texture.
    fine: Option<Vec<HorizonVertex>>,
}

impl Heights {
    #[inline]
    fn vertex(&self, i: i64, j: i64) -> &HorizonVertex {
        &self.v[(i + 1) as usize + self.side * (j + 1) as usize]
    }

    /// Drawn surface: the ground, or the water above it.
    #[inline]
    fn surf(&self, i: i64, j: i64) -> f32 {
        self.vertex(i, j).top()
    }
}

/// Linear colours of distant water and ice (block table).
#[derive(Clone, Copy, Debug)]
pub struct WaterColors {
    pub water: [f32; 3],
    pub ice: [f32; 3],
}

impl WaterColors {
    pub fn new(blocks: &nascio_chunk::Blocks) -> Self {
        let water = blocks
            .id("water")
            .map_or([0.1, 0.2, 0.4], |id| blocks.linear(id));
        Self {
            water,
            ice: blocks.id("ice").map_or(water, |id| blocks.linear(id)),
        }
    }
}

enum Kind {
    Full(u64),
    /// A level of the first horizon, at a stage of [`Horizon::stage`].
    Fill(u8),
    Mask,
}

/// Stages of a level of the first horizon: geometry with vertex colours (ultra quality,
/// before its texture's tiles), then final.
const STAGE_GEOMETRY: u8 = 1;
const STAGE_FINAL: u8 = 2;

/// The vertices of a level job: ready (a new hole), or to be taken from the tiles by the
/// worker (with the texture's when `true`).
enum HeightsFrom {
    Ready(Arc<Heights>),
    Tiles(Tiles, bool),
}

struct LevelResult {
    kind: Kind,
    level: usize,
    center: (i32, i32),
    /// `None`: a tile was missing (never once the tiles are all here).
    mesh: Option<Mesh>,
    triangles: usize,
    /// Colour texture of the level (ultra quality, full builds only).
    texture: Option<Image>,
    heights: Arc<Heights>,
    hole: Arc<BTreeSet<(i32, i32)>>,
}

/// A level whose mesh (and texture) went to the GPU's assets, ready to be shown.
struct Uploaded {
    level: usize,
    center: (i32, i32),
    triangles: usize,
    heights: Arc<Heights>,
    hole: Arc<BTreeSet<(i32, i32)>>,
    mesh: Handle<Mesh>,
    material: Option<MeshMaterial3d<CurvedMaterial>>,
}

/// Hands a finished level's mesh and texture to the assets (uploaded to the GPU at the end
/// of the frame).
fn upload(
    r: LevelResult,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    materials: &mut Assets<CurvedMaterial>,
    base: &Handle<CurvedMaterial>,
) -> Uploaded {
    // Ultra quality: a material of the level's own, with its new colour texture (swapped
    // with the mesh; the old ones go with their last handle).
    let material = r.texture.and_then(|image| {
        let mut m = materials.get(base)?.clone();
        m.extension.horizon = Some(images.add(image));
        Some(MeshMaterial3d(materials.add(m)))
    });
    Uploaded {
        level: r.level,
        center: r.center,
        triangles: r.triangles,
        heights: r.heights,
        hole: r.hole,
        // Results without a mesh are dropped before.
        mesh: meshes.add(r.mesh.unwrap_or_else(|| to_bevy_mesh(MeshData::default()))),
        material,
    }
}

#[derive(Resource)]
pub struct Horizon {
    cfg: HorizonConfig,
    colors: WaterColors,
    tx: Sender<LevelResult>,
    rx: Mutex<Receiver<LevelResult>>,
    entities: Vec<Option<Entity>>,
    triangles: Vec<usize>,
    /// Highest point of each displayed level, m.
    level_max: Vec<f32>,
    /// Displayed centre and level-0 hole.
    center: Option<(i32, i32)>,
    /// The camera left the displayed level 0 (a teleport): the horizon is hidden and the
    /// chunks show without waiting for a hole, until the horizon of the new centre is built.
    stale: bool,
    hole: Arc<BTreeSet<(i32, i32)>>,
    /// Bumped at each new displayed hole (the streamer looks at its columns again).
    pub hole_version: u64,
    /// Centre being built, its generation and finished levels.
    target: Option<(i32, i32)>,
    /// Tiles of the target, and whether its level jobs are started.
    target_tiles: BTreeSet<TileKey>,
    started: bool,
    generation: u64,
    pending: Vec<Option<LevelResult>>,
    /// The target's levels once all built: handed to the GPU one per frame, then shown
    /// together (a frame after the last one).
    staged: Vec<LevelResult>,
    uploaded: Vec<Uploaded>,
    l0_heights: Option<((i32, i32), Arc<Heights>)>,
    /// First horizon, filled level by level until every level is final (then `center`).
    filling: Option<(i32, i32)>,
    /// Stage of each level of `filling`: applied, and highest asked of the workers.
    stage: Vec<u8>,
    spawned: Vec<u8>,
    mask_in_flight: bool,
    mask_version: u64,
    last_mask: f64,
}

impl Horizon {
    pub fn new(cfg: HorizonConfig, colors: WaterColors) -> Self {
        let (tx, rx) = channel();
        let levels = cfg.levels;
        Self {
            cfg,
            colors,
            tx,
            rx: Mutex::new(rx),
            entities: vec![None; levels],
            triangles: vec![0; levels],
            level_max: vec![0.0; levels],
            center: None,
            stale: false,
            hole: Arc::default(),
            hole_version: 0,
            target: None,
            target_tiles: BTreeSet::new(),
            started: false,
            generation: 0,
            pending: Vec::new(),
            staged: Vec::new(),
            uploaded: Vec::new(),
            l0_heights: None,
            filling: None,
            stage: vec![0; levels],
            spawned: vec![0; levels],
            mask_in_flight: false,
            mask_version: u64::MAX,
            last_mask: f64::NEG_INFINITY,
        }
    }

    /// Colours of water and ice from the server's block table (network mode).
    /// Forgets every level (back to the menu): their entities go, the layout starts over.
    pub fn reset(&mut self, commands: &mut Commands) {
        let cfg = self.cfg.clone();
        self.reconfigure(cfg, commands);
    }

    /// Starts over with another layout (the view distance crossed to another first level).
    pub fn reconfigure(&mut self, cfg: HorizonConfig, commands: &mut Commands) {
        for e in self.entities.iter().flatten() {
            commands.entity(*e).despawn();
        }
        let version = self.hole_version + 1;
        *self = Self::new(cfg, self.colors);
        self.hole_version = version;
    }

    pub fn set_colors(&mut self, colors: WaterColors) {
        self.colors = colors;
    }

    /// Whether a horizon is on screen with its level 0 (not while the camera is outside it).
    pub fn is_displayed(&self) -> bool {
        self.shown_center().is_some() && !self.stale
    }

    /// Centre of the displayed horizon: the complete one, or the first one being filled once
    /// its level 0 shows.
    fn shown_center(&self) -> Option<(i32, i32)> {
        self.center.or(self
            .filling
            .filter(|_| self.stage.first().is_some_and(|&s| s > 0)))
    }

    /// Fills the first horizon around `center`: asks the tiles of every level, the coarsest
    /// first (geometry, then the ultra quality's textures), and builds each level as soon as
    /// its tiles are here.
    fn fill(
        &mut self,
        center: (i32, i32),
        tiles: &mut TileStore,
        workers: &Workers,
        streamer: &Streamer,
        now: f64,
    ) {
        let levels = self.cfg.levels;
        let geometry: Vec<BTreeSet<TileKey>> = (0..levels)
            .rev()
            .map(|level| level_tiles(&self.cfg, level, center))
            .collect();
        let texture: Vec<BTreeSet<TileKey>> = (0..levels)
            .rev()
            .map(|level| color_tiles(&self.cfg, level, center))
            .collect();
        let have_geometry: Vec<bool> = geometry
            .iter()
            .map(|keys| tiles.ensure(keys, workers, now))
            .collect();
        let have_texture: Vec<bool> = texture
            .iter()
            .map(|keys| tiles.ensure(keys, workers, now))
            .collect();
        for (k, level) in (0..levels).rev().enumerate() {
            if !have_geometry[k] || self.spawned[level] == STAGE_FINAL {
                continue;
            }
            let stage = if have_texture[k] {
                STAGE_FINAL
            } else if self.spawned[level] == 0 {
                STAGE_GEOMETRY
            } else {
                continue;
            };
            let mut keys = geometry[k].clone();
            if stage == STAGE_FINAL {
                keys.extend(texture[k].iter().copied());
            }
            let hole = if level == 0 {
                self.mask_version = streamer.version;
                self.last_mask = now;
                Arc::new(self.compute_hole(center, streamer))
            } else {
                Arc::default()
            };
            self.spawned[level] = stage;
            self.spawn_job(
                workers,
                Kind::Fill(stage),
                level,
                center,
                hole,
                HeightsFrom::Tiles(tiles.snapshot(&keys), stage == STAGE_FINAL),
            );
        }
    }

    /// Whether the displayed horizon leaves chunk column `key` to the chunks.
    pub fn has_hole(&self, key: (i32, i32)) -> bool {
        self.hole.contains(&key)
    }

    /// Chunk columns of level 0 that are meshed and in range: the streamer's, those within
    /// the square of level 0 (all of them when level 0 covers the view distance). A
    /// `BTreeSet`, so any future iteration over the hole is in a fixed order (audit F9; only
    /// membership is used today).
    fn compute_hole(&self, center: (i32, i32), streamer: &Streamer) -> BTreeSet<(i32, i32)> {
        let n = self.cfg.l0_columns();
        let first = (
            (f64::from(center.0) - self.cfg.half_extent(0)) as i32 / CHUNK_SIZE,
            (f64::from(center.1) - self.cfg.half_extent(0)) as i32 / CHUNK_SIZE,
        );
        let inside = |c: i32, f: i32| (c - f).rem_euclid(CHUNKS_PER_AXIS) < n;
        streamer
            .hole_columns()
            .filter(|k| inside(k.0, first.0) && inside(k.1, first.1))
            .collect()
    }

    fn spawn_job(
        &self,
        workers: &Workers,
        kind: Kind,
        level: usize,
        center: (i32, i32),
        hole: Arc<BTreeSet<(i32, i32)>>,
        heights: HeightsFrom,
    ) {
        let cfg = self.cfg.clone();
        let colors = self.colors;
        let tx = self.tx.clone();
        workers.pool.spawn(move || {
            let heights = match heights {
                HeightsFrom::Ready(h) => Some(h),
                HeightsFrom::Tiles(tiles, textured) => {
                    level_heights(&tiles, &cfg, level, center, textured).map(Arc::new)
                }
            };
            let Some(heights) = heights else {
                let _ = tx.send(LevelResult {
                    kind,
                    level,
                    center,
                    mesh: None,
                    triangles: 0,
                    texture: None,
                    heights: Arc::new(Heights {
                        side: 0,
                        v: Vec::new(),
                        max: 0.0,
                        fine: None,
                    }),
                    hole,
                });
                return;
            };
            let mesh = build_level(&cfg, colors, level, center, &heights, &hole);
            let triangles = mesh.indices.len() / 3;
            let texture = match (&kind, &heights.fine) {
                (Kind::Full(_) | Kind::Fill(_), Some(fine)) => {
                    Some(color_texture(colors, fine, 2 * cfg.cells + 1))
                }
                _ => None,
            };
            let _ = tx.send(LevelResult {
                kind,
                level,
                center,
                mesh: Some(to_bevy_mesh(mesh)),
                triangles,
                texture,
                heights,
                hole,
            });
        });
    }
}

/// Snapped centre for a camera position (`x`, `z` in `[0, WORLD_SIZE)`), a multiple of every
/// level's spacing. Not wrapped: the vertices must stay on the tiles' lattice.
fn snapped_center(cfg: &HorizonConfig, x: f64, z: f64) -> (i32, i32) {
    let snap = cfg.snap();
    let f = |v: f64| ((v / snap).round() * snap) as i32;
    (f(x), f(z))
}

/// Lattice index of a level's vertex `(0, 0)`, along x and z.
fn level_origin(cfg: &HorizonConfig, level: usize, center: (i32, i32)) -> (i64, i64) {
    let s = cfg.spacing(level);
    let half = cfg.half_extent(level);
    let o = |c: i32| ((f64::from(c) - half) / s).round() as i64;
    (o(center.0), o(center.1))
}

/// The tiles of tile level `level` covering lattice indices `lo..=hi` (x and z).
fn cover(level: u8, lo: (i64, i64), hi: (i64, i64)) -> BTreeSet<TileKey> {
    let (a, _) = TileKey::containing(level, lo.0, lo.1);
    let (b, _) = TileKey::containing(level, hi.0, hi.1);
    let mut set = BTreeSet::new();
    for j in a.j..=b.j {
        for i in a.i..=b.i {
            set.insert(TileKey { level, i, j });
        }
    }
    set
}

/// The tiles holding a level's vertices (margin included) for `center`.
fn level_tiles(cfg: &HorizonConfig, level: usize, center: (i32, i32)) -> BTreeSet<TileKey> {
    let n = cfg.cells as i64;
    let (oi, oj) = level_origin(cfg, level, center);
    cover(
        cfg.tile_level(level),
        (oi - 1, oj - 1),
        (oi + n + 1, oj + n + 1),
    )
}

/// The tiles of a level's colour texture for `center` (ultra quality; empty otherwise).
fn color_tiles(cfg: &HorizonConfig, level: usize, center: (i32, i32)) -> BTreeSet<TileKey> {
    let n = cfg.cells as i64;
    let (oi, oj) = level_origin(cfg, level, center);
    match cfg.color_tile_level(level) {
        Some(fine) => cover(fine, (2 * oi, 2 * oj), (2 * (oi + n), 2 * (oj + n))),
        None => BTreeSet::new(),
    }
}

/// The tiles holding every level's vertices and textures for `center`.
fn tiles_for(cfg: &HorizonConfig, center: (i32, i32)) -> BTreeSet<TileKey> {
    let mut set = BTreeSet::new();
    for level in 0..cfg.levels {
        set.append(&mut level_tiles(cfg, level, center));
        set.append(&mut color_tiles(cfg, level, center));
    }
    set
}

/// A level's vertices taken from the tiles (`None` if one is missing), with those of its
/// colour texture when `textured` (ultra quality). Run by the workers.
fn level_heights(
    tiles: &HashMap<TileKey, Arc<HorizonTile>>,
    cfg: &HorizonConfig,
    level: usize,
    center: (i32, i32),
    textured: bool,
) -> Option<Heights> {
    // Neighbouring vertices lie in the same tile: one lookup per tile run.
    let mut last: Option<(TileKey, &Arc<HorizonTile>)> = None;
    let mut vertex = |tile_level: u8, i: i64, j: i64| -> Option<HorizonVertex> {
        let (key, k) = TileKey::containing(tile_level, i, j);
        let tile = match last {
            Some((lk, t)) if lk == key => t,
            _ => {
                let t = tiles.get(&key)?;
                last = Some((key, t));
                t
            }
        };
        tile.vertices.get(k).copied()
    };
    let n = cfg.cells as i64;
    let side = cfg.cells + 3;
    let (oi, oj) = level_origin(cfg, level, center);
    let mut v = Vec::with_capacity(side * side);
    for j in -1..=n + 1 {
        for i in -1..=n + 1 {
            v.push(vertex(cfg.tile_level(level), oi + i, oj + j)?);
        }
    }
    let max = v
        .iter()
        .map(HorizonVertex::top)
        .fold(f32::NEG_INFINITY, f32::max);
    let fine = match cfg.color_tile_level(level).filter(|_| textured) {
        Some(fine_level) => {
            let m = 2 * n;
            let mut f = Vec::with_capacity(((m + 1) * (m + 1)) as usize);
            for j in 0..=m {
                for i in 0..=m {
                    f.push(vertex(fine_level, 2 * oi + i, 2 * oj + j)?);
                }
            }
            Some(f)
        }
        None => None,
    };
    Some(Heights { side, v, max, fine })
}

/// Material channel `y` of the ultra quality's vertices: their colour comes from the level's
/// texture, sampled at UV_1 (`curvature.wesl`).
pub const HORIZON_TEXTURE: f32 = -2.0;

/// Linear colour and material kind drawn at a horizon vertex.
fn vertex_color(colors: WaterColors, vx: &HorizonVertex) -> ([f32; 3], f32) {
    let linear = |c: [u8; 3]| c.map(|c| nascio_chunk::block::srgb_to_linear(f32::from(c) / 255.0));
    match vx.surface {
        Surface::Ice => (colors.ice, MATERIAL_GROUND),
        // Opaque water: its colour lays the water over the bottom's by depth.
        Surface::Water => (
            water_color(
                colors.water,
                linear(vx.color),
                f64::from(vx.water - vx.height),
            ),
            MATERIAL_WATER,
        ),
        Surface::Ground => (linear(vx.color), MATERIAL_GROUND),
    }
}

/// Colour texture of a level (ultra quality): one texel per vertex of the lattice twice finer
/// (`side²`, texel centres on the vertices), sRGB, with every mip level averaged in linear
/// space, sampled with linear and anisotropic filtering: far away a pixel reads the mean
/// colour of the cells it covers instead of one of them.
fn color_texture(colors: WaterColors, fine: &[HorizonVertex], side: usize) -> Image {
    // Linear to sRGB bytes by a table of 4 096 steps (rendering only: no exact maths needed;
    // the exact `powf` of every texel cost a quarter of a second per level).
    static SRGB: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let table = SRGB.get_or_init(|| {
        (0..4096)
            .map(|k| nascio_chunk::horizon::linear_to_srgb8(k as f32 / 4095.0))
            .collect()
    });
    let srgb = |c: f32| table[(c.clamp(0.0, 1.0) * 4095.0 + 0.5) as usize];
    let mut level: Vec<[f32; 3]> = fine.iter().map(|v| vertex_color(colors, v).0).collect();
    let (mut w, mut h) = (side, side);
    let mut data = Vec::new();
    let mut mips = 0;
    loop {
        for c in &level {
            let [r, g, b] = c.map(srgb);
            data.extend_from_slice(&[r, g, b, 255]);
        }
        mips += 1;
        if w == 1 && h == 1 {
            break;
        }
        // Next level: (w / 2) × (h / 2), each texel the mean of the 2 × 2 (the last row or
        // column of an odd size folded in by clamping).
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            for x in 0..nw {
                let mut sum = [0.0f32; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let c = level[(2 * x + dx).min(w - 1) + w * (2 * y + dy).min(h - 1)];
                    for k in 0..3 {
                        sum[k] += c[k];
                    }
                }
                next.push(sum.map(|v| v / 4.0));
            }
        }
        (level, w, h) = (next, nw, nh);
    }
    let mut image = Image::new_uninit(
        bevy::render::render_resource::Extent3d {
            width: side as u32,
            height: side as u32,
            depth_or_array_layers: 1,
        },
        bevy::render::render_resource::TextureDimension::D2,
        bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
        bevy::asset::RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = mips;
    image.data = Some(data);
    image.sampler = bevy::image::ImageSampler::Descriptor(bevy::image::ImageSamplerDescriptor {
        address_mode_u: bevy::image::ImageAddressMode::ClampToEdge,
        address_mode_v: bevy::image::ImageAddressMode::ClampToEdge,
        mag_filter: bevy::image::ImageFilterMode::Linear,
        min_filter: bevy::image::ImageFilterMode::Linear,
        mipmap_filter: bevy::image::ImageFilterMode::Linear,
        anisotropy_clamp: 16,
        ..Default::default()
    });
    image
}

/// Mesh of one level, vertices relative to the shared centre. Only the vertices of the quads
/// drawn are emitted: none in the square of the inner level, nor in level 0's chunk hole.
fn build_level(
    cfg: &HorizonConfig,
    colors: WaterColors,
    level: usize,
    center: (i32, i32),
    h: &Heights,
    hole: &BTreeSet<(i32, i32)>,
) -> MeshData {
    let n = cfg.cells as i64;
    let nu = cfg.cells;
    let s = cfg.spacing(level);
    let half = cfg.half_extent(level);
    let inner = half / 2.0;
    // Quads drawn, row-major in z. Level 0's quads lie each in one chunk column (the centre
    // and the level's corner are multiples of the chunk size, a multiple of the spacing): the
    // hole is looked up once per column.
    let mut drawn = vec![true; nu * nu];
    if level == 0 {
        let per = (f64::from(CHUNK_SIZE) / s).round() as usize;
        let cols = nu.div_ceil(per);
        let first = |c: i32| f64::from(c) - half;
        let key = |k: usize, c: i32| {
            let m = wrap_f64(first(c) + (k as f64 + 0.5) * f64::from(CHUNK_SIZE));
            (m / f64::from(CHUNK_SIZE)) as i32 % CHUNKS_PER_AXIS
        };
        let holed: Vec<bool> = (0..cols * cols)
            .map(|k| hole.contains(&(key(k % cols, center.0), key(k / cols, center.1))))
            .collect();
        for j in 0..nu {
            for i in 0..nu {
                drawn[i + nu * j] = !holed[i / per + cols * (j / per)];
            }
        }
    } else {
        for j in 0..nu {
            for i in 0..nu {
                let (rx, rz) = (-half + i as f64 * s, -half + j as f64 * s);
                if rx >= -inner && rx + s <= inner && rz >= -inner && rz + s <= inner {
                    drawn[i + nu * j] = false;
                }
            }
        }
    }
    let emitted = |i: i64, j: i64| -> bool {
        i >= 0 && j >= 0 && i < n && j < n && drawn[i as usize + nu * j as usize]
    };

    let textured = h.fine.is_some();
    // Texture coordinate of lattice index `i` (the texel of the fine vertex `2i`).
    let tex = |i: i64| ((2 * i) as f32 + 0.5) / (2 * nu + 1) as f32;
    let mut m = MeshData::default();
    // Index of each lattice vertex in the mesh, once a drawn quad uses it.
    let side = nu + 1;
    let mut index = vec![u32::MAX; side * side];
    let mut vertex = |m: &mut MeshData, i: i64, j: i64| -> u32 {
        let slot = &mut index[i as usize + side * j as usize];
        if *slot != u32::MAX {
            return *slot;
        }
        *slot = m.positions.len() as u32;
        let vx = h.vertex(i, j);
        let dx = f64::from(h.surf(i + 1, j) - h.surf(i - 1, j)) / (2.0 * s);
        let dz = f64::from(h.surf(i, j + 1) - h.surf(i, j - 1)) / (2.0 * s);
        let len = (dx * dx + 1.0 + dz * dz).sqrt();
        let normal = [(-dx / len) as f32, (1.0 / len) as f32, (-dz / len) as f32];
        let (c, kind) = vertex_color(colors, vx);
        let (color, material) = if textured {
            ([1.0; 4], [kind, HORIZON_TEXTURE])
        } else {
            ([c[0], c[1], c[2], 1.0], [kind, NO_TEXTURE])
        };
        if textured {
            m.uv.push([tex(i), tex(j)]);
        }
        m.positions.push([
            (-half + i as f64 * s) as f32,
            h.surf(i, j),
            (-half + j as f64 * s) as f32,
        ]);
        m.normals.push(normal);
        m.colors.push(color);
        m.material.push(material);
        *slot
    };
    let skirt = (4.0 * s + 20.0) as f32;
    for j in 0..n {
        for i in 0..n {
            if !emitted(i, j) {
                continue;
            }
            let (a, b, c, d) = (
                vertex(&mut m, i, j),
                vertex(&mut m, i + 1, j),
                vertex(&mut m, i, j + 1),
                vertex(&mut m, i + 1, j + 1),
            );
            m.indices.extend_from_slice(&[a, c, b, b, c, d]);
            // Skirts along edges with no neighbour quad.
            for (ni, nj, e0, e1) in [
                (i - 1, j, a, c),
                (i + 1, j, b, d),
                (i, j - 1, a, b),
                (i, j + 1, c, d),
            ] {
                // Water is flat: no crack to hide, and a skirt would show through the
                // translucent chunk water next to the hole.
                let wet = |e: u32| m.material[e as usize][0] == MATERIAL_WATER;
                if emitted(ni, nj) || (wet(e0) && wet(e1)) {
                    continue;
                }
                let base = m.positions.len() as u32;
                for e in [e0, e1] {
                    let p = m.positions[e as usize];
                    let col = m.colors[e as usize];
                    let material = m.material[e as usize];
                    let normal = m.normals[e as usize];
                    if textured {
                        let uv = m.uv[e as usize];
                        m.uv.push(uv);
                    }
                    m.positions.push([p[0], p[1] - skirt, p[2]]);
                    m.material.push(material);
                    m.normals.push(normal);
                    m.colors
                        .push([col[0] * 0.7, col[1] * 0.7, col[2] * 0.7, col[3]]);
                }
                m.indices
                    .extend_from_slice(&[e0, e1, base + 1, e0, base + 1, base]);
            }
        }
    }
    m
}

/// Material of the horizon: double-sided so skirts show from either side.
#[derive(Resource)]
pub struct HorizonMaterial(pub Handle<CurvedMaterial>);

/// Requests rebuilds, applies finished levels, publishes stats.
#[allow(clippy::too_many_arguments)]
pub fn update_horizon(
    mut commands: Commands,
    mut horizon: ResMut<Horizon>,
    mut stats: ResMut<HorizonStats>,
    streamer: Res<Streamer>,
    workers: Res<Workers>,
    tiles: Option<ResMut<TileStore>>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    origin: Res<crate::fly::RenderOrigin>,
    material: Res<HorizonMaterial>,
    time: Res<Time<Real>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<CurvedMaterial>>,
    mut vis: Query<&mut Visibility>,
) {
    // Network mode: no tiles before the connection.
    let Some(mut tiles) = tiles else { return };
    let h = &mut *horizon;
    let now = time.elapsed_secs_f64();
    // The layout follows the view distance (level 0 covers it).
    let wanted = HorizonConfig::for_view(settings.view_distance_m, settings.horizon_quality);
    if (wanted.first_level, wanted.quality) != (h.cfg.first_level, h.cfg.quality) {
        h.reconfigure(wanted, &mut commands);
    }

    // 1. Results.
    let results: Vec<LevelResult> = h.rx.lock().expect("channel").try_iter().collect();
    let mut apply = Vec::new();
    for r in results {
        // A tile went missing (never once they are all here): the build starts over.
        if r.mesh.is_none() {
            match r.kind {
                Kind::Full(g) if g == h.generation && Some(r.center) == h.target => {
                    h.target = None;
                    h.started = false;
                    h.pending.clear();
                }
                Kind::Fill(_) if Some(r.center) == h.filling => {
                    h.spawned[r.level] = h.stage[r.level];
                }
                Kind::Mask => h.mask_in_flight = false,
                _ => {}
            }
            continue;
        }
        match r.kind {
            Kind::Full(g) if g == h.generation && Some(r.center) == h.target => {
                let level = r.level;
                h.pending[level] = Some(r);
            }
            Kind::Fill(stage) if Some(r.center) == h.filling && stage > h.stage[r.level] => {
                h.stage[r.level] = stage;
                apply.push(r);
            }
            Kind::Mask => {
                h.mask_in_flight = false;
                // Built on level 0's current vertices only (a level of the first horizon may
                // have replaced them meanwhile: the hole is looked at again).
                let current = h
                    .l0_heights
                    .as_ref()
                    .is_some_and(|(c, v)| *c == r.center && Arc::ptr_eq(v, &r.heights));
                if h.target.is_none() && current {
                    apply.push(r);
                } else {
                    h.mask_version = u64::MAX;
                }
            }
            Kind::Full(_) | Kind::Fill(_) => {}
        }
    }
    if h.target.is_some() && !h.pending.is_empty() && h.pending.iter().all(Option::is_some) {
        h.staged.extend(h.pending.drain(..).flatten());
    }
    // The first horizon's levels and new holes show at once; the target's levels go to the
    // GPU one per frame (all at once took about 100 ms), and show together a frame later.
    let mut ready: Vec<Uploaded> = apply
        .into_iter()
        .map(|r| upload(r, &mut meshes, &mut images, &mut materials, &material.0))
        .collect();
    if !h.staged.is_empty() {
        let r = h.staged.remove(0);
        let u = upload(r, &mut meshes, &mut images, &mut materials, &material.0);
        h.uploaded.push(u);
    } else if !h.uploaded.is_empty() {
        ready.append(&mut h.uploaded);
        h.center = h.target.take();
    }
    for r in ready {
        if r.level == 0 {
            h.hole = r.hole.clone();
            h.hole_version += 1;
            h.l0_heights = Some((r.center, r.heights.clone()));
        }
        h.triangles[r.level] = r.triangles;
        h.level_max[r.level] = r.heights.max;
        let anchor = Anchor {
            x: r.center.0,
            y: 0,
            z: r.center.1,
        };
        let bundle = (
            Mesh3d(r.mesh),
            anchor,
            Transform::from_translation(origin.translation(anchor.x, 0, anchor.z)),
        );
        let textured = r.material;
        match h.entities[r.level] {
            Some(e) => {
                let mut entity = commands.entity(e);
                entity.insert(bundle);
                if let Some(m) = textured {
                    entity.insert(m);
                }
            }
            None => {
                let e = commands
                    .spawn((
                        bundle,
                        textured.unwrap_or_else(|| MeshMaterial3d(material.0.clone())),
                        Visibility::Inherited,
                        // Lowered by the display curvature: the flat bounds are wrong, and the
                        // levels surround the camera anyway.
                        NoFrustumCulling,
                        // Far beyond the shadow cascades; the chunks cast the near shadows.
                        bevy::light::NotShadowCaster,
                    ))
                    .id();
                h.entities[r.level] = Some(e);
            }
        }
    }

    // A camera outside the displayed level 0 (a teleport) has no hole to show its chunks in:
    // the old horizon goes until the new one is built, and the chunks show as they come.
    h.stale = h.center.or(h.filling).is_some_and(|c| {
        let half = h.cfg.half_extent(0);
        nascio_core::torus::delta_f64(f64::from(c.0), cam.pos.x).abs() > half
            || nascio_core::torus::delta_f64(f64::from(c.1), cam.pos.z).abs() > half
    });

    // 2. Visibility: with the display curvature, a level whose nearest point lies beyond the
    // visible range of the highest displayed point is entirely below the horizon.
    let range = match settings.curvature_radius_m {
        Some(r) => {
            let top = h.level_max.iter().copied().fold(0.0, f32::max);
            visible_range(r, cam.pos.y, f64::from(top))
        }
        None => f64::INFINITY,
    };
    let mut shown_levels = 0;
    for (level, e) in h.entities.iter().enumerate() {
        let near = if level == 0 {
            0.0
        } else {
            // The camera is at most half a snap step from the centre (per axis).
            h.cfg.half_extent(level - 1) - h.cfg.snap()
        };
        let show = settings.horizon && !h.stale && near <= range;
        let target_vis = if show {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if let Some(e) = e {
            shown_levels += usize::from(show);
            if let Ok(mut v) = vis.get_mut(*e)
                && *v != target_vis
            {
                *v = target_vis;
            }
        }
    }

    // 3. Requests: the first horizon level by level; then, when the centre moves, the tiles
    // of the target centre, and its levels once they are all here.
    tiles.poll();
    if settings.horizon && h.center.is_none() {
        let desired = snapped_center(&h.cfg, cam.pos.x, cam.pos.z);
        let center = *h.filling.get_or_insert(desired);
        h.fill(center, &mut tiles, &workers, &streamer, now);
        if h.stage.iter().all(|&s| s == STAGE_FINAL) {
            tiles.trim(&tiles_for(&h.cfg, center));
            h.center = h.filling.take();
        }
    } else if settings.horizon {
        let desired = snapped_center(&h.cfg, cam.pos.x, cam.pos.z);
        let building = h.target.or(h.center);
        if building != Some(desired) {
            h.staged.clear();
            h.uploaded.clear();
            h.generation += 1;
            h.target = Some(desired);
            h.target_tiles = tiles_for(&h.cfg, desired);
            h.started = false;
            h.pending = (0..h.cfg.levels).map(|_| None).collect();
        }
        if let Some(target) = h.target
            && !h.started
            && tiles.ensure(&h.target_tiles, &workers, now)
        {
            // The workers take the vertices from the tiles (it cost the frame 300 ms).
            h.started = true;
            let snapshot = tiles.snapshot(&h.target_tiles);
            tiles.trim(&h.target_tiles);
            let hole = Arc::new(h.compute_hole(target, &streamer));
            h.mask_version = streamer.version;
            h.last_mask = now;
            for level in 0..h.cfg.levels {
                h.spawn_job(
                    &workers,
                    Kind::Full(h.generation),
                    level,
                    target,
                    hole.clone(),
                    HeightsFrom::Tiles(snapshot.clone(), true),
                );
            }
        }
    }
    if settings.horizon
        && h.target.is_none()
        && !h.mask_in_flight
        && streamer.version != h.mask_version
        && now - h.last_mask >= h.cfg.mask_interval_s
        && let (Some(center), Some((hc, heights))) = (h.shown_center(), h.l0_heights.clone())
        && hc == center
    {
        let hole = h.compute_hole(center, &streamer);
        h.mask_version = streamer.version;
        h.last_mask = now;
        if *h.hole != hole {
            h.mask_in_flight = true;
            h.spawn_job(
                &workers,
                Kind::Mask,
                0,
                center,
                Arc::new(hole),
                HeightsFrom::Ready(heights),
            );
        }
    }

    let built = h.stage.iter().filter(|&&s| s > 0).count();
    stats.levels = if h.center.is_some() {
        h.cfg.levels
    } else {
        built
    };
    stats.triangles = h.triangles.iter().sum();
    stats.extent_m = if settings.horizon && (h.center.is_some() || built > 0) {
        h.cfg.extent()
    } else {
        0.0
    };
    stats.shown_levels = shown_levels;
    stats.range_m = range.min(stats.extent_m);
    stats.pending = usize::from(h.target.is_some() || h.filling.is_some())
        + usize::from(h.mask_in_flight)
        + usize::from(settings.horizon && streamer.version != h.mask_version);
}

/// The level-0 hole must contain every chunk the view distance can show; the levels must lie
/// on the tiles' lattice.
pub fn check_layout(cfg: &HorizonConfig) {
    let reach = HorizonConfig::for_view(crate::fly::VIEW_MAX, cfg.quality).reach();
    assert!(
        reach >= f64::from(crate::fly::VIEW_MAX),
        "horizon level 0 ({reach} m) must cover the maximum view distance"
    );
    assert!(
        2.0 * cfg.extent() < WORLD_SIZE_F64,
        "horizon wraps around the torus"
    );
    for level in 0..cfg.levels {
        let s = cfg.spacing(level);
        assert_eq!(
            s,
            nascio_chunk::horizon::spacing(cfg.tile_level(level)),
            "level {level} and its tiles"
        );
        assert!(
            u32::from(cfg.tile_level(level)) < u32::from(nascio_chunk::horizon::MAX_LEVELS),
            "level {level}: no such tile level"
        );
        assert!(
            cfg.snap() % s == 0.0 && cfg.half_extent(level) % s == 0.0,
            "level {level} is off the tiles' lattice"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Level 0 covers the view distance: cells of 16 m / 2^q up to 2 048 m, of 32 m / 2^q up
    /// to 4 096 m; the coarsest level stays of 256 m / 2^q, each level covers the same square
    /// whatever the quality, and every layout is valid.
    #[test]
    fn the_layout_follows_the_view_distance_and_the_quality() {
        for quality in HorizonQuality::ALL {
            let k = f64::from(1u32 << quality.shift());
            for (view, first, levels) in [
                (128.0, 0, 5),
                (2_048.0, 0, 5),
                (2_049.0, 1, 4),
                (4_096.0, 1, 4),
            ] {
                let c = HorizonConfig::for_view(view, quality);
                let low = HorizonConfig::for_view(view, HorizonQuality::Low);
                assert_eq!((c.first_level, c.levels), (first, levels), "{view} m");
                assert!(c.reach() >= f64::from(view), "{view} m: {}", c.reach());
                assert_eq!(c.spacing(c.levels - 1), 256.0 / k);
                assert_eq!(
                    c.color_tile_level(0).map(nascio_chunk::horizon::spacing),
                    quality.color_texture().then(|| c.spacing(0) / 2.0)
                );
                assert_eq!(c.spacing(0), low.spacing(0) / k);
                for level in 0..c.levels {
                    assert_eq!(c.half_extent(level), low.half_extent(level));
                }
                check_layout(&c);
            }
        }
    }

    #[test]
    fn qualities_read_from_the_settings_file() {
        #[derive(serde::Deserialize)]
        struct S {
            q: HorizonQuality,
        }
        let s: S = toml::from_str("q = \"ultra\"").unwrap();
        assert_eq!(s.q, HorizonQuality::Ultra);
        assert_eq!("high".parse::<HorizonQuality>(), Ok(HorizonQuality::High));
    }

    /// Time and size of every level's mesh at each quality, on a synthetic relief with the
    /// level-0 hole of a 2 048 m view (`cargo test -p nascio-viewer --release -- --ignored
    /// --nocapture mesh_cost`).
    #[test]
    #[ignore]
    fn mesh_cost() {
        let colors = WaterColors {
            water: [0.1, 0.2, 0.4],
            ice: [0.9, 0.9, 0.9],
        };
        for quality in HorizonQuality::ALL {
            let cfg = HorizonConfig::for_view(2_048.0, quality);
            let center = (51_200, 51_200);
            let r = 2_048 / CHUNK_SIZE;
            let c = (center.0 / CHUNK_SIZE, center.1 / CHUNK_SIZE);
            let hole: BTreeSet<(i32, i32)> = (-r..=r)
                .flat_map(|dz| (-r..=r).map(move |dx| (dx, dz)))
                .filter(|(dx, dz)| dx * dx + dz * dz <= r * r)
                .map(|(dx, dz)| (c.0 + dx, c.1 + dz))
                .collect();
            let (mut ms, mut tris, mut verts, mut texture_bytes) = (Vec::new(), 0, 0, 0);
            for level in 0..cfg.levels {
                let side = cfg.cells + 3;
                let v = (0..side * side)
                    .map(|k| {
                        let (i, j) = ((k % side) as f32, (k / side) as f32);
                        let h = 300.0 + 80.0 * (i * 0.05).sin() * (j * 0.07).cos();
                        HorizonVertex {
                            height: h,
                            water: 0.0,
                            surface: Surface::Ground,
                            color: [90, 120, 60],
                        }
                    })
                    .collect();
                let fine = quality.color_texture().then(|| {
                    let fs = 2 * cfg.cells + 1;
                    (0..fs * fs)
                        .map(|k| HorizonVertex {
                            height: 300.0,
                            water: 0.0,
                            surface: Surface::Ground,
                            color: [(k % 251) as u8, 120, 60],
                        })
                        .collect()
                });
                let h = Heights {
                    side,
                    v,
                    max: 380.0,
                    fine,
                };
                let t = std::time::Instant::now();
                let m = build_level(&cfg, colors, level, center, &h, &hole);
                if let Some(fine) = &h.fine {
                    let img = color_texture(colors, fine, 2 * cfg.cells + 1);
                    texture_bytes += img.data.as_ref().map_or(0, Vec::len);
                }
                ms.push(t.elapsed().as_secs_f64() * 1e3);
                tris += m.indices.len() / 3;
                verts += m.positions.len();
            }
            let uv = if quality.color_texture() { 8 } else { 0 };
            let bytes = verts * (12 + 12 + 16 + 8 + uv);
            println!(
                "{quality:?}: {} cells, levels {:?} ms, {} k triangles, {} k vertices, about {} MB of vertices, {} MB of textures",
                cfg.cells,
                ms.iter().map(|m| m.round() as i64).collect::<Vec<_>>(),
                tris / 1000,
                verts / 1000,
                bytes >> 20,
                texture_bytes >> 20
            );
        }
    }
}
