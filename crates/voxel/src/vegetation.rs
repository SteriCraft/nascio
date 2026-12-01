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

/// The game's species and vegetation by biome, compiled in: `config/species.toml`, the file
/// the structure workshop writes (decision of 2026-11-26). Editing it changes
/// `VoxelConfig::default()`, hence the chunks: the fingerprint test then asks for a new
/// `GENERATOR_VERSION`.
pub const DEFAULT_SPECIES_TOML: &str = include_str!("../../../config/species.toml");
/// Where the workshop reads and writes it.
pub const SPECIES_PATH: &str = "config/species.toml";

/// `[[voxel.species]]` and `[[voxel.vegetation]]` of [`DEFAULT_SPECIES_TOML`].
fn default_table() -> &'static (Vec<Species>, Vec<BiomePlants>) {
    #[derive(Deserialize)]
    struct File {
        voxel: Table,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Table {
        #[serde(default)]
        species: Vec<Species>,
        #[serde(default)]
        vegetation: Vec<BiomePlants>,
    }
    static T: std::sync::OnceLock<(Vec<Species>, Vec<BiomePlants>)> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let f: File =
            toml::from_str(DEFAULT_SPECIES_TOML).unwrap_or_else(|e| panic!("{SPECIES_PATH}: {e}"));
        (f.voxel.species, f.voxel.vegetation)
    })
}

/// The game's vegetation by biome ([`DEFAULT_SPECIES_TOML`]).
pub fn default_vegetation() -> Vec<BiomePlants> {
    default_table().1.clone()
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
    /// Broadleaf with visible limbs (birch): a trunk ending in a dense clump of leaves, and
    /// side branches leaving it at random heights, climbing like stairs, each with its own
    /// clump at its tip.
    Branched,
    /// Spreading broadleaf (oak): a short trunk forking low into many limbs close to the
    /// horizontal, under one continuous domed crown. Its variants go from a low, wide crown to
    /// a tall one, which the trunk then climbs into with higher limbs.
    Spreading,
    /// Pine, changing with its size: a small plant is a short bare trunk under one full,
    /// rounded crown; a tall one has a long bare trunk, then branches close to the horizontal
    /// with flat clumps at their tips, shorter towards a leafy top.
    Layered,
    /// Palm: a bare stem, leaning and bent at random, with no wooden branch; fronds of leaves
    /// leave its top, rise a little, then droop.
    Palm,
}

impl Shape {
    /// Every shape (the structure workshop lists them).
    pub const ALL: [Shape; 7] = [
        Shape::Conic,
        Shape::Column,
        Shape::Tiered,
        Shape::Branched,
        Shape::Spreading,
        Shape::Layered,
        Shape::Palm,
    ];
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
    /// Bare trunk under the crown, share of the height (layered: of a tall plant).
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
    /// Tiered crowns: share of the height filled densely under the spire. Branched crowns:
    /// height of the top clump, share of the height.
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
    /// Branched crowns: radius of the top clump, share of the crown radius (which scales the
    /// length of the branches). Spreading crowns: radius of the clumps that make the crown.
    /// Layered crowns: radius of the clumps of a tall plant.
    #[serde(
        default = "default_clump_size",
        skip_serializing_if = "is_default_clump_size"
    )]
    pub clump_size: f64,
    /// Branched crowns: fewest side branches. Spreading crowns: fewest limbs at the fork.
    /// Layered crowns: fewest branches.
    #[serde(
        default = "default_branch_min",
        skip_serializing_if = "is_default_branch_min"
    )]
    pub branch_min: i32,
    /// Branched and layered crowns: most side branches for size factor 1; grows with the plant's height.
    /// The number is drawn per height between the two.
    #[serde(
        default = "default_branch_max",
        skip_serializing_if = "is_default_branch_max"
    )]
    pub branch_max: i32,
    /// Branched crowns: largest side clump, share of the top clump's radius (each branch draws
    /// its own between 0.6 and 1 times that).
    #[serde(
        default = "default_branch_crown",
        skip_serializing_if = "is_default_branch_crown"
    )]
    pub branch_crown: f64,
    /// Spreading crowns: height of the lowest crown, share of the plant's height (1: every
    /// variant reaches it).
    #[serde(
        default = "default_crown_low",
        skip_serializing_if = "is_default_crown_low"
    )]
    pub crown_low: f64,
    /// Spreading crowns: rise of the limbs from the fork to the rim of the crown, share of
    /// their length (the greater, the longer they show under the crown).
    #[serde(
        default = "default_limb_rise",
        skip_serializing_if = "is_default_limb_rise"
    )]
    pub limb_rise: f64,
    /// Spreading crowns: height of the bumps on top of the crown, blocks (0: none).
    #[serde(default, skip_serializing_if = "is_default_crown_bump")]
    pub crown_bump: f64,
    /// Spreading crowns: longest strand of leaves hanging under the outer crown, blocks (0:
    /// none). The strands are one block wide, like the curtains of a willow.
    #[serde(default, skip_serializing_if = "is_default_leaf_hang_m")]
    pub leaf_hang_m: f64,
    /// Spreading crowns: largest lean of the trunk, from its foot to the fork, degrees (0:
    /// straight trunks). Each model draws its lean, small ones being the most likely
    /// ([`lean_share`]), its direction and its bend.
    #[serde(default, skip_serializing_if = "is_default_trunk_lean_deg")]
    pub trunk_lean_deg: f64,
    /// Spreading plants: largest age, years (0: the plants have no age; their size is drawn).
    /// With ages, the population follows [`age_weight`], a plant grows until twice
    /// `mature_age`, and its trunk widens with age, up to `trunk_width`.
    #[serde(
        default = "default_max_age",
        skip_serializing_if = "is_default_max_age"
    )]
    pub max_age: f64,
    /// With ages: end of youth, years (62 % of the full height).
    #[serde(
        default = "default_mature_age",
        skip_serializing_if = "is_default_mature_age"
    )]
    pub mature_age: f64,
    /// With ages: trunk two blocks wide from this age, years.
    #[serde(
        default = "default_wide_age",
        skip_serializing_if = "is_default_wide_age"
    )]
    pub wide_age: f64,
    /// With ages: trunk three blocks wide from this age, years.
    #[serde(
        default = "default_old_age",
        skip_serializing_if = "is_default_old_age"
    )]
    pub old_age: f64,
    /// With ages: share of the plants lost young, on top of old age.
    #[serde(
        default = "default_young_loss",
        skip_serializing_if = "is_default_young_loss"
    )]
    pub young_loss: f64,
    /// With ages: time over which the young ones are lost (`e`-folding), years.
    #[serde(
        default = "default_young_fade",
        skip_serializing_if = "is_default_young_fade"
    )]
    pub young_fade: f64,
    /// Branched, spreading and layered crowns: different models of one height (two plants of a height may differ).
    #[serde(
        default = "default_variants",
        skip_serializing_if = "is_default_variants"
    )]
    pub variants: i32,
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

fn default_clump_size() -> f64 {
    0.5
}

fn is_default_clump_size(v: &f64) -> bool {
    *v == default_clump_size()
}

fn default_branch_min() -> i32 {
    3
}

fn is_default_branch_min(v: &i32) -> bool {
    *v == default_branch_min()
}

fn default_branch_max() -> i32 {
    7
}

fn is_default_branch_max(v: &i32) -> bool {
    *v == default_branch_max()
}

fn default_crown_low() -> f64 {
    0.55
}

fn is_default_crown_low(v: &f64) -> bool {
    *v == default_crown_low()
}

fn default_limb_rise() -> f64 {
    0.4
}

fn is_default_limb_rise(v: &f64) -> bool {
    *v == default_limb_rise()
}

fn is_default_crown_bump(v: &f64) -> bool {
    *v == 0.0
}

fn is_default_leaf_hang_m(v: &f64) -> bool {
    *v == 0.0
}

fn is_default_trunk_lean_deg(v: &f64) -> bool {
    *v == 0.0
}

fn default_max_age() -> f64 {
    0.0
}

fn is_default_max_age(v: &f64) -> bool {
    *v == default_max_age()
}

fn default_mature_age() -> f64 {
    35.0
}

fn is_default_mature_age(v: &f64) -> bool {
    *v == default_mature_age()
}

fn default_wide_age() -> f64 {
    90.0
}

fn is_default_wide_age(v: &f64) -> bool {
    *v == default_wide_age()
}

fn default_old_age() -> f64 {
    175.0
}

fn is_default_old_age(v: &f64) -> bool {
    *v == default_old_age()
}

fn default_young_loss() -> f64 {
    0.5
}

fn is_default_young_loss(v: &f64) -> bool {
    *v == default_young_loss()
}

fn default_young_fade() -> f64 {
    20.0
}

fn is_default_young_fade(v: &f64) -> bool {
    *v == default_young_fade()
}

fn default_variants() -> i32 {
    4
}

fn is_default_variants(v: &i32) -> bool {
    *v == default_variants()
}

fn default_branch_crown() -> f64 {
    0.8
}

fn is_default_branch_crown(v: &f64) -> bool {
    *v == default_branch_crown()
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
    pub const CLUMP_SIZE: RangeInclusive<f64> = 0.1..=1.5;
    pub const BRANCH_MIN: RangeInclusive<i32> = 0..=24;
    pub const BRANCH_MAX: RangeInclusive<i32> = 0..=24;
    pub const CROWN_LOW: RangeInclusive<f64> = 0.3..=1.0;
    pub const LIMB_RISE: RangeInclusive<f64> = 0.0..=2.0;
    pub const CROWN_BUMP: RangeInclusive<f64> = 0.0..=4.0;
    pub const LEAF_HANG_M: RangeInclusive<f64> = 0.0..=16.0;
    pub const TRUNK_LEAN_DEG: RangeInclusive<f64> = 0.0..=75.0;
    pub const VARIANTS: RangeInclusive<i32> = 1..=64;
    pub const MAX_AGE: RangeInclusive<f64> = 0.0..=1000.0;
    pub const MATURE_AGE: RangeInclusive<f64> = 1.0..=500.0;
    pub const WIDE_AGE: RangeInclusive<f64> = 1.0..=1000.0;
    pub const OLD_AGE: RangeInclusive<f64> = 1.0..=1000.0;
    pub const YOUNG_LOSS: RangeInclusive<f64> = 0.0..=0.95;
    pub const YOUNG_FADE: RangeInclusive<f64> = 1.0..=200.0;

    pub const BRANCH_CROWN: RangeInclusive<f64> = 0.1..=1.5;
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
        range("clump_size", self.clump_size, bounds::CLUMP_SIZE)?;
        range("crown_low", self.crown_low, bounds::CROWN_LOW)?;
        range("limb_rise", self.limb_rise, bounds::LIMB_RISE)?;
        range("crown_bump", self.crown_bump, bounds::CROWN_BUMP)?;
        range("leaf_hang_m", self.leaf_hang_m, bounds::LEAF_HANG_M)?;
        range(
            "trunk_lean_deg",
            self.trunk_lean_deg,
            bounds::TRUNK_LEAN_DEG,
        )?;
        range("max_age", self.max_age, bounds::MAX_AGE)?;
        range("mature_age", self.mature_age, bounds::MATURE_AGE)?;
        range("wide_age", self.wide_age, bounds::WIDE_AGE)?;
        range("old_age", self.old_age, bounds::OLD_AGE)?;
        range("young_loss", self.young_loss, bounds::YOUNG_LOSS)?;
        range("young_fade", self.young_fade, bounds::YOUNG_FADE)?;
        range("branch_crown", self.branch_crown, bounds::BRANCH_CROWN)?;
        for (name, v, r) in [
            ("trunk_width", self.trunk_width, bounds::TRUNK_WIDTH),
            ("tier_gap", self.tier_gap, bounds::TIER_GAP),
            ("branch_min", self.branch_min, bounds::BRANCH_MIN),
            ("variants", self.variants, bounds::VARIANTS),
            ("branch_max", self.branch_max, bounds::BRANCH_MAX),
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

/// The game's species ([`DEFAULT_SPECIES_TOML`]).
pub fn default_species() -> Vec<Species> {
    default_table().0.clone()
}

/// A conic spruce and a cactus, whose blocks are in every registry: a fixed template for the
/// tests of the shapes.
pub fn reference_species() -> Vec<Species> {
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
            clump_size: default_clump_size(),
            branch_min: default_branch_min(),
            branch_max: default_branch_max(),
            branch_crown: default_branch_crown(),
            variants: default_variants(),
            crown_low: default_crown_low(),
            limb_rise: default_limb_rise(),
            crown_bump: 0.0,
            leaf_hang_m: 0.0,
            trunk_lean_deg: 0.0,
            max_age: default_max_age(),
            mature_age: default_mature_age(),
            wide_age: default_wide_age(),
            old_age: default_old_age(),
            young_loss: default_young_loss(),
            young_fade: default_young_fade(),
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
            clump_size: default_clump_size(),
            branch_min: default_branch_min(),
            branch_max: default_branch_max(),
            branch_crown: default_branch_crown(),
            variants: default_variants(),
            crown_low: default_crown_low(),
            limb_rise: default_limb_rise(),
            crown_bump: 0.0,
            leaf_hang_m: 0.0,
            trunk_lean_deg: 0.0,
            max_age: default_max_age(),
            mature_age: default_mature_age(),
            wide_age: default_wide_age(),
            old_age: default_old_age(),
            young_loss: default_young_loss(),
            young_fade: default_young_fade(),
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
    /// Species with ages: the population's heights, ascending, evenly spread over the size draw.
    by_size: Vec<i32>,
    /// Height of `models[0]`.
    min_height: i32,
    /// Models of one height.
    variants: i32,
    /// By height, then variant.
    models: Vec<Vec<ModelBlock>>,
    /// [`Self::footprint`], counted once (the far view asks it at every vertex).
    footprint: usize,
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
        let population = population(s);
        let by_size: Vec<i32> = population.iter().map(|p| p.0).collect();
        let (lo, hi) = match (by_size.first(), by_size.last()) {
            (Some(&lo), Some(&hi)) => (lo, hi),
            _ => (h(1.0 - s.size_jitter), h(1.0 + s.size_jitter)),
        };
        let seed = s
            .name
            .bytes()
            .fold(0x5eed_u64, |a, b| mix64(a ^ u64::from(b)));
        let variants = if matches!(
            s.shape,
            Shape::Branched | Shape::Spreading | Shape::Layered | Shape::Palm
        ) {
            s.variants
        } else {
            1
        };
        let models = (lo..=hi)
            .flat_map(|height| (0..variants).map(move |v| (height, v)))
            .map(|(height, v)| {
                let seed = if v == 0 { seed } else { mix64(seed ^ v as u64) };
                if population.is_empty() {
                    return build(s, height, leaves.is_some(), seed, (v, variants));
                }
                // The variants share out the ages of the plants of this height.
                let at = |h: i32| population.partition_point(|p| p.0 < h);
                let same = match &population[at(height)..at(height + 1)] {
                    [] => &population[..],
                    same => same,
                };
                let age = same[(2 * v as usize + 1) * same.len() / (2 * variants as usize)].1;
                // How tall the crown is does not follow the age.
                let crown = ((mix64(seed) % variants as u64) as i32, variants);
                let aged = at_age(s, height, age);
                build(&aged, height, leaves.is_some(), seed, crown)
            })
            .collect();
        let mut out = Self {
            name: s.name.clone(),
            ground: s.ground,
            log,
            leaves,
            trunk_width: s.trunk_width,
            target: s.height_m,
            jitter: s.size_jitter,
            by_size,
            min_height: lo,
            variants,
            models,
            footprint: 0,
        };
        out.footprint = out.count_footprint();
        Some(out)
    }

    /// Whether the species is a tree (on soil, below the tree line).
    pub fn is_tree(&self) -> bool {
        self.ground == Ground::Soil
    }

    /// Height of a plant whose size draw is `size` in `[0, 1)`.
    pub fn height(&self, size: f64) -> i32 {
        if let Some(last) = self.by_size.len().checked_sub(1) {
            return self.by_size[((size * (last + 1) as f64) as usize).min(last)];
        }
        let f = 1.0 - self.jitter + 2.0 * self.jitter * size;
        let max = self.min_height + self.heights() - 1;
        ((self.target * f).round() as i32).clamp(self.min_height, max)
    }

    /// Number of models of one height.
    pub fn variants(&self) -> i32 {
        self.variants
    }

    /// Number of heights.
    fn heights(&self) -> i32 {
        self.models.len() as i32 / self.variants
    }

    /// Model of a plant of this height (unrotated); `variant` is any number, taken modulo the
    /// species' variants.
    pub fn model(&self, height: i32, variant: u8) -> &[ModelBlock] {
        let k = (height - self.min_height).clamp(0, self.heights() - 1);
        &self.models[(k * self.variants + i32::from(variant) % self.variants) as usize]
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

    /// Columns covered seen from above by the models of the target height (their mean).
    pub fn footprint(&self) -> usize {
        self.footprint
    }

    fn count_footprint(&self) -> usize {
        let total: usize = (0..self.variants as u8)
            .map(|v| {
                let mut cols: Vec<(i32, i32)> = self
                    .model(self.target.round() as i32, v)
                    .iter()
                    .map(|q| (q.0, q.2))
                    .collect();
                cols.sort_unstable();
                cols.dedup();
                cols.len()
            })
            .sum();
        total / self.variants as usize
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

/// Share of the plants that reach `age` (`0` from `max_age` on): the young die often, then old
/// age takes them. The ages of a steady population follow it.
fn age_weight(s: &Species, age: f64) -> f64 {
    let young = s.young_loss * (-age / s.young_fade).det_exp() + 1.0 - s.young_loss;
    young * (1.0 - (age / s.max_age).powi(2)).max(0.0)
}

/// `(height, age)` of an even sample of the plants of a species with ages, sorted; empty for a
/// species without.
fn population(s: &Species) -> Vec<(i32, f64)> {
    if s.shape != Shape::Spreading || s.max_age <= 0.0 {
        return Vec::new();
    }
    const STEPS: usize = 4000;
    const AGES: usize = 512;
    const SIZES: usize = 32;
    // The ages, at even shares of the population.
    let age_at = |k: usize| s.max_age * (k as f64 + 0.5) / STEPS as f64;
    let total: f64 = (0..STEPS).map(|k| age_weight(s, age_at(k))).sum();
    let mut out = Vec::with_capacity(AGES * SIZES);
    let (mut k, mut sum) = (0, age_weight(s, age_at(0)));
    for a in 0..AGES {
        let want = total * (a as f64 + 0.5) / AGES as f64;
        while sum < want && k + 1 < STEPS {
            k += 1;
            sum += age_weight(s, age_at(k));
        }
        let age = age_at(k);
        // Growth: a quarter of the full height at first, 62 % at the end of youth, all of it at
        // twice that age.
        let t = age / s.mature_age;
        let grown = (0.25 + 0.375 * t).min(1.0);
        for j in 0..SIZES {
            let size = 1.0 + s.size_jitter * (2.0 * (j as f64 + 0.5) / SIZES as f64 - 1.0);
            out.push((((s.height_m * grown * size).round() as i32).max(1), age));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    out
}

/// The parameters of a plant of this height and age: a young one has a thin trunk and little
/// wood; with age the trunk widens, the crown too, and the limbs come down to the horizontal.
fn at_age(s: &Species, height: i32, age: f64) -> Species {
    let mut a = s.clone();
    let hf = f64::from(height);
    let width = 1 + i32::from(age >= s.wide_age) + i32::from(age >= s.old_age);
    a.trunk_width = width.min(s.trunk_width);
    let youth = (1.0 - age / (2.0 * s.mature_age)).clamp(0.0, 1.0);
    let old = ((age - s.wide_age) / (s.max_age - s.wide_age).max(1.0)).clamp(0.0, 1.0);
    let radius = s.crown_radius_m * hf / s.height_m * (1.0 - 0.15 * youth + 0.2 * old);
    // The plant has the size of its own target height (a little over it when young, for the
    // light wood of small plants).
    a.height_m = hf * (1.0 + 0.4 * youth);
    a.crown_radius_m = radius * a.height_m / hf;
    a.trunk_share = s.trunk_share * (1.0 + 0.3 * youth);
    a.limb_rise = s.limb_rise * (1.0 + 0.5 * youth - 0.6 * old);
    a.trunk_lean_deg = s.trunk_lean_deg * (1.0 - old);
    a
}

/// The model of `s` at `height`.
fn build(
    s: &Species,
    height: i32,
    has_crown: bool,
    seed: u64,
    variant: (i32, i32),
) -> Vec<ModelBlock> {
    let w = s.trunk_width;
    let mut v = Vec::new();
    match s.shape {
        Shape::Tiered => return build_tiered(s, height, has_crown, seed),
        Shape::Branched => return build_branched(s, height, has_crown, seed),
        Shape::Spreading => return build_spreading(s, height, has_crown, seed, variant),
        Shape::Layered => return build_layered(s, height, has_crown, seed),
        Shape::Palm => return build_palm(s, height, has_crown, seed),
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

/// Number of branches at `height` for the draw `u` in `[0, 1)`: between `branch_min` and
/// `branch_max` scaled by the height.
fn branch_number(s: &Species, height: i32, u: f64) -> i32 {
    let most = (f64::from(s.branch_max) * f64::from(height) / s.height_m).round() as i32;
    let most = most.max(s.branch_min);
    s.branch_min + (u * f64::from(most - s.branch_min + 1)) as i32
}

/// The branched model of `s` at `height` (see [`Shape::Branched`]).
fn build_branched(s: &Species, height: i32, has_crown: bool, seed: u64) -> Vec<ModelBlock> {
    use std::collections::BTreeMap;
    use std::f64::consts::TAU;

    let w = s.trunk_width;
    let h = height;
    let hf = f64::from(h);
    let c = f64::from(w - 1) / 2.0;
    // A fixed draw in [0, 1) per purpose and block (or branch).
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

    // The top clump: an ellipsoid whose top is the plant's height (a side clump may rise past).
    let radius = s.crown_radius_m * hf / s.height_m;
    let top_r = s.clump_size * radius;
    let half = (0.5 * s.dense_share * hf).max(0.5);
    let top_y = hf - 0.5 - half;
    let trunk_top = ((top_y + 0.3 * half).round() as i32).clamp(0, (h - 2).max(0));
    for dy in 0..=trunk_top {
        for dz in 0..w {
            for dx in 0..w {
                put(dx, dy, dz, Part::Log);
            }
        }
    }
    if has_crown {
        for dz in 0..w {
            for dx in 0..w {
                for dy in trunk_top + 1..h {
                    put(dx, dy, dz, Part::Leaves);
                }
            }
        }
    }
    // Clumps: centre, horizontal radius, vertical radius.
    let mut clumps = vec![(c, top_y, c, top_r, half)];

    // Side branches: one per slice of the trunk between the bare part and the top clump, at a
    // random height in it, around the trunk by the golden angle.
    let lo = (s.trunk_share * hf).max(1.0);
    let hi = (top_y - 0.3 * half).max(lo);
    let n = branch_number(s, h, draw(9, 0, 0, 0));
    let first = TAU * draw(1, 0, 0, 0);
    for k in 0..n {
        let start = lo + (hi - lo) * (f64::from(k) + draw(2, k, 0, 0)) / f64::from(n);
        let mut y = start.round() as i32;
        if y > trunk_top {
            continue;
        }
        let a = first + 2.399_963 * f64::from(k) + 0.8 * (draw(3, k, 0, 0) - 0.5);
        let clump = top_r * s.branch_crown * (0.6 + 0.4 * draw(4, k, 0, 0));
        // The length does not depend on the clump: a larger clump only widens the crown.
        let length = (radius * (0.45 + 0.25 * draw(5, k, 0, 0))).max(1.0);
        // Stairs: one block sideways at a time, one up at most steps (never across a corner
        // only: each block shares a face or an edge with the one before).
        let climb = 0.6 + 0.4 * draw(6, k, 0, 0);
        let (sin, cos) = a.det_sin_cos();
        let (tx, tz) = (
            (c + length * cos).round() as i32,
            (c + length * sin).round() as i32,
        );
        let from = |t: i32| t.clamp(0, w - 1);
        let (mut x, mut z) = (from(tx), from(tz));
        let steps = (tx - x).abs() + (tz - z).abs();
        let (sx, sz) = ((tx - x).abs(), (tz - z).abs());
        let (mut done_x, mut done_z) = (0, 0);
        let mut rise = 0.0;
        for _ in 0..steps {
            // The axis that lags behind the straight line.
            if done_z >= sz || (done_x < sx && (2 * done_x + 1) * sz <= (2 * done_z + 1) * sx) {
                x += (tx - x).signum();
                done_x += 1;
            } else {
                z += (tz - z).signum();
                done_z += 1;
            }
            rise += climb;
            if rise >= 1.0 && y + 1 < h - 1 {
                rise -= 1.0;
                y += 1;
            }
            put(x, y, z, Part::Log);
        }
        let v = (0.8 * clump).max(0.8);
        clumps.push((f64::from(x), f64::from(y) + 0.6 * v, f64::from(z), clump, v));
    }

    if has_crown {
        for (i, &(cx, cy, cz, r, v)) in clumps.iter().enumerate() {
            let (er, ev) = (r + 0.4, v + 0.4);
            let (nr, nv) = (er.ceil() as i32, ev.ceil() as i32);
            let (bx, by, bz) = (cx.round() as i32, cy.round() as i32, cz.round() as i32);
            for dy in by - nv..=by + nv {
                for dz in bz - nr..=bz + nr {
                    for dx in bx - nr..=bx + nr {
                        let d = ((f64::from(dx) - cx).powi(2) + (f64::from(dz) - cz).powi(2))
                            / (er * er)
                            + (f64::from(dy) - cy).powi(2) / (ev * ev);
                        // Ragged edge, fixed per model; no leaf on the ground.
                        if dy < 1 || d > 1.0 || (d > 0.6 && draw(16 + i as u64, dx, dy, dz) < 0.25)
                        {
                            continue;
                        }
                        put(dx, dy, dz, Part::Leaves);
                    }
                }
            }
        }
    }
    cells
        .into_iter()
        .map(|((x, y, z), p)| (x, y, z, p))
        .collect()
}

/// Lean of a trunk, share of the largest, for two draws in `[0, 1)`: half of a normal law centred
/// on 0 (Box–Muller), whose standard deviation is a quarter of the largest lean.
fn lean_share(u: f64, v: f64) -> f64 {
    let normal = (-2.0 * (1.0 - u).det_ln()).sqrt() * (std::f64::consts::TAU * v).det_cos();
    (0.25 * normal.abs()).min(1.0)
}

/// The spreading model of `s` at `height`, variant `v` of `n` (see [`Shape::Spreading`]).
fn build_spreading(
    s: &Species,
    height: i32,
    has_crown: bool,
    seed: u64,
    (variant, variants): (i32, i32),
) -> Vec<ModelBlock> {
    use std::collections::BTreeMap;
    use std::f64::consts::TAU;

    let hf = f64::from(height);
    // Plants under the target size have less wood: a thinner trunk, limbs under only a share
    // of the clumps (the leaves do not change), without their inner corners.
    let size = hf / s.height_m;
    let w = ((f64::from(s.trunk_width) * size + 0.1) as i32).clamp(1, s.trunk_width);
    let small = size < 0.95;
    let share = (2.0 * size - 1.0).clamp(0.35, 1.0);
    let wooden = |k: i32| {
        let upto = |k: i32| (f64::from(k) * share + 1e-9) as i32;
        upto(k + 1) > upto(k)
    };
    let c = f64::from(w - 1) / 2.0;
    // A fixed draw in [0, 1) per purpose and block (or limb).
    let draw = |tag: u64, dx: i32, dy: i32, dz: i32| {
        unit(mix64(
            seed ^ mix64(
                (tag << 56)
                    ^ (u64::from(height as u32) << 40)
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

    // How tall the crown is: the variants share out the range from the lowest to the full one.
    // A low crown is a little wider.
    let tall = (f64::from(variant) + draw(1, 0, 0, 0)) / f64::from(variants);
    let top = hf * (s.crown_low + (1.0 - s.crown_low) * tall);
    let radius = s.crown_radius_m * hf / s.height_m * (1.15 - 0.15 * tall);
    // Clumps: horizontal and vertical radius.
    let r = (s.clump_size * radius).max(0.8);
    let v = 0.7 * r;
    // The fork, and the dome on which the clumps' centres lie: `y0` at its rim, `y1` at its top.
    let fork = (s.trunk_share * hf).max(1.0).min((top - 1.0).max(0.0));
    // A leaning trunk keeps its length: the fork and the crown come down, and aside by `shift`.
    let lean = s.trunk_lean_deg * lean_share(draw(19, 0, 0, 0), draw(19, 1, 0, 0));
    let (sin, cos) = lean.to_radians().det_sin_cos();
    let (shift, drop) = (fork * sin, (fork * (1.0 - cos)).min((fork - 1.0).max(0.0)));
    let (fork, top) = (fork - drop, top - drop);
    let rim = (radius - r).max(1.0);
    let y0 = fork + s.limb_rise * rim;
    let y1 = (top - v).max(y0);
    let trunk_top = (y1.round() as i32).clamp(0, (height - 1).max(0));
    // A wide trunk gets thinner above the fork.
    let side = |dy: i32| {
        if f64::from(dy) > fork + 2.0 {
            (w + 1) / 2
        } else {
            w
        }
    };
    for dy in 0..=trunk_top {
        let side = side(dy);
        for dz in 0..side {
            for dx in 0..side {
                put(dx, dy, dz, Part::Log);
            }
        }
    }
    // Root flare: logs around the foot, some of them two blocks high.
    if height >= 8 {
        for k in 0..w {
            for (dx, dz) in [(-1, k), (w, k), (k, -1), (k, w)] {
                let u = draw(2, dx, 0, dz);
                if u < 0.6 {
                    put(dx, 0, dz, Part::Log);
                }
                if u < 0.2 && fork >= 3.0 {
                    put(dx, 1, dz, Part::Log);
                }
            }
        }
    }

    // Limbs: from the trunk's axis at `from` to a clump's centre, each block sharing a face
    // with the one before (an edge, on a small plant).
    let mut clumps = vec![(c, y1, c)];
    let mut limb = |start: (i32, i32, i32), to: (f64, f64, f64)| -> Vec<(i32, i32, i32)> {
        let (tx, ty, tz) = (
            to.0.round() as i32,
            to.1.round() as i32,
            to.2.round() as i32,
        );
        let (mut x, mut y, mut z) = start;
        let (sx, sz) = ((tx - x).abs(), (tz - z).abs());
        let steps = (sx + sz).max(1);
        let (mut done_x, mut done_z) = (0, 0);
        let mut path = vec![start];
        for k in 1..=sx + sz {
            if done_z >= sz || (done_x < sx && (2 * done_x + 1) * sz <= (2 * done_z + 1) * sx) {
                x += (tx - x).signum();
                done_x += 1;
            } else {
                z += (tz - z).signum();
                done_z += 1;
            }
            let want = start.1 + (ty - start.1) * k / steps;
            if small && y < want {
                y += 1;
            }
            put(x, y, z, Part::Log);
            while y < want {
                y += 1;
                put(x, y, z, Part::Log);
            }
            path.push((x, y, z));
        }
        path
    };
    let axis = |a: f64| -> (i32, i32) {
        let (sin, cos) = a.det_sin_cos();
        (
            if cos > 0.0 { w - 1 } else { 0 },
            if sin > 0.0 { w - 1 } else { 0 },
        )
    };
    let site = |a: f64, d: f64, y: f64| {
        let (sin, cos) = a.det_sin_cos();
        (c + d * cos, y, c + d * sin)
    };

    // The fork: long limbs close to the horizontal, each splitting in two halfway.
    let n = branch_number(s, height, draw(3, 0, 0, 0));
    let first = TAU * draw(4, 0, 0, 0);
    for k in 0..n {
        let a = first + TAU * (f64::from(k) + 0.5 * (draw(5, k, 0, 0) - 0.5)) / f64::from(n);
        let from = (fork + 2.0 * draw(6, k, 0, 0)).min(y0).round() as i32;
        let from = from.min(trunk_top);
        let (ax, az) = axis(a);
        let end = site(
            a,
            rim * (0.85 + 0.15 * draw(7, k, 0, 0)),
            y0 + 0.3 * v * (draw(8, k, 0, 0) - 0.5),
        );
        let side = side(from);
        clumps.push(end);
        let turn = if draw(9, k, 0, 0) < 0.5 { -1.0 } else { 1.0 };
        let twig = site(
            a + turn * TAU / f64::from(2 * n),
            rim * (0.65 + 0.25 * draw(10, k, 0, 0)),
            end.1 + 0.5 * v * draw(11, k, 0, 0),
        );
        if wooden(k) {
            let path = limb((ax.min(side - 1), from, az.min(side - 1)), end);
            if !small {
                limb(path[path.len() / 2], twig);
            }
        }
        clumps.push(twig);
    }
    // Higher limbs, on the dome, for a crown taller than one layer of clumps.
    let levels = ((y1 - y0) / (1.1 * v)).floor() as i32;
    for l in 1..=levels {
        let y = y0 + (y1 - y0) * f64::from(l) / f64::from(levels + 1);
        let t = f64::from(l) / f64::from(levels + 1);
        let ring = rim * (1.0 - t * t).sqrt();
        let n = ((TAU * ring / (1.5 * r)).ceil() as i32).max(3);
        let first = TAU * draw(12, l, 0, 0);
        for k in 0..n {
            let a = first + TAU * (f64::from(k) + 0.6 * (draw(13, k, l, 0) - 0.5)) / f64::from(n);
            let d = ring * (0.8 + 0.2 * draw(14, k, l, 0));
            let end = site(a, d, y + 0.5 * v * (draw(15, k, l, 0) - 0.5));
            let from = ((y - 0.6 * d).max(fork).round() as i32).min(trunk_top);
            let side = side(from);
            let (ax, az) = axis(a);
            if wooden(k) {
                limb((ax.min(side - 1), from, az.min(side - 1)), end);
            }
            clumps.push(end);
        }
    }

    if has_crown {
        for (i, &(cx, cy, cz)) in clumps.iter().enumerate() {
            let scale = 0.75 + 0.45 * draw(16, i as i32, 0, 0);
            let (er, ev) = (r * scale + 0.4, v * scale + 0.4);
            // Flat below: the limbs show under the crown.
            let under = 0.4 * ev;
            let (nr, nv) = (er.ceil() as i32, ev.ceil() as i32);
            let (bx, by, bz) = (cx.round() as i32, cy.round() as i32, cz.round() as i32);
            for dy in by - nv..=by + nv + s.crown_bump.ceil() as i32 {
                for dz in bz - nr..=bz + nr {
                    for dx in bx - nr..=bx + nr {
                        // Bumps: the columns rise unevenly, by groups of 2 × 2.
                        let bump = 0.7 * draw(18, dx.div_euclid(2), 0, dz.div_euclid(2))
                            + 0.3 * draw(18, dx, 1, dz);
                        let over = ev + s.crown_bump * bump;
                        let d = ((f64::from(dx) - cx).powi(2) + (f64::from(dz) - cz).powi(2))
                            / (er * er)
                            + ((f64::from(dy) - cy)
                                / if f64::from(dy) < cy { under } else { over })
                            .powi(2);
                        // Ragged edge, fixed per model; no leaf on the ground.
                        if dy < 1 || d > 1.0 || (d > 0.6 && draw(17, dx, dy, dz) < 0.3) {
                            continue;
                        }
                        put(dx, dy, dz, Part::Leaves);
                    }
                }
            }
        }
        if s.leaf_hang_m > 0.0 {
            // The strands stop well above the ground: the trunk shows under them.
            let floor = (0.3 * hf).round() as i32;
            hang_strands(&mut cells, s.leaf_hang_m, floor, |k, x, z| draw(k, x, 0, z));
        }
    }
    // Leaning trunk: each layer of the plant slides sideways, more and more up to the fork, then
    // the same amount. Where the trunk steps aside, logs fill the step.
    if shift > 0.0 {
        let last = fork.floor().max(1.0);
        let bend = 0.7 + 1.1 * draw(20, 0, 0, 0);
        let sway = 0.6 * shift * (draw(21, 0, 0, 0) - 0.5);
        let (sin, cos) = (TAU * draw(22, 0, 0, 0)).det_sin_cos();
        let slide = |dy: i32| -> (i32, i32) {
            // The foot and its roots stay in place.
            let t = (f64::from(dy - 1) / last).clamp(0.0, 1.0);
            let along = shift * t.det_powf(bend);
            let across = sway * (0.5 * TAU * t).det_sin_cos().0;
            (
                (along * cos - across * sin).round() as i32,
                (along * sin + across * cos).round() as i32,
            )
        };
        let mut leaning: BTreeMap<(i32, i32, i32), Part> = BTreeMap::new();
        for ((x, y, z), part) in cells {
            let (ox, oz) = slide(y);
            leaning.insert((x + ox, y, z + oz), part);
        }
        for dy in 1..=trunk_top {
            let ((mut ox, mut oz), to) = (slide(dy - 1), slide(dy));
            let side = side(dy);
            while (ox, oz) != to {
                for dz in 0..side {
                    for dx in 0..side {
                        leaning.insert((dx + ox, dy, dz + oz), Part::Log);
                    }
                }
                if ox != to.0 {
                    ox += (to.0 - ox).signum();
                } else {
                    oz += (to.1 - oz).signum();
                }
            }
        }
        cells = leaning;
    }
    cells
        .into_iter()
        .map(|((x, y, z), p)| (x, y, z, p))
        .collect()
}

/// Strands of leaves, one block wide, hanging under the outer part of a crown: from the lowest
/// leaf of a column, down by up to `longest` blocks, never under `floor` and stopping at any
/// block. Only columns far enough from the trunk carry strands, about half of them, of uneven
/// lengths.
fn hang_strands(
    cells: &mut std::collections::BTreeMap<(i32, i32, i32), Part>,
    longest: f64,
    floor: i32,
    draw: impl Fn(u64, i32, i32) -> f64,
) {
    use std::collections::BTreeMap;
    // The trunk's middle at the foot, and the lowest leaf of each column.
    let foot: Vec<(i32, i32)> = cells
        .iter()
        .filter(|&(&(_, y, _), &p)| y == 0 && p == Part::Log)
        .map(|(&(x, _, z), _)| (x, z))
        .collect();
    let n = foot.len().max(1) as f64;
    let cx = foot.iter().map(|p| f64::from(p.0)).sum::<f64>() / n;
    let cz = foot.iter().map(|p| f64::from(p.1)).sum::<f64>() / n;
    let mut lowest: BTreeMap<(i32, i32), i32> = BTreeMap::new();
    for (&(x, y, z), &p) in cells.iter() {
        if p == Part::Leaves {
            let e = lowest.entry((x, z)).or_insert(y);
            *e = (*e).min(y);
        }
    }
    let reach = lowest
        .keys()
        .map(|&(x, z)| ((f64::from(x) - cx).powi(2) + (f64::from(z) - cz).powi(2)).sqrt())
        .fold(0.0, f64::max);
    for (&(x, z), &y) in &lowest {
        let d = ((f64::from(x) - cx).powi(2) + (f64::from(z) - cz).powi(2)).sqrt() / reach.max(1.0);
        if d < 0.4 || draw(23, x, z) < 0.5 {
            continue;
        }
        // Longer strands towards the rim.
        let length = longest * (0.35 + 0.65 * d) * (0.4 + 0.6 * draw(24, x, z));
        let bottom = (f64::from(y) - length).round() as i32;
        for dy in (bottom.max(floor.max(1))..y).rev() {
            if cells.contains_key(&(x, dy, z)) {
                break;
            }
            cells.insert((x, dy, z), Part::Leaves);
        }
    }
}

/// The palm model of `s` at `height` (see [`Shape::Palm`]).
fn build_palm(s: &Species, height: i32, has_crown: bool, seed: u64) -> Vec<ModelBlock> {
    use std::collections::BTreeMap;
    use std::f64::consts::TAU;

    let w = s.trunk_width;
    let h = height;
    let hf = f64::from(h);
    let c = f64::from(w - 1) / 2.0;
    let draw = |tag: u64, a: i32, b: i32, d: i32| {
        unit(mix64(
            seed ^ mix64(
                (tag << 56)
                    ^ (u64::from(h as u32) << 40)
                    ^ (u64::from(b as u32) << 20)
                    ^ (u64::from((a + 128) as u32) << 9)
                    ^ u64::from((d + 128) as u32),
            ),
        ))
    };
    let mut cells: BTreeMap<(i32, i32, i32), Part> = BTreeMap::new();
    let mut put = |dx: i32, dy: i32, dz: i32, part: Part| {
        let e = cells.entry((dx, dy, dz)).or_insert(part);
        if part > *e {
            *e = part;
        }
    };

    // The stem keeps its length: leaning, its top comes down and aside, bending as it goes.
    let length = (hf - 1.0).max(1.0);
    let lean = s.trunk_lean_deg * lean_share(draw(1, 0, 0, 0), draw(1, 1, 0, 0));
    let (sin, cos) = lean.to_radians().det_sin_cos();
    let top = ((length * cos).round() as i32).max(1) - 1;
    let shift = length * sin;
    let bend = 0.6 + 1.0 * draw(2, 0, 0, 0);
    let (ds, dc) = (TAU * draw(3, 0, 0, 0)).det_sin_cos();
    let slide = |dy: i32| -> (i32, i32) {
        let t = (f64::from(dy) / f64::from(top.max(1))).clamp(0.0, 1.0);
        let along = shift * t.det_powf(bend);
        ((along * dc).round() as i32, (along * ds).round() as i32)
    };
    // The stem is never wider than itself: one step aside at most per layer, on one axis, so
    // that two layers always share an edge (it lags behind a steep lean).
    let mut at = (0, 0);
    for dy in 0..=top {
        let to = slide(dy);
        if at.0 != to.0 {
            at.0 += (to.0 - at.0).signum();
        } else if at.1 != to.1 {
            at.1 += (to.1 - at.1).signum();
        }
        for dz in 0..w {
            for dx in 0..w {
                put(dx + at.0, dy, dz + at.1, Part::Log);
            }
        }
    }
    if !has_crown {
        return cells
            .into_iter()
            .map(|((x, y, z), p)| (x, y, z, p))
            .collect();
    }

    // The crown's heart: leaves around the top of the stem and one above.
    let (cx, cz) = (c + f64::from(at.0), c + f64::from(at.1));
    let ty = top + 1;
    for (ox, oz) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
        put(at.0 + ox, ty, at.1 + oz, Part::Leaves);
    }
    put(at.0, ty + 1, at.1, Part::Leaves);
    // Fronds: one block wide, rising a little then drooping, some leaves hanging under them.
    let reach = s.crown_radius_m * hf / s.height_m;
    let n = branch_number(s, h, draw(5, 0, 0, 0)).max(1);
    let first = TAU * draw(6, 0, 0, 0);
    for k in 0..n {
        let a = first + TAU * (f64::from(k) + 0.6 * (draw(7, k, 0, 0) - 0.5)) / f64::from(n);
        let (sin, cos) = a.det_sin_cos();
        let len = (reach * (0.75 + 0.25 * draw(8, k, 0, 0))).max(1.5);
        let rise = s.limb_rise * (0.6 + 0.8 * draw(9, k, 0, 0));
        // The tip ends this share of the length under the top.
        let droop = rise + 0.42 + 0.24 * draw(10, k, 0, 0);
        let side = if draw(11, k, 0, 0) < 0.5 { 1.0 } else { -1.0 };
        let mut last: Option<(i32, i32, i32)> = None;
        let steps = (2.0 * len).ceil() as i32;
        for i in 1..=steps {
            let u = f64::from(i) / f64::from(steps);
            let d = 0.5 + len * u;
            let x = (cx + d * cos).round() as i32;
            let z = (cz + d * sin).round() as i32;
            let y = (f64::from(ty) + len * (rise * u - droop * u * u)).round() as i32;
            if y < 1 {
                break;
            }
            // No gap where the frond falls faster than it goes out.
            if let Some((_, ly, _)) = last {
                for fill in (y + 1)..ly {
                    put(x, fill, z, Part::Leaves);
                }
            }
            put(x, y, z, Part::Leaves);
            // Leaflets on one side then the other, in the middle of the frond.
            if (0.3..0.75).contains(&u) && draw(12, k, i, 0) < 0.3 {
                let s2 = if i % 2 == 0 { side } else { -side };
                let px = (f64::from(x) - s2 * sin).round() as i32;
                let pz = (f64::from(z) + s2 * cos).round() as i32;
                put(px, y, pz, Part::Leaves);
                if y > 1 && draw(13, k, i, 0) < 0.5 {
                    put(px, y - 1, pz, Part::Leaves);
                }
            }
            last = Some((x, y, z));
        }
    }
    cells
        .into_iter()
        .map(|((x, y, z), p)| (x, y, z, p))
        .collect()
}

/// The layered model of `s` at `height` (see [`Shape::Layered`]).
fn build_layered(s: &Species, height: i32, has_crown: bool, seed: u64) -> Vec<ModelBlock> {
    use std::collections::BTreeMap;
    use std::f64::consts::TAU;

    let w = s.trunk_width;
    let h = height;
    let hf = f64::from(h);
    let c = f64::from(w - 1) / 2.0;
    // A fixed draw in [0, 1) per purpose and block (or branch).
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

    // 0 for a young plant (up to half the target size), 1 from 90 % of it.
    let size = hf / s.height_m;
    let age = ((size - 0.5) / 0.4).clamp(0.0, 1.0);
    let mix = |young: f64, old: f64| young + (old - young) * age;
    // Past the target size the crown widens less than the plant grows.
    let radius = s.crown_radius_m * (size.min(1.0) + 0.4 * (size - 1.0).max(0.0));
    let bare = s.trunk_share * mix(0.65, 1.0) * (0.85 + 0.3 * draw(1, 0, 0, 0));
    let lo = (bare * hf).max(1.0).min((hf - 2.0).max(1.0));

    // The top clump ends at the plant's height; the trunk stops inside it.
    let top_r = (radius * mix(0.6, 0.9 * s.clump_size)).max(1.0);
    let top_v = (top_r * mix(0.9, 0.5)).max(0.8);
    let top_y = hf - 0.5 - mix(1.0, 1.4) * top_v;
    let trunk_top = (top_y.round() as i32).clamp(0, (h - 2).max(0));
    for dz in 0..w {
        for dx in 0..w {
            for dy in 0..=trunk_top {
                put(dx, dy, dz, Part::Log);
            }
            if has_crown {
                for dy in trunk_top + 1..h {
                    put(dx, dy, dz, Part::Leaves);
                }
            }
        }
    }
    // Clumps: centre, horizontal radius, vertical radius.
    let mut clumps = vec![(c, top_y, c, top_r, top_v)];
    // The full crown of a young plant, around the trunk; it fades as the branches take over.
    if age < 0.5 {
        let half = 0.5 * (hf - lo);
        let r = radius * (1.0 - 0.5 * age);
        clumps.push((c, lo + 0.85 * half, c, r, 0.85 * half));
    }

    // Branches: one per slice of the trunk above the bare part, around it by the golden angle.
    let hi = (top_y - mix(0.2, 1.0) * top_v).max(lo);
    let n = branch_number(s, h, draw(2, 0, 0, 0));
    let first = TAU * draw(3, 0, 0, 0);
    for k in 0..n {
        // 0 at the lowest branch, 1 at the top clump.
        let u = (f64::from(k) + 0.8 * draw(4, k, 0, 0)) / f64::from(n);
        let start = (lo + (hi - lo) * u).round() as i32;
        if start > trunk_top {
            continue;
        }
        let a = first + 2.399_963 * f64::from(k) + 0.7 * (draw(5, k, 0, 0) - 0.5);
        // Clumps at the tip: flat on a tall plant; the lowest branches are uneven.
        let clump = radius * mix(0.45, s.clump_size) * (0.7 + 0.3 * draw(6, k, 0, 0));
        let v = (clump * mix(0.75, 0.4)).max(0.7);
        let length = radius * (1.0 - 0.45 * u) * (0.65 + 0.35 * draw(7, k, 0, 0));
        // The tip of the clump, not of the wood, reaches the crown's radius.
        let length = (length - 0.3 * clump).max(1.0);
        let climb = mix(0.7, 0.15) + mix(0.3, 0.35) * draw(8, k, 0, 0);
        let (sin, cos) = a.det_sin_cos();
        let (tx, tz) = (
            (c + length * cos).round() as i32,
            (c + length * sin).round() as i32,
        );
        let from = |t: i32| t.clamp(0, w - 1);
        let (mut x, mut y, mut z) = (from(tx), start, from(tz));
        let (sx, sz) = ((tx - x).abs(), (tz - z).abs());
        let (mut done_x, mut done_z) = (0, 0);
        let mut rise = 0.0;
        for step in 1..=sx + sz {
            // The axis that lags behind the straight line; one block up at most per block out.
            if done_z >= sz || (done_x < sx && (2 * done_x + 1) * sz <= (2 * done_z + 1) * sx) {
                x += (tx - x).signum();
                done_x += 1;
            } else {
                z += (tz - z).signum();
                done_z += 1;
            }
            rise += climb;
            if rise >= 1.0 && y + 1 < h - 1 {
                rise -= 1.0;
                y += 1;
            }
            put(x, y, z, Part::Log);
            // The upper branches also carry leaves halfway.
            if u > 0.6 && step == (sx + sz) / 2 {
                let r = 0.7 * clump;
                clumps.push((
                    f64::from(x),
                    f64::from(y) + 0.5 * v,
                    f64::from(z),
                    r,
                    0.8 * v,
                ));
            }
        }
        clumps.push((f64::from(x), f64::from(y) + 0.4 * v, f64::from(z), clump, v));
    }

    if has_crown {
        // The top of a clump is a bumpy dome: a column's top goes from `rise` radii at the
        // centre to nothing at the rim, moved by a draw shared by 2 × 2 columns and one of its
        // own. Flat below on a tall plant: plates with air between them.
        let rise = mix(1.1, 1.6);
        let under = mix(1.0, 0.45);
        for (i, &(cx, cy, cz, r, v)) in clumps.iter().enumerate() {
            let tag = 16 + i as u64;
            let (er, ev) = (r + 0.4, v + 0.4);
            let nr = er.ceil() as i32;
            let (bx, by, bz) = (cx.round() as i32, cy.round() as i32, cz.round() as i32);
            let (down, up) = ((ev * under).ceil() as i32, (ev * rise).ceil() as i32 + 1);
            for dz in bz - nr..=bz + nr {
                for dx in bx - nr..=bx + nr {
                    let d =
                        ((f64::from(dx) - cx).powi(2) + (f64::from(dz) - cz).powi(2)).sqrt() / er;
                    if d > 1.0 {
                        continue;
                    }
                    let bump = 1.4 * draw(tag, dx.div_euclid(2), 0, dz.div_euclid(2))
                        + 0.8 * draw(tag, dx, 1, dz)
                        - 1.1;
                    let top = ev * rise * (1.0 - d.det_powf(1.6)) + bump * (1.0 - 0.6 * d);
                    let bottom = ev * under * (1.0 - d * d).sqrt();
                    for dy in by - down..=by + up {
                        let y = f64::from(dy) - cy;
                        // Ragged edge, fixed per model; no leaf on the ground.
                        if dy < 1
                            || y < -bottom
                            || y > top.max(0.3)
                            || (d > 0.75 && draw(tag, dx, dy + 2, dz) < 0.35)
                        {
                            continue;
                        }
                        put(dx, dy, dz, Part::Leaves);
                    }
                }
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
    /// Which of the models of its height.
    pub variant: u8,
}

/// The draw of one vegetation cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellDraw {
    /// Place of the trunk in the cell along each axis, in `[0, 1)` (see [`CellDraw::offset`]).
    pub fx: f64,
    pub fz: f64,
    /// Uniform numbers in `[0, 1)`: density, species pick, size.
    pub u: f64,
    pub pick: f64,
    pub size: f64,
    /// Orientation, quarter turns.
    pub rot: u8,
    /// Model variant (modulo the species' variants).
    pub variant: u8,
}

impl CellDraw {
    /// Offset in its cell of a trunk `w` wide, with at least `gap` free blocks to any trunk
    /// of another cell: the trunk lies in `[0, cell - gap - w]` of its cell along each axis, so
    /// it ends `gap` blocks before the next cell at the latest, whatever the neighbour's
    /// width, diagonals and the seam included. Needs `w + gap <= cell`.
    pub fn offset(&self, cell: i32, gap: i32, w: i32) -> (i32, i32) {
        let n = f64::from((cell - gap - w + 1).max(1));
        ((self.fx * n) as i32, (self.fz * n) as i32)
    }
}

/// The draw of vegetation cell `(ci, cj)` (wrapped).
pub fn cell_draw(salt: u64, ci: i64, cj: i64) -> CellDraw {
    let h = mix64(salt ^ mix64(((ci as u64) << 32) ^ (cj as u64 & 0xFFFF_FFFF)));
    let h2 = mix64(h);
    let h3 = mix64(h2);
    CellDraw {
        fx: (h & 0xFFFF) as f64 / 65_536.0,
        fz: ((h >> 16) & 0xFFFF) as f64 / 65_536.0,
        u: ((h >> 32) & 0xFF_FFFF) as f64 / f64::from(1 << 24),
        pick: unit(h2),
        size: unit(h3),
        rot: (h3 & 3) as u8,
        variant: ((h3 >> 2) & 0xFF) as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spruce() -> SpeciesModels {
        SpeciesModels::new(&reference_species()[0], &Blocks::builtin()).expect("spruce")
    }

    #[test]
    fn spruce_models_have_one_trunk_and_no_leaf_on_it() {
        let s = spruce();
        assert!(s.is_tree());
        for h in 17..=31 {
            let m = s.model(h, 0);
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
    fn the_game_reads_the_workshop_file() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/species.toml");
        let text = std::fs::read_to_string(path).expect("config/species.toml");
        // The file holds the species and the vegetation only, and the game's default is it.
        let cfg = crate::terrain::VoxelConfig::from_toml(&text).expect("valid file");
        assert_eq!(cfg, crate::terrain::VoxelConfig::default());
        assert!(default_species().len() > 2);
        let names: Vec<_> = default_species().into_iter().map(|s| s.name).collect();
        for v in default_vegetation() {
            for p in &v.plants {
                assert!(names.contains(p), "{}: no species {p}", v.biome);
            }
        }
    }

    #[test]
    fn heights_stay_within_the_jitter() {
        for sp in reference_species() {
            let m = SpeciesModels::new(&sp, &Blocks::builtin()).expect("species");
            let (lo, hi) = (
                sp.height_m * (1.0 - sp.size_jitter) - 0.5,
                sp.height_m * (1.0 + sp.size_jitter) + 0.5,
            );
            let mut seen = std::collections::BTreeSet::new();
            for k in 0..2000 {
                let d = cell_draw(3, k, 7 * k);
                let h = m.height(d.size);
                assert!((lo..=hi).contains(&f64::from(h)), "{}: {h}", sp.name);
                assert_eq!(m.model(h, 0).iter().map(|q| q.1).max(), Some(h - 1));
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
        let mut s = reference_species()[0].clone();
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
                    let mut s = reference_species()[0].clone();
                    s.shape = shape;
                    s.height_m = height;
                    s.size_jitter = jitter;
                    let m = SpeciesModels::new(&s, &b).expect("valid species");
                    for size in [0.0, 0.5, 0.999] {
                        let h = m.height(size);
                        assert!(
                            h >= 1 && !m.model(h, 0).is_empty(),
                            "{shape:?} {height} {jitter}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn branched_wood_holds_together_and_branches_carry_leaves() {
        let mut s = reference_species()[0].clone();
        s.shape = Shape::Branched;
        s.height_m = 20.0;
        s.crown_radius_m = 6.0;
        s.trunk_share = 0.25;
        for w in 1..=2 {
            s.trunk_width = w;
            let m = SpeciesModels::new(&s, &Blocks::builtin()).expect("valid species");
            for h in 14..=26 {
                let model = m.model(h, 0);
                assert!(model.iter().any(|q| (q.0, q.1, q.2) == (0, h - 1, 0)));
                let logs: Vec<_> = model.iter().filter(|q| q.3 == Part::Log).collect();
                // Every log is reached from the foot through shared faces or edges.
                let mut seen = vec![false; logs.len()];
                let mut todo = vec![logs.iter().position(|q| q.1 == 0).unwrap()];
                seen[todo[0]] = true;
                while let Some(i) = todo.pop() {
                    for (j, q) in logs.iter().enumerate() {
                        let d = [logs[i].0 - q.0, logs[i].1 - q.1, logs[i].2 - q.2];
                        let sum: i32 = d.iter().map(|v| v.abs()).sum();
                        if !seen[j] && sum <= 2 && d.iter().all(|v| v.abs() <= 1) {
                            seen[j] = true;
                            todo.push(j);
                        }
                    }
                }
                assert!(seen.iter().all(|&v| v), "height {h}: floating wood");
                let off = logs
                    .iter()
                    .any(|q| q.0 < 0 || q.0 >= w || q.2 < 0 || q.2 >= w);
                assert!(off, "height {h}: no branch");
                assert!(model.iter().any(|q| q.3 == Part::Leaves));
            }
        }
    }

    #[test]
    fn branched_plants_of_one_height_differ_and_may_rise_past_it() {
        let mut s = reference_species()[0].clone();
        s.shape = Shape::Branched;
        (s.height_m, s.crown_radius_m, s.trunk_share) = (22.0, 6.5, 0.25);
        let m = SpeciesModels::new(&s, &Blocks::builtin()).expect("valid species");
        let mut past = false;
        for h in 15..=29 {
            for a in 0..4 {
                for b in 0..a {
                    assert_ne!(m.model(h, a), m.model(h, b), "height {h}: {a} and {b}");
                }
                assert_eq!(m.model(h, a), m.model(h, a + 4));
                past |= m.model(h, a).iter().any(|q| q.1 >= h);
            }
        }
        assert!(past, "a side clump cut at the height");
        // The other shapes keep one model per height.
        assert_eq!(spruce().model(24, 0), spruce().model(24, 3));
    }

    #[test]
    fn spreading_crowns_go_from_low_to_tall_on_connected_wood() {
        let mut s = reference_species()[0].clone();
        s.shape = Shape::Spreading;
        (s.height_m, s.crown_radius_m, s.trunk_share) = (16.0, 8.0, 0.22);
        for w in 1..=3 {
            s.trunk_width = w;
            let m = SpeciesModels::new(&s, &Blocks::builtin()).expect("valid species");
            for h in 11..=21 {
                let tops: Vec<i32> = (0..4)
                    .map(|v| m.model(h, v).iter().map(|q| q.1).max().unwrap())
                    .collect();
                assert!(tops[0] < tops[3], "height {h}: {tops:?}");
                for v in 0..4 {
                    let logs: std::collections::BTreeSet<_> = m
                        .model(h, v)
                        .iter()
                        .filter(|q| q.3 == Part::Log)
                        .map(|q| (q.0, q.1, q.2))
                        .collect();
                    // Every log is reached from the foot through shared faces or edges.
                    let mut seen = std::collections::BTreeSet::from([(0, 0, 0)]);
                    let mut todo = vec![(0, 0, 0)];
                    while let Some((x, y, z)) = todo.pop() {
                        for q in &logs {
                            let d = [q.0 - x, q.1 - y, q.2 - z].map(i32::abs);
                            if d.iter().all(|&v| v <= 1)
                                && d.iter().sum::<i32>() <= 2
                                && seen.insert(*q)
                            {
                                todo.push(*q);
                            }
                        }
                    }
                    assert_eq!(seen, logs, "height {h}, variant {v}, width {w}");
                    // Plants under the target size have a one-block trunk instead of two.
                    if w == 2 {
                        assert_eq!(logs.contains(&(1, 1, 1)), h >= 16, "height {h}");
                    }
                }
            }
        }
    }

    #[test]
    fn layered_crowns_rise_with_age_on_connected_wood() {
        let mut s = reference_species()[0].clone();
        s.shape = Shape::Layered;
        (s.height_m, s.size_jitter) = (20.0, 0.55);
        (s.crown_radius_m, s.trunk_share, s.branch_max) = (7.0, 0.5, 12);
        for w in 1..=2 {
            s.trunk_width = w;
            let m = SpeciesModels::new(&s, &Blocks::builtin()).expect("valid species");
            for h in 9..=31 {
                for v in 0..4 {
                    let model = m.model(h, v);
                    let logs: std::collections::BTreeSet<_> = model
                        .iter()
                        .filter(|q| q.3 == Part::Log)
                        .map(|q| (q.0, q.1, q.2))
                        .collect();
                    // Every log is reached from the foot through shared faces or edges.
                    let mut seen = std::collections::BTreeSet::from([(0, 0, 0)]);
                    let mut todo = vec![(0, 0, 0)];
                    while let Some((x, y, z)) = todo.pop() {
                        for q in &logs {
                            let d = [q.0 - x, q.1 - y, q.2 - z].map(i32::abs);
                            if d.iter().all(|&v| v <= 1)
                                && d.iter().sum::<i32>() <= 2
                                && seen.insert(*q)
                            {
                                todo.push(*q);
                            }
                        }
                    }
                    assert_eq!(seen, logs, "height {h}, variant {v}, width {w}");
                    // Bare foot, and a larger bare share on tall plants.
                    let low = model.iter().filter(|q| q.3 == Part::Leaves).map(|q| q.1);
                    let low = f64::from(low.min().unwrap()) / f64::from(h);
                    if h >= 20 {
                        assert!(low > 0.33, "height {h}, variant {v}: leaves from {low}");
                    } else if h <= 10 {
                        assert!((0.1..0.45).contains(&low), "height {h}, variant {v}: {low}");
                    }
                }
            }
        }
    }

    #[test]
    fn steep_limbs_show_under_a_high_bumpy_crown_and_some_trunks_lean() {
        let mut s = reference_species()[0].clone();
        s.shape = Shape::Spreading;
        (s.height_m, s.crown_radius_m, s.trunk_share) = (16.0, 6.5, 0.5);
        (s.clump_size, s.crown_low) = (0.35, 0.9);
        let b = Blocks::builtin();
        let flat = SpeciesModels::new(&s, &b).expect("valid species");
        (s.limb_rise, s.crown_bump) = (0.9, 2.0);
        let straight = SpeciesModels::new(&s, &b).expect("valid species");
        s.trunk_lean_deg = 75.0;
        let steep = SpeciesModels::new(&s, &b).expect("valid species");
        for h in 11..=21 {
            for v in 0..4 {
                let low = |m: &SpeciesModels| {
                    let leaves = m.model(h, v).iter().filter(|q| q.3 == Part::Leaves);
                    leaves.map(|q| q.1).min().unwrap()
                };
                assert!(low(&straight) > low(&flat), "height {h}, variant {v}");
                assert!(f64::from(low(&straight)) > 0.5 * f64::from(h));
                let logs: std::collections::BTreeSet<_> = steep
                    .model(h, v)
                    .iter()
                    .filter(|q| q.3 == Part::Log)
                    .map(|q| (q.0, q.1, q.2))
                    .collect();
                let mut seen = std::collections::BTreeSet::from([(0, 0, 0)]);
                let mut todo = vec![(0, 0, 0)];
                while let Some((x, y, z)) = todo.pop() {
                    for q in &logs {
                        let d = [q.0 - x, q.1 - y, q.2 - z].map(i32::abs);
                        if d.iter().all(|&v| v <= 1)
                            && d.iter().sum::<i32>() <= 2
                            && seen.insert(*q)
                        {
                            todo.push(*q);
                        }
                    }
                }
                assert_eq!(seen, logs, "height {h}, variant {v}: floating wood");
            }
        }
        assert_ne!(steep.models, straight.models);
    }

    #[test]
    fn aged_species_follow_their_population_and_widen() {
        let mut s = reference_species()[0].clone();
        s.shape = Shape::Spreading;
        (s.height_m, s.size_jitter, s.crown_radius_m) = (8.0, 0.25, 4.5);
        (s.max_age, s.trunk_width, s.trunk_share, s.variants) = (200.0, 3, 0.25, 32);
        let pop = population(&s);
        let share = |lo: f64, hi: f64| {
            pop.iter().filter(|p| (lo..hi).contains(&p.1)).count() as f64 / pop.len() as f64
        };
        for (lo, hi, want) in [
            (0.0, 35.0, 0.334),
            (35.0, 150.0, 0.591),
            (150.0, 200.0, 0.075),
        ] {
            assert!(
                (share(lo, hi) - want).abs() < 0.005,
                "{lo}: {}",
                share(lo, hi)
            );
        }
        let m = SpeciesModels::new(&s, &Blocks::builtin()).expect("valid species");
        assert_eq!((m.height(0.0), m.height(1.0)), (2, 10));
        // Plants drawn as the game does: trunk widths in the population's shares.
        let mut widths = [0; 3];
        let n = 20_000;
        for k in 0..n {
            let d = cell_draw(11, k, 3 * k);
            let model = m.model(m.height(d.size), d.variant);
            let has = |w: i32| model.contains(&(w, 1, w, Part::Log));
            widths[usize::from(has(1)) + usize::from(has(2))] += 1;
        }
        let part = widths.map(|w| f64::from(w) / n as f64);
        assert!((part[1] - 0.30).abs() < 0.04, "{part:?}");
        assert!((0.01..0.035).contains(&part[2]), "{part:?}");
        // Wood in one piece.
        for h in 2..=10 {
            for v in 0..32 {
                let logs: std::collections::BTreeSet<_> = m
                    .model(h, v)
                    .iter()
                    .filter(|q| q.3 == Part::Log)
                    .map(|q| (q.0, q.1, q.2))
                    .collect();
                let mut seen = std::collections::BTreeSet::from([(0, 0, 0)]);
                let mut todo = vec![(0, 0, 0)];
                while let Some((x, y, z)) = todo.pop() {
                    for q in &logs {
                        let d = [q.0 - x, q.1 - y, q.2 - z].map(i32::abs);
                        if d.iter().all(|&v| v <= 1)
                            && d.iter().sum::<i32>() <= 2
                            && seen.insert(*q)
                        {
                            todo.push(*q);
                        }
                    }
                }
                assert_eq!(seen, logs, "height {h}, variant {v}");
            }
        }
    }

    #[test]
    fn willow_strands_hang_under_the_crown_and_above_the_floor() {
        let mut s = reference_species()[0].clone();
        s.shape = Shape::Spreading;
        (s.height_m, s.crown_radius_m, s.trunk_share) = (12.0, 6.5, 0.4);
        (s.trunk_width, s.clump_size, s.crown_low) = (2, 0.4, 0.85);
        let b = Blocks::builtin();
        let bare = SpeciesModels::new(&s, &b).expect("valid species");
        s.leaf_hang_m = 6.0;
        let hung = SpeciesModels::new(&s, &b).expect("valid species");
        for h in 9..=15 {
            for v in 0..4 {
                let set = |m: &SpeciesModels| -> std::collections::BTreeSet<_> {
                    m.model(h, v).iter().copied().collect()
                };
                let (before, after) = (set(&bare), set(&hung));
                // Only leaves are added, nothing is removed.
                assert!(before.is_subset(&after), "height {h}, variant {v}");
                let added: Vec<_> = after.difference(&before).collect();
                assert!(added.len() > 10, "height {h}, variant {v}: {}", added.len());
                let floor = (0.3 * f64::from(h)).round() as i32;
                for q in added {
                    assert_eq!(q.3, Part::Leaves);
                    assert!(q.1 >= floor, "height {h}, variant {v}: {q:?}");
                }
            }
        }
    }

    #[test]
    fn palms_have_a_bare_stem_and_fronds() {
        let mut s = reference_species()[0].clone();
        s.shape = Shape::Palm;
        (s.height_m, s.crown_radius_m, s.trunk_lean_deg) = (12.0, 4.5, 40.0);
        (s.branch_min, s.branch_max, s.limb_rise, s.variants) = (6, 9, 0.35, 8);
        let m = SpeciesModels::new(&s, &Blocks::builtin()).expect("valid species");
        let mut leaning = 0;
        for h in 8..=16 {
            for v in 0..8 {
                let model = m.model(h, v);
                let logs: std::collections::BTreeSet<_> = model
                    .iter()
                    .filter(|q| q.3 == Part::Log)
                    .map(|q| (q.0, q.1, q.2))
                    .collect();
                // One log a layer, each sharing a face or an edge with the one below.
                let top = logs.iter().map(|q| q.1).max().unwrap();
                assert_eq!(logs.len() as i32, top + 1, "height {h}, variant {v}");
                let layer = |y: i32| *logs.iter().find(|q| q.1 == y).unwrap();
                assert_eq!(layer(0), (0, 0, 0));
                for y in 1..=top {
                    let (a, b) = (layer(y - 1), layer(y));
                    assert!(
                        (a.0 - b.0).abs() + (a.2 - b.2).abs() <= 1,
                        "height {h}, {v}"
                    );
                }
                // No leaf below the top third of the stem, none on the ground.
                let low = model
                    .iter()
                    .filter(|q| q.3 == Part::Leaves)
                    .map(|q| q.1)
                    .min();
                assert!(
                    low.unwrap() >= 1 && low.unwrap() * 3 > top,
                    "height {h}, {v}"
                );
                leaning += i32::from(logs.iter().any(|q| q.0 != 0 || q.2 != 0));
            }
        }
        assert!(leaning > 20, "{leaning} leaning stems");
    }

    #[test]
    fn large_leans_are_rare() {
        let mut bins = [0; 6];
        for k in 0..10_000 {
            let x = lean_share(unit(mix64(k)), unit(mix64(!k)));
            assert!((0.0..=1.0).contains(&x));
            bins[(x * 5.0) as usize] += 1;
        }
        // Per fifth of the largest lean: always fewer; 58 % in the first, 0.1 % in the last.
        assert!(bins.windows(2).all(|w| w[0] > w[1]), "{bins:?}");
        assert!(
            (5_500..6_000).contains(&bins[0]) && bins[4] + bins[5] < 40,
            "{bins:?}"
        );
    }

    #[test]
    fn taller_plants_may_have_more_branches() {
        let mut s = reference_species()[0].clone();
        (s.height_m, s.branch_min, s.branch_max) = (20.0, 3, 8);
        let top = |h| branch_number(&s, h, 0.999);
        assert_eq!((top(14), top(20), top(26)), (6, 8, 10));
        for h in [1, 14, 20, 26] {
            assert_eq!(branch_number(&s, h, 0.0), 3);
        }
        // The least wins over a smaller most.
        s.branch_max = 1;
        assert_eq!(branch_number(&s, 20, 0.999), 3);
    }

    #[test]
    fn out_of_range_parameters_are_named() {
        let b = Blocks::builtin();
        for sp in reference_species() {
            assert_eq!(sp.validate(&b), Ok(()), "{}", sp.name);
        }
        let mut s = reference_species()[0].clone();
        s.trunk_share = 1.5;
        assert!(s.validate(&b).unwrap_err().starts_with("trunk_share"));
        assert!(SpeciesModels::new(&s, &b).is_none());
        let mut s = reference_species()[0].clone();
        s.trunk_width = 0;
        assert!(s.validate(&b).unwrap_err().starts_with("trunk_width"));
    }

    #[test]
    fn draws_are_deterministic_and_inside_the_cell() {
        for k in 0..1000 {
            let d = cell_draw(7, k, -k);
            assert!((0.0..1.0).contains(&d.fx) && (0.0..1.0).contains(&d.fz));
            for w in 1..=MAX_TRUNK_WIDTH {
                let (ox, oz) = d.offset(8, 2, w);
                assert!(
                    (0..=6 - w).contains(&ox) && (0..=6 - w).contains(&oz),
                    "{w}"
                );
            }
            assert!((0.0..1.0).contains(&d.u) && (0.0..1.0).contains(&d.pick));
            assert!((0.0..1.0).contains(&d.size) && d.rot < 4);
            assert_eq!(cell_draw(7, k, -k), d);
        }
    }
}
