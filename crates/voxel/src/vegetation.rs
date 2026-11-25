//! Vegetation: plant species described in TOML (`[[voxel.species]]`), placed by biome
//! (`[[voxel.vegetation]]`). The world is cut into square cells (`plant_cell_m`); each cell
//! holds at most one plant, at a position, with a chance, a size and an orientation drawn from a
//! hash of the cell, so every chunk finds the same plants, across the seam included. A plant
//! may overhang the neighbouring chunks.
//!
//! A species names a shape (a model builder) and its parameters; the models are built once per
//! species and per height ([`SpeciesModels`]).

use nascio_core::fmath::DetMath;
use nascio_world::rng::mix64;
use serde::{Deserialize, Serialize};

use crate::block::{BlockId, Blocks};

/// Plants of one biome (`[[voxel.vegetation]]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BiomePlants {
    /// Biome name, as in `nascio_world::biomes::NAMES`.
    pub biome: String,
    /// Share of the cells that hold a plant (0 to 1).
    pub density: f64,
    /// Species ([`Species::name`]), drawn evenly; unknown names are ignored.
    pub plants: Vec<String>,
}

pub fn default_vegetation() -> Vec<BiomePlants> {
    [
        ("lake", 0.04, "spruce"),
        ("tundra", 0.01, "spruce"),
        ("boreal forest", 0.33, "spruce"),
        ("temperate forest", 0.30, "spruce"),
        ("mediterranean", 0.09, "spruce"),
        ("steppe", 0.02, "spruce"),
        ("hot desert", 0.03, "cactus"),
        ("savanna", 0.04, "spruce"),
        ("tropical rainforest", 0.45, "spruce"),
        ("mangrove", 0.22, "spruce"),
        ("marsh", 0.06, "spruce"),
    ]
    .into_iter()
    .map(|(biome, density, plant)| BiomePlants {
        biome: biome.into(),
        density,
        plants: vec![plant.into()],
    })
    .collect()
}

/// Model builder of a species.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    /// Narrow cone of alternating branch layers over a bare trunk (spruce, fir).
    Conic,
    /// A bare column (cactus).
    Column,
    /// Tiered spruce: a short root flare, then tiers of a wooden whorl under a layer of
    /// cross-shaped tufts at the branch tips (some drooping), a dense upper crown and a thin
    /// spire; the crown narrows from `crown_radius_m` at its base to nothing at the top.
    Tiered,
}

impl Shape {
    /// Every shape (the structure workshop lists them).
    pub const ALL: [Shape; 3] = [Shape::Conic, Shape::Column, Shape::Tiered];
}

/// Ground a species needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ground {
    /// Soil (not sand nor gravel), below the tree line: trees.
    Soil,
    /// Sand: desert plants.
    Sand,
}

impl Ground {
    /// Every ground (the structure workshop lists them).
    pub const ALL: [Ground; 2] = [Ground::Soil, Ground::Sand];
}

/// A plant species (`[[voxel.species]]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Species {
    pub name: String,
    pub shape: Shape,
    pub ground: Ground,
    /// Height of a plant of size factor 1, blocks above the ground.
    pub height_m: f64,
    /// The size factor is drawn in `[1 − jitter, 1 + jitter]`; it scales height and crown.
    pub size_jitter: f64,
    /// Bare trunk under the crown, share of the height.
    pub trunk_share: f64,
    /// Crown radius at its widest, for size factor 1, m.
    pub crown_radius_m: f64,
    /// Conic crowns: the cone's apex sits this share of the height above the tip, which
    /// shortens the thin spike at the top (0: pointed cone).
    #[serde(default)]
    pub apex_share: f64,
    /// Side of the square trunk, blocks.
    pub trunk_width: i32,
    /// Tiered crowns: blocks from one tier to the next (a tier is a whorl and a tuft layer).
    #[serde(
        default = "default_tier_gap",
        skip_serializing_if = "is_default_tier_gap"
    )]
    pub tier_gap: i32,
    /// Tiered crowns: share of the height filled densely under the spire.
    #[serde(
        default = "default_dense_share",
        skip_serializing_if = "is_default_dense_share"
    )]
    pub dense_share: f64,
    /// Tiered crowns: tufts per metre of the rim of a tuft layer.
    #[serde(
        default = "default_tuft_density",
        skip_serializing_if = "is_default_tuft_density"
    )]
    pub tuft_density: f64,
    /// Trunk block, and crown block (none: no crown), named as in the registry.
    pub log: String,
    #[serde(default)]
    pub leaves: Option<String>,
}

fn default_tier_gap() -> i32 {
    2
}

fn is_default_tier_gap(v: &i32) -> bool {
    *v == default_tier_gap()
}

fn default_dense_share() -> f64 {
    0.33
}

fn is_default_dense_share(v: &f64) -> bool {
    *v == default_dense_share()
}

fn default_tuft_density() -> f64 {
    0.25
}

fn is_default_tuft_density(v: &f64) -> bool {
    *v == default_tuft_density()
}

/// Accepted range of each numeric field of [`Species`] (what [`Species::validate`] checks).
pub mod bounds {
    use std::ops::RangeInclusive;

    pub const HEIGHT_M: RangeInclusive<f64> = 1.0..=200.0;
    pub const SIZE_JITTER: RangeInclusive<f64> = 0.0..=0.9;
    pub const TRUNK_SHARE: RangeInclusive<f64> = 0.0..=1.0;
    pub const CROWN_RADIUS_M: RangeInclusive<f64> = 0.0..=30.0;
    pub const APEX_SHARE: RangeInclusive<f64> = 0.0..=1.0;
    pub const TRUNK_WIDTH: RangeInclusive<i32> = 1..=super::MAX_TRUNK_WIDTH;
    pub const TIER_GAP: RangeInclusive<i32> = 1..=8;
    pub const DENSE_SHARE: RangeInclusive<f64> = 0.0..=1.0;
    pub const TUFT_DENSITY: RangeInclusive<f64> = 0.0..=2.0;
}

impl Species {
    /// Checks the parameters and that the blocks exist; the error names the first bad field.
    pub fn validate(&self, blocks: &Blocks) -> Result<(), String> {
        let range = |name: &str, v: f64, r: std::ops::RangeInclusive<f64>| {
            if r.contains(&v) {
                Ok(())
            } else {
                Err(format!(
                    "{name} = {v} is outside {}..={}",
                    r.start(),
                    r.end()
                ))
            }
        };
        range("height_m", self.height_m, bounds::HEIGHT_M)?;
        range("size_jitter", self.size_jitter, bounds::SIZE_JITTER)?;
        range("trunk_share", self.trunk_share, bounds::TRUNK_SHARE)?;
        range(
            "crown_radius_m",
            self.crown_radius_m,
            bounds::CROWN_RADIUS_M,
        )?;
        range("apex_share", self.apex_share, bounds::APEX_SHARE)?;
        range("dense_share", self.dense_share, bounds::DENSE_SHARE)?;
        range("tuft_density", self.tuft_density, bounds::TUFT_DENSITY)?;
        for (name, v, r) in [
            ("trunk_width", self.trunk_width, bounds::TRUNK_WIDTH),
            ("tier_gap", self.tier_gap, bounds::TIER_GAP),
        ] {
            if !r.contains(&v) {
                return Err(format!(
                    "{name} = {v} is outside {}..={}",
                    r.start(),
                    r.end()
                ));
            }
        }
        if self.name.trim().is_empty() {
            return Err("name is empty".into());
        }
        if blocks.id(&self.log).is_none() {
            return Err(format!("log: no block {}", self.log));
        }
        if let Some(l) = &self.leaves
            && blocks.id(l).is_none()
        {
            return Err(format!("leaves: no block {l}"));
        }
        Ok(())
    }
}

pub fn default_species() -> Vec<Species> {
    vec![
        Species {
            name: "spruce".into(),
            shape: Shape::Conic,
            ground: Ground::Soil,
            height_m: 24.0,
            size_jitter: 0.3,
            trunk_share: 0.12,
            crown_radius_m: 3.0,
            apex_share: 0.15,
            trunk_width: 1,
            tier_gap: default_tier_gap(),
            dense_share: default_dense_share(),
            tuft_density: default_tuft_density(),
            log: "spruce_log".into(),
            leaves: Some("spruce_leaves".into()),
        },
        Species {
            name: "cactus".into(),
            shape: Shape::Column,
            ground: Ground::Sand,
            height_m: 3.0,
            size_jitter: 0.3,
            trunk_share: 1.0,
            crown_radius_m: 0.0,
            apex_share: 0.0,
            trunk_width: 1,
            tier_gap: default_tier_gap(),
            dense_share: default_dense_share(),
            tuft_density: default_tuft_density(),
            log: "cactus".into(),
            leaves: None,
        },
    ]
}

/// Role of a model block; where two plants overlap, the greater wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Leaves,
    Log,
}

/// A model block: offset from the trunk's first block (`dy = 0` on the block above the
/// ground; the trunk covers `0..trunk_width` in `dx` and `dz`) and role.
pub type ModelBlock = (i32, i32, i32, Part);

/// Largest accepted trunk width, blocks.
pub const MAX_TRUNK_WIDTH: i32 = 3;

/// The models of one species, built once, and its resolved blocks.
#[derive(Clone, Debug)]
pub struct SpeciesModels {
    pub name: String,
    pub ground: Ground,
    pub log: BlockId,
    pub leaves: Option<BlockId>,
    pub trunk_width: i32,
    target: f64,
    jitter: f64,
    /// Height of `models[0]`.
    min_height: i32,
    models: Vec<Vec<ModelBlock>>,
}

impl SpeciesModels {
    /// Resolves and builds a species; `None` if a block is missing from the registry or a
    /// parameter is out of range.
    pub fn new(s: &Species, blocks: &Blocks) -> Option<Self> {
        s.validate(blocks).ok()?;
        let log = blocks.id(&s.log)?;
        let leaves = match &s.leaves {
            Some(n) => Some(blocks.id(n)?),
            None => None,
        };
        let h = |f: f64| ((s.height_m * f).round() as i32).max(1);
        let (lo, hi) = (h(1.0 - s.size_jitter), h(1.0 + s.size_jitter));
        let seed = s
            .name
            .bytes()
            .fold(0x5eed_u64, |a, b| mix64(a ^ u64::from(b)));
        let models = (lo..=hi)
            .map(|height| build(s, height, leaves.is_some(), seed))
            .collect();
        Some(Self {
            name: s.name.clone(),
            ground: s.ground,
            log,
            leaves,
            trunk_width: s.trunk_width,
            target: s.height_m,
            jitter: s.size_jitter,
            min_height: lo,
            models,
        })
    }

    /// Whether the species is a tree (on soil, below the tree line).
    pub fn is_tree(&self) -> bool {
        self.ground == Ground::Soil
    }

    /// Height of a plant whose size draw is `size` in `[0, 1)`.
    pub fn height(&self, size: f64) -> i32 {
        let f = 1.0 - self.jitter + 2.0 * self.jitter * size;
        let max = self.min_height + self.models.len() as i32 - 1;
        ((self.target * f).round() as i32).clamp(self.min_height, max)
    }

    /// Model of a plant of this height (unrotated).
    pub fn model(&self, height: i32) -> &[ModelBlock] {
        let k = (height - self.min_height).clamp(0, self.models.len() as i32 - 1);
        &self.models[k as usize]
    }

    /// Block of a part.
    pub fn block(&self, part: Part) -> BlockId {
        match part {
            Part::Log => self.log,
            Part::Leaves => self.leaves.unwrap_or(self.log),
        }
    }

    /// Block seen from above (crown, else trunk).
    pub fn crown_block(&self) -> BlockId {
        self.leaves.unwrap_or(self.log)
    }

    /// Columns covered seen from above by the model of the target height.
    pub fn footprint(&self) -> usize {
        let mut cols: Vec<(i32, i32)> = self
            .model(self.target.round() as i32)
            .iter()
            .map(|q| (q.0, q.2))
            .collect();
        cols.sort_unstable();
        cols.dedup();
        cols.len()
    }

    /// Largest horizontal distance of a block from the trunk's first column, any height and
    /// orientation, blocks.
    pub fn reach(&self) -> i32 {
        let w = self.trunk_width;
        self.models
            .iter()
            .flatten()
            .flat_map(|&(dx, _, dz, _)| (0..4).map(move |r| rotate(dx, dz, r, w)))
            .map(|(dx, dz)| dx.abs().max(dz.abs()))
            .max()
            .unwrap_or(0)
    }
}

/// `(dx, dz)` turned by `rot` quarter turns about the trunk's axis (a trunk `w` wide covers
/// `0..w`, and keeps covering it).
pub fn rotate(dx: i32, dz: i32, rot: u8, w: i32) -> (i32, i32) {
    // Doubled coordinates centred on the trunk's axis.
    let (mut x, mut z) = (2 * dx - (w - 1), 2 * dz - (w - 1));
    for _ in 0..rot % 4 {
        (x, z) = (-z, x);
    }
    ((x + w - 1) / 2, (z + w - 1) / 2)
}

/// Uniform number in `[0, 1)` from a hash.
fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// The model of `s` at `height`.
fn build(s: &Species, height: i32, has_crown: bool, seed: u64) -> Vec<ModelBlock> {
    let w = s.trunk_width;
    let mut v = Vec::new();
    match s.shape {
        Shape::Tiered => return build_tiered(s, height, has_crown, seed),
        Shape::Column => {
            for dy in 0..height {
                for dz in 0..w {
                    for dx in 0..w {
                        v.push((dx, dy, dz, Part::Log));
                    }
                }
            }
        }
        Shape::Conic => {
            let scale = f64::from(height) / s.height_m;
            let radius = s.crown_radius_m * scale;
            // Trunk up to two blocks under the tip; the crown from `base` to the tip.
            let trunk_top = (height - 3).max(0);
            // A one-block plant has no room for a crown (`base` past its top).
            let base =
                ((s.trunk_share * f64::from(height)).round() as i32).clamp(1, (height - 1).max(1));
            for dy in 0..=trunk_top {
                for dz in 0..w {
                    for dx in 0..w {
                        v.push((dx, dy, dz, Part::Log));
                    }
                }
            }
            if !has_crown {
                return v;
            }
            let c = f64::from(w - 1) / 2.0;
            let span = f64::from((height - 1 - base).max(1));
            let apex = s.apex_share * f64::from(height);
            let reach = radius.ceil() as i32 + 1;
            for dy in base..height {
                let from_top = height - 1 - dy;
                // Cone, with every other layer slightly pulled in (branch whorls); below the
                // tip every layer keeps at least a ring around the trunk, which stays hidden.
                let t = (f64::from(from_top) + apex) / (span + apex);
                let r = radius * t - if from_top % 2 == 1 { 0.6 } else { 0.0 };
                let r = if from_top > 1 { r.max(1.0) } else { r.max(0.0) };
                let r2 = (r + 0.45).powi(2);
                for dz in -reach..w + reach {
                    for dx in -reach..w + reach {
                        let trunk = (0..w).contains(&dx) && (0..w).contains(&dz);
                        if trunk && dy <= trunk_top {
                            continue;
                        }
                        let d2 = (f64::from(dx) - c).powi(2) + (f64::from(dz) - c).powi(2);
                        if d2 > r2 {
                            continue;
                        }
                        // Ragged edge: some outer blocks missing, fixed per model.
                        let edge = d2.sqrt() > r - 0.6;
                        let k = mix64(
                            seed ^ mix64(
                                (u64::from(height as u32) << 40)
                                    ^ (u64::from(dy as u32) << 20)
                                    ^ (u64::from((dx + 64) as u32) << 8)
                                    ^ u64::from((dz + 64) as u32),
                            ),
                        );
                        if edge && !trunk && d2 > 2.0 && unit(k) < 0.15 {
                            continue;
                        }
                        v.push((dx, dy, dz, Part::Leaves));
                    }
                }
            }
        }
    }
    v
}

/// The tiered model of `s` at `height` (see [`Shape::Tiered`]).
fn build_tiered(s: &Species, height: i32, has_crown: bool, seed: u64) -> Vec<ModelBlock> {
    use std::collections::BTreeMap;

    let w = s.trunk_width;
    let h = height;
    // The trunk's axis, and a fixed draw in [0, 1) per block and purpose.
    let c = f64::from(w - 1) / 2.0;
    let draw = |tag: u64, dx: i32, dy: i32, dz: i32| {
        unit(mix64(
            seed ^ mix64(
                (tag << 56)
                    ^ (u64::from(h as u32) << 40)
                    ^ (u64::from(dy as u32) << 20)
                    ^ (u64::from((dx + 128) as u32) << 9)
                    ^ u64::from((dz + 128) as u32),
            ),
        ))
    };
    // Blocks by position, the log over the leaves.
    let mut cells: BTreeMap<(i32, i32, i32), Part> = BTreeMap::new();
    let mut put = |dx: i32, dy: i32, dz: i32, part: Part| {
        let e = cells.entry((dx, dy, dz)).or_insert(part);
        if part > *e {
            *e = part;
        }
    };
    let trunk = |dx: i32, dz: i32| (0..w).contains(&dx) && (0..w).contains(&dz);

    // Heights: the spire on top, the trunk under it, the crown from `base`, dense from
    // `dense_from`.
    let spire = ((s.apex_share * f64::from(h)).round() as i32).clamp(1, (h - 1).max(1));
    let trunk_top = (h - spire - 1).max(0);
    let base = ((s.trunk_share * f64::from(h)).round() as i32).clamp(1, (h - 1).max(1));
    let dense_from = (trunk_top + 1 - (s.dense_share * f64::from(h)).round() as i32).max(base);
    let radius = s.crown_radius_m * f64::from(h) / s.height_m;
    // Crown radius at `dy`: from `radius` at the base to nothing at the top, slightly hollow.
    let r_at = |dy: i32| {
        let t = f64::from(h - dy) / f64::from((h - base).max(1));
        radius * t.clamp(0.0, 1.0).det_powf(1.15)
    };

    for dy in 0..=trunk_top {
        for dz in 0..w {
            for dx in 0..w {
                put(dx, dy, dz, Part::Log);
            }
        }
    }
    // Root flare: two logs beside the trunk at the foot, one above (tall trees only).
    if h >= 8 {
        let sides = [(-1, 0), (w, 0), (0, -1), (0, w)];
        let first = (draw(1, 0, 0, 0) * 4.0) as usize;
        for (k, n) in [(0, 2), (1, 1)] {
            for j in 0..n {
                let (dx, dz) = sides[(first + 2 * j + k) % 4];
                put(dx, k as i32, dz, Part::Log);
            }
        }
    }
    if !has_crown {
        return cells
            .into_iter()
            .map(|((x, y, z), p)| (x, y, z, p))
            .collect();
    }
    let reach = radius.ceil() as i32 + 2;
    let dist =
        |dx: i32, dz: i32| ((f64::from(dx) - c).powi(2) + (f64::from(dz) - c).powi(2)).sqrt();

    // Lower crown: tiers of a tuft layer, a whorl above it.
    let gap = s.tier_gap.max(1);
    for dy in base..dense_from {
        let r = r_at(dy);
        let phase = (dy - base) % gap;
        if phase == 0 {
            // Tufts at the branch tips, `tuft_density` per metre of the layer's rim, spread
            // around the trunk at random distances: a cross of leaves, drooping a little.
            let n = (s.tuft_density * std::f64::consts::TAU * r).round() as i32;
            for k in 0..n {
                let a = std::f64::consts::TAU * (f64::from(k) + draw(2, k, dy, 0)) / f64::from(n);
                let d = r * (0.3 + 0.7 * draw(2, k, dy, 1).sqrt());
                let (sin, cos) = a.det_sin_cos();
                let dx = (c + d * cos).round() as i32;
                let dz = (c + d * sin).round() as i32;
                if trunk(dx, dz) {
                    continue;
                }
                put(dx, dy, dz, Part::Leaves);
                for (ox, oz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    put(dx + ox, dy, dz + oz, Part::Leaves);
                }
                if dy > 0 {
                    if draw(3, dx, dy, dz) < 0.8 {
                        put(dx, dy - 1, dz, Part::Leaves);
                    }
                    let (ox, oz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][k as usize % 4];
                    if draw(3, dx, dy, dz + 1) < 0.5 {
                        put(dx + ox, dy - 1, dz + oz, Part::Leaves);
                    }
                }
            }
        } else if phase == 1 {
            // The whorl: short wooden branches around the trunk, sparse leaves around them.
            // Eight branches, some two blocks long, on wide layers; four short ones higher up.
            if r >= 4.0 {
                let wide = r >= 5.5;
                for (ox, oz) in [
                    (1, 0),
                    (-1, 0),
                    (0, 1),
                    (0, -1),
                    (1, 1),
                    (1, -1),
                    (-1, 1),
                    (-1, -1),
                ] {
                    let axis = ox == 0 || oz == 0;
                    if !wide && !axis {
                        continue;
                    }
                    let long = wide && draw(4, ox, dy, oz) < if axis { 0.7 } else { 0.3 };
                    for d in 1..=if long { 2 } else { 1 } {
                        let dx = if ox < 0 { ox * d } else { w - 1 + ox * d };
                        let dz = if oz < 0 { oz * d } else { w - 1 + oz * d };
                        let dx = if ox == 0 { (w - 1) / 2 } else { dx };
                        let dz = if oz == 0 { (w - 1) / 2 } else { dz };
                        put(dx, dy, dz, Part::Log);
                    }
                }
            }
            for dz in -reach..w + reach {
                for dx in -reach..w + reach {
                    let d = dist(dx, dz);
                    if !trunk(dx, dz) && d <= 0.8 * r && draw(5, dx, dy, dz) < 0.1 {
                        put(dx, dy, dz, Part::Leaves);
                    }
                }
            }
        }
    }
    // Upper crown: a dense disc on every layer, a ragged edge, every other layer thinner.
    for dy in dense_from..=trunk_top {
        let r = (r_at(dy) - if (dy - dense_from) % 2 == 1 { 0.7 } else { 0.0 }).max(1.0);
        for dz in -reach..w + reach {
            for dx in -reach..w + reach {
                let d = dist(dx, dz);
                if trunk(dx, dz) || d > r + 0.45 {
                    continue;
                }
                if d > r - 0.6 && d > 1.5 && draw(6, dx, dy, dz) < 0.3 {
                    continue;
                }
                put(dx, dy, dz, Part::Leaves);
            }
        }
    }
    // The spire: a column of leaves, with a small cross every other block but the last two.
    for dy in trunk_top + 1..h {
        for dz in 0..w {
            for dx in 0..w {
                put(dx, dy, dz, Part::Leaves);
            }
        }
        let from_top = h - 1 - dy;
        if from_top >= 2 && from_top % 2 == 0 {
            for (ox, oz) in [(-1, 0), (w, 0), (0, -1), (0, w)] {
                let ox = if ox == 0 { (w - 1) / 2 } else { ox };
                let oz = if oz == 0 { (w - 1) / 2 } else { oz };
                put(ox, dy, oz, Part::Leaves);
            }
        }
    }
    cells
        .into_iter()
        .map(|((x, y, z), p)| (x, y, z, p))
        .collect()
}

/// A plant: species (index in the terrain's table), trunk position (`x`, `z` in the caller's
/// frame, unwrapped: the trunk covers `x..x + trunk_width`), `base` the first block above the
/// ground, height and orientation (quarter turns).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plant {
    pub x: i32,
    pub z: i32,
    pub base: i32,
    pub species: u16,
    pub height: i32,
    pub rot: u8,
}

/// The draw of one vegetation cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellDraw {
    /// Offset of the trunk in the cell.
    pub ox: i32,
    pub oz: i32,
    /// Uniform numbers in `[0, 1)`: density, species pick, size.
    pub u: f64,
    pub pick: f64,
    pub size: f64,
    /// Orientation, quarter turns.
    pub rot: u8,
}

/// The draw of vegetation cell `(ci, cj)` (wrapped), trunks at most `trunk` wide.
///
/// A trunk lies in `[0, cell - 2]` of its cell, so two trunks of neighbouring cells are at
/// least one block apart, diagonals and the seam included. `cell` is at least `trunk + 2`.
pub fn cell_draw(salt: u64, ci: i64, cj: i64, cell: i32, trunk: i32) -> CellDraw {
    let h = mix64(salt ^ mix64(((ci as u64) << 32) ^ (cj as u64 & 0xFFFF_FFFF)));
    let c = (cell - trunk) as u64;
    let h2 = mix64(h);
    let h3 = mix64(h2);
    CellDraw {
        ox: (h % c) as i32,
        oz: ((h >> 16) % c) as i32,
        u: ((h >> 32) & 0xFF_FFFF) as f64 / f64::from(1 << 24),
        pick: unit(h2),
        size: unit(h3),
        rot: (h3 & 3) as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spruce() -> SpeciesModels {
        SpeciesModels::new(&default_species()[0], &Blocks::builtin()).expect("spruce")
    }

    #[test]
    fn spruce_models_have_one_trunk_and_no_leaf_on_it() {
        let s = spruce();
        assert!(s.is_tree());
        for h in 17..=31 {
            let m = s.model(h);
            let logs = m.iter().filter(|q| q.3 == Part::Log).count() as i32;
            assert_eq!(logs, h - 2, "height {h}");
            assert_eq!(m.iter().map(|q| q.1).max(), Some(h - 1));
            let mut keys: Vec<_> = m.iter().map(|q| (q.0, q.1, q.2)).collect();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), m.len(), "height {h}: two blocks in one place");
        }
        assert!((3..=6).contains(&s.reach()), "reach {}", s.reach());
        assert!(s.footprint() > 20);
    }

    #[test]
    fn heights_stay_within_the_jitter() {
        for sp in default_species() {
            let m = SpeciesModels::new(&sp, &Blocks::builtin()).expect("species");
            let (lo, hi) = (
                sp.height_m * (1.0 - sp.size_jitter) - 0.5,
                sp.height_m * (1.0 + sp.size_jitter) + 0.5,
            );
            let mut seen = std::collections::BTreeSet::new();
            for k in 0..2000 {
                let d = cell_draw(3, k, 7 * k, 5, 1);
                let h = m.height(d.size);
                assert!((lo..=hi).contains(&f64::from(h)), "{}: {h}", sp.name);
                assert_eq!(m.model(h).iter().map(|q| q.1).max(), Some(h - 1));
                seen.insert(h);
            }
            assert!(seen.len() >= 2, "{}: one height only", sp.name);
        }
    }

    #[test]
    fn rotation_keeps_the_trunk_in_place() {
        for w in 1..=MAX_TRUNK_WIDTH {
            for dz in 0..w {
                for dx in 0..w {
                    for r in 0..4 {
                        let (x, z) = rotate(dx, dz, r, w);
                        assert!((0..w).contains(&x) && (0..w).contains(&z));
                    }
                }
            }
            assert_eq!(rotate(5, -2, 4, w), (5, -2));
            let (x, z) = rotate(3, 0, 1, w);
            assert_eq!(rotate(x, z, 3, w), (3, 0));
        }
    }

    #[test]
    fn missing_blocks_drop_the_species() {
        let mut s = default_species()[0].clone();
        s.log = "no such block".into();
        assert!(SpeciesModels::new(&s, &Blocks::builtin()).is_none());
        assert!(
            s.validate(&Blocks::builtin())
                .unwrap_err()
                .starts_with("log")
        );
    }

    #[test]
    fn the_smallest_plants_build_for_every_shape() {
        let b = Blocks::builtin();
        for shape in Shape::ALL {
            for jitter in [0.0, 0.3, 0.9] {
                for height in [1.0, 1.5, 2.0, 3.0] {
                    let mut s = default_species()[0].clone();
                    s.shape = shape;
                    s.height_m = height;
                    s.size_jitter = jitter;
                    let m = SpeciesModels::new(&s, &b).expect("valid species");
                    for size in [0.0, 0.5, 0.999] {
                        let h = m.height(size);
                        assert!(
                            h >= 1 && !m.model(h).is_empty(),
                            "{shape:?} {height} {jitter}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn out_of_range_parameters_are_named() {
        let b = Blocks::builtin();
        for sp in default_species() {
            assert_eq!(sp.validate(&b), Ok(()), "{}", sp.name);
        }
        let mut s = default_species()[0].clone();
        s.trunk_share = 1.5;
        assert!(s.validate(&b).unwrap_err().starts_with("trunk_share"));
        assert!(SpeciesModels::new(&s, &b).is_none());
        let mut s = default_species()[0].clone();
        s.trunk_width = 0;
        assert!(s.validate(&b).unwrap_err().starts_with("trunk_width"));
    }

    #[test]
    fn draws_are_deterministic_and_inside_the_cell() {
        for k in 0..1000 {
            let d = cell_draw(7, k, -k, 5, 1);
            assert!((0..4).contains(&d.ox) && (0..4).contains(&d.oz));
            assert!((0.0..1.0).contains(&d.u) && (0.0..1.0).contains(&d.pick));
            assert!((0.0..1.0).contains(&d.size) && d.rot < 4);
            assert_eq!(cell_draw(7, k, -k, 5, 1), d);
        }
    }
}
