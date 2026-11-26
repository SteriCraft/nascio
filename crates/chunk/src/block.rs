//! Block table of a world (spec §5): block names → `u16` ids, assigned at generation (the
//! game's blocks first, in the order of `config/blocks.toml` ([`builtin_specs`]), then the
//! catalogue's ore blocks) and stored with the world as `blocks.toml` (name, colour, matter,
//! density, render). The server sends it to the client at connection (`ServerHello`). Code
//! refers to blocks by name. How textures are picked and tinted per block ([`BlockSpec`]) is
//! read by the client from the same compiled-in file.

use serde::{Deserialize, Serialize};

/// A block id.
pub type BlockId = u16;

/// Air is always id 0 (validated by the registry): empty chunks are all zeros.
pub const AIR: BlockId = 0;

/// How a block takes part in rendering and physics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Matter {
    /// Nothing: faces next to it are visible.
    Empty,
    /// Opaque solid.
    Solid,
    /// Translucent fluid: hides nothing, but its surface is drawn.
    Fluid,
    /// Thin opaque layer at the bottom of its cell (snow cover): hides nothing.
    Layer,
}

/// How a block is drawn (L3: declared, no longer deduced from its name).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Render {
    /// Opaque solid.
    #[default]
    Opaque,
    /// Foliage: solid but see-through (it hides no face, its own included), cut out by its
    /// texture's alpha; its sides keep their green under the seasonal snow.
    Cutout,
    /// Solid seen through with blending (glass). Until the mesher has a translucent solid, it
    /// is meshed and drawn as `cutout`.
    Translucent,
}

impl Render {
    /// Whether the block is meshed as foliage (see-through, hides no face).
    pub fn see_through(self) -> bool {
        self != Render::Opaque
    }
}

/// Definition of one block type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockDef {
    pub id: u16,
    pub name: String,
    /// sRGB colour without texture (and of the far ground).
    pub color: [u8; 3],
    pub matter: Matter,
    /// Density in kg/m³ (0 for air), for later physics.
    pub density: f32,
    /// Required: a world made before it (L3) has to be generated again.
    pub render: Render,
}

/// Tint of a block's textures (a tinted texture is grey, brought back to the tint on average).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tint {
    /// The texture as is.
    #[default]
    None,
    /// The climate's grass tint.
    Climate,
    /// The block's own colour.
    Color,
    /// A fixed sRGB colour.
    Fixed([u8; 3]),
}

impl Tint {
    /// Tint of a face whose texture has a mean linear luminance of `1 / k`, on a block of
    /// linear colour `own`: the face's mean colour is the tint.
    pub fn face_tint(self, k: f32, own: [f32; 3]) -> FaceTint {
        match self {
            Tint::None => FaceTint::None,
            Tint::Climate => FaceTint::Climate(k),
            Tint::Color => FaceTint::Fixed(own.map(|c| c * k)),
            Tint::Fixed(c) => FaceTint::Fixed(c.map(|v| srgb_to_linear(f32::from(v) / 255.0) * k)),
        }
    }
}

/// A block of `config/blocks.toml` (and of the workshop's own `blocks.toml`): its definition
/// and how its textures are picked and tinted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockSpec {
    pub name: String,
    /// sRGB colour without texture.
    pub color: [u8; 3],
    #[serde(default = "default_matter")]
    pub matter: Matter,
    /// kg/m³.
    #[serde(default = "default_density")]
    pub density: f32,
    #[serde(default)]
    pub render: Render,
    /// Tint of every face.
    #[serde(default)]
    pub tint: Tint,
    /// Tint of the top face (default: `tint`).
    #[serde(default)]
    pub top_tint: Option<Tint>,
    /// Images of another block while this one has none of its own (stand-in, alias).
    #[serde(default)]
    pub texture: Option<String>,
    /// Texture stems per face, whatever exists; unset faces follow the naming rule.
    #[serde(default)]
    pub top: Option<String>,
    #[serde(default)]
    pub side: Option<String>,
    #[serde(default)]
    pub bottom: Option<String>,
}

fn default_matter() -> Matter {
    Matter::Solid
}

fn default_density() -> f32 {
    600.0
}

impl BlockSpec {
    /// The registry entry of this block at `id`.
    pub fn def(&self, id: u16) -> BlockDef {
        BlockDef {
            id,
            name: self.name.clone(),
            color: self.color,
            matter: self.matter,
            density: self.density,
            render: self.render,
        }
    }
}

/// A `[[block]]` list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockSpecs {
    #[serde(rename = "block", default)]
    pub blocks: Vec<BlockSpec>,
}

impl BlockSpecs {
    pub fn from_toml(s: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(s)?)
    }

    pub fn find(&self, name: &str) -> Option<&BlockSpec> {
        self.blocks.iter().find(|b| b.name == name)
    }
}

/// The game's blocks, compiled in: `config/blocks.toml`.
pub const DEFAULT_BLOCKS_TOML: &str = include_str!("../../../config/blocks.toml");

/// The game's blocks ([`DEFAULT_BLOCKS_TOML`]), in id order of a new world.
pub fn builtin_specs() -> &'static BlockSpecs {
    static S: std::sync::OnceLock<BlockSpecs> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        BlockSpecs::from_toml(DEFAULT_BLOCKS_TOML)
            .unwrap_or_else(|e| panic!("config/blocks.toml: {e}"))
    })
}

/// Texture stems and tints of a block's faces: `[top, side, bottom]`.
///
/// The block's own images (`name`, `name_top`, `_side`, `_bottom`, `_end`) win; without any,
/// those of `spec.texture`. Faces follow the naming rule (`_top` / `_bottom`, then `_end`, then
/// `_side`, then the stem; sides `_side`, then the stem), except those `spec` names.
pub fn face_looks(
    name: &str,
    spec: Option<&BlockSpec>,
    has_image: impl Fn(&str) -> bool,
) -> [(String, Tint); 3] {
    let own = ["", "_top", "_side", "_bottom", "_end"]
        .iter()
        .any(|f| has_image(&format!("{name}{f}")));
    let stem = match spec.and_then(|s| s.texture.as_deref()) {
        Some(t) if !own => t,
        _ => name,
    };
    let pick = |faces: &[&str]| -> String {
        faces
            .iter()
            .map(|f| format!("{stem}{f}"))
            .find(|s| has_image(s))
            .unwrap_or_else(|| stem.to_string())
    };
    let over = |f: Option<&String>, faces: &[&str]| f.cloned().unwrap_or_else(|| pick(faces));
    let tint = spec.map_or(Tint::None, |s| s.tint);
    [
        (
            over(
                spec.and_then(|s| s.top.as_ref()),
                &["_top", "_end", "_side", ""],
            ),
            spec.and_then(|s| s.top_tint).unwrap_or(tint),
        ),
        (
            over(spec.and_then(|s| s.side.as_ref()), &["_side", ""]),
            tint,
        ),
        (
            over(
                spec.and_then(|s| s.bottom.as_ref()),
                &["_bottom", "_end", "_side", ""],
            ),
            tint,
        ),
    ]
}

/// The registry, indexed by id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockRegistry {
    #[serde(rename = "block")]
    pub blocks: Vec<BlockDef>,
}

impl BlockRegistry {
    /// The game's blocks ([`builtin_specs`]), without the ores of a catalogue.
    pub fn builtin() -> Self {
        let blocks = builtin_specs()
            .blocks
            .iter()
            .enumerate()
            .map(|(i, b)| b.def(i as u16))
            .collect();
        Self { blocks }
    }

    /// Id of a block name.
    pub fn id(&self, name: &str) -> Option<u16> {
        self.blocks
            .iter()
            .position(|b| b.name == name)
            .map(|i| i as u16)
    }

    pub fn to_toml(&self) -> anyhow::Result<String> {
        Ok(toml::to_string(self)?)
    }

    pub fn from_toml(s: &str) -> anyhow::Result<Self> {
        let r: Self = toml::from_str(s)?;
        r.validate()?;
        Ok(r)
    }

    /// Ids are `0..n` in order, names unique, `air` is id 0 and empty.
    pub fn validate(&self) -> anyhow::Result<()> {
        for (i, b) in self.blocks.iter().enumerate() {
            anyhow::ensure!(
                usize::from(b.id) == i,
                "block {} has id {} at {i}",
                b.name,
                b.id
            );
            anyhow::ensure!(
                self.blocks[..i].iter().all(|o| o.name != b.name),
                "duplicate block {}",
                b.name
            );
        }
        anyhow::ensure!(
            self.blocks
                .first()
                .is_some_and(|b| b.name == "air" && b.matter == Matter::Empty),
            "block 0 must be air"
        );
        Ok(())
    }
}

/// Colour multiplying a textured face (vertex colour).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FaceTint {
    /// White: the texture as is.
    None,
    /// The chunk's climate grass tint (`ChunkTint::at`) times the factor when the block is the
    /// chunk's tinted block (`tint.grass`), white otherwise. The factor brings a grey texture's
    /// mean back to the tint (1 / its mean linear luminance).
    Climate(f32),
    /// A fixed linear RGB colour.
    Fixed([f32; 3]),
}

/// Texture of one face: layer in the block texture array and its tint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceTexture {
    pub layer: u16,
    pub tint: FaceTint,
}

/// Textures of a block's faces: top (+y), sides (±x, ±z), bottom (−y). `None`: the face keeps
/// the block colour.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlockTextures {
    pub top: Option<FaceTexture>,
    pub side: Option<FaceTexture>,
    pub bottom: Option<FaceTexture>,
}

/// The block table with what meshing needs per id (matter, linear colour, foliage, textures).
#[derive(Clone, Debug)]
pub struct Blocks {
    registry: BlockRegistry,
    matter: Vec<Matter>,
    linear: Vec<[f32; 3]>,
    foliage: Vec<bool>,
    textures: Vec<BlockTextures>,
}

impl Blocks {
    pub fn new(registry: BlockRegistry) -> anyhow::Result<Self> {
        registry.validate()?;
        let matter = registry.blocks.iter().map(|b| b.matter).collect();
        let linear = registry
            .blocks
            .iter()
            .map(|b| b.color.map(|c| srgb_to_linear(f32::from(c) / 255.0)))
            .collect();
        let foliage = registry
            .blocks
            .iter()
            .map(|b| b.render.see_through())
            .collect();
        let textures = vec![BlockTextures::default(); registry.blocks.len()];
        Ok(Self {
            registry,
            matter,
            linear,
            foliage,
            textures,
        })
    }

    /// The rock-column blocks only.
    pub fn builtin() -> Self {
        Self::new(BlockRegistry::builtin()).expect("valid built-in registry")
    }

    pub fn registry(&self) -> &BlockRegistry {
        &self.registry
    }

    pub fn len(&self) -> usize {
        self.matter.len()
    }

    pub fn is_empty(&self) -> bool {
        self.matter.is_empty()
    }

    /// Definition of an id (unknown ids panic: the registry is closed).
    pub fn def(&self, id: BlockId) -> &BlockDef {
        &self.registry.blocks[usize::from(id)]
    }

    /// Id of a block name.
    pub fn id(&self, name: &str) -> Option<BlockId> {
        self.registry.id(name)
    }

    #[inline]
    pub fn matter(&self, id: BlockId) -> Matter {
        self.matter[usize::from(id)]
    }

    #[inline]
    pub fn is_solid(&self, id: BlockId) -> bool {
        self.matter(id) == Matter::Solid
    }

    /// Whether a block is foliage: see-through for meshing (it hides no face), drawn cut out by
    /// its texture's alpha, its sides green under the seasonal snow.
    #[inline]
    pub fn is_foliage(&self, id: BlockId) -> bool {
        self.foliage[usize::from(id)]
    }

    /// Sets the face textures of every block (one entry per id).
    pub fn set_textures(&mut self, textures: Vec<BlockTextures>) -> anyhow::Result<()> {
        anyhow::ensure!(
            textures.len() == self.len(),
            "{} textures for {} blocks",
            textures.len(),
            self.len()
        );
        self.textures = textures;
        Ok(())
    }

    /// Face textures of a block.
    #[inline]
    pub fn textures(&self, id: BlockId) -> &BlockTextures {
        &self.textures[usize::from(id)]
    }

    /// Texture of the face of `id` whose normal is `sign` along `normal_axis`: top for +y,
    /// bottom for −y, side otherwise.
    #[inline]
    pub fn face_texture(&self, id: BlockId, normal_axis: usize, sign: i32) -> Option<FaceTexture> {
        let t = self.textures(id);
        match (normal_axis, sign > 0) {
            (1, true) => t.top,
            (1, false) => t.bottom,
            _ => t.side,
        }
    }

    /// Linear-light RGB of a block colour (for vertex colours).
    #[inline]
    pub fn linear(&self, id: BlockId) -> [f32; 3] {
        self.linear[usize::from(id)]
    }
}

/// sRGB transfer function, inverse.
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_table_is_valid_and_round_trips() {
        let r = BlockRegistry::builtin();
        r.validate().unwrap();
        assert_eq!(r.id("air"), Some(AIR));
        assert_eq!(BlockRegistry::from_toml(&r.to_toml().unwrap()).unwrap(), r);
        let b = Blocks::new(r).unwrap();
        let (granite, water) = (b.id("granite").unwrap(), b.id("water").unwrap());
        assert!(b.is_solid(granite) && !b.is_solid(water) && !b.is_solid(AIR));
        assert_eq!(b.matter(water), Matter::Fluid);
        assert!(b.is_foliage(b.id("spruce_leaves").unwrap()));
        assert!(!b.is_foliage(granite));
    }

    #[test]
    fn the_game_file_declares_the_looks() {
        let specs = builtin_specs();
        let r = BlockRegistry::builtin();
        assert_eq!(r.blocks.len(), specs.blocks.len());
        for b in &specs.blocks {
            // Every leaf block is foliage with a fixed tint; stand-ins have images of their own.
            if b.name.ends_with("_leaves") {
                assert_eq!(b.render, Render::Cutout, "{}", b.name);
                assert!(matches!(b.tint, Tint::Fixed(_)), "{}", b.name);
            }
            if let Some(t) = &b.texture {
                let s = specs
                    .find(t)
                    .unwrap_or_else(|| panic!("{}: no block {t}", b.name));
                assert!(s.texture.is_none() || b.name == "snow_layer", "{t}");
                assert_eq!(s.render, b.render, "{} -> {t}", b.name);
            }
        }
        // Stand-in only while the block has no image; faces named by the file win.
        let pine = specs.find("pine_log");
        let none = face_looks("pine_log", pine, |_| false);
        assert_eq!(none[1].0, "oak_log");
        let imgs = ["oak_log", "oak_log_end", "pine_log_end"];
        assert_eq!(
            face_looks("pine_log", pine, |f| f == "oak_log" || f == "oak_log_end")[0].0,
            "oak_log_end"
        );
        let own = face_looks("pine_log", pine, |f| imgs[2] == f);
        assert_eq!(
            (own[0].0.as_str(), own[1].0.as_str()),
            ("pine_log_end", "pine_log")
        );
        let grass = face_looks("grass", specs.find("grass"), |f| {
            f == "grass_top" || f == "grass"
        });
        assert_eq!(grass[0], ("grass_top".to_string(), Tint::Climate));
        assert_eq!(grass[1], ("grass".to_string(), Tint::None));
        assert_eq!(grass[2].0, "dirt");
        assert_eq!(
            face_looks("snow_layer", specs.find("snow_layer"), |f| f == "snow")[1].0,
            "snow"
        );
        assert_eq!(
            face_looks("water", specs.find("water"), |_| true)[1].1,
            Tint::Color
        );
    }

    #[test]
    fn face_textures_are_set_and_picked_per_face() {
        let mut b = Blocks::builtin();
        assert!(b.set_textures(vec![BlockTextures::default(); 3]).is_err());
        let granite = b.id("granite").unwrap();
        let tex = |layer| {
            Some(FaceTexture {
                layer,
                tint: FaceTint::None,
            })
        };
        let mut t = vec![BlockTextures::default(); b.len()];
        t[usize::from(granite)] = BlockTextures {
            top: tex(1),
            side: tex(2),
            bottom: tex(3),
        };
        b.set_textures(t).unwrap();
        assert_eq!(b.face_texture(granite, 1, 1), tex(1));
        assert_eq!(b.face_texture(granite, 1, -1), tex(3));
        for (d, s) in [(0, 1), (0, -1), (2, 1), (2, -1)] {
            assert_eq!(b.face_texture(granite, d, s), tex(2));
        }
        assert_eq!(b.face_texture(AIR, 1, 1), None);
    }

    #[test]
    fn invalid_tables_are_refused() {
        let mut r = BlockRegistry::builtin();
        r.blocks.swap(0, 1);
        assert!(Blocks::new(r).is_err(), "air must be id 0");
        let mut r = BlockRegistry::builtin();
        r.blocks[2].name = "water".into();
        assert!(Blocks::new(r).is_err(), "duplicate name");
        let mut r = BlockRegistry::builtin();
        r.blocks[3].id = 9;
        assert!(Blocks::new(r).is_err(), "ids in order");
    }
}
