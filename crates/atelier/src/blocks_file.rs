//! Blocks of the workshop: the game's registry (rock column and the ores of the deposit
//! catalogue, as a new world gets them) plus the blocks that the workshop's own `blocks.toml`
//! declares (`config/atelier/blocks.toml`), appended after them. They live in the workshop only
//! until the game takes them in (roadmap, vegetation step 6).

use nascio_chunk::block::{BlockDef, BlockRegistry, Matter};
use serde::{Deserialize, Serialize};

/// How a declared block is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Render {
    /// Opaque solid.
    #[default]
    Opaque,
    /// Solid cut out by its texture's alpha (leaves): it hides no face.
    Cutout,
    /// Solid seen through with blending (glass). Until the chunk mesher has a translucent
    /// solid, it is meshed and drawn as `cutout` (its texture's alpha cuts it out).
    Translucent,
}

impl Render {
    /// Whether the block is meshed as foliage (see-through, hides no face).
    pub fn see_through(self) -> bool {
        self != Render::Opaque
    }
}

/// Tint of a declared block's textures.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tint {
    /// The texture as is.
    #[default]
    None,
    /// The grass tint of the climate (grey texture made to be tinted).
    Climate,
    /// A fixed sRGB colour (grey texture made to be tinted).
    Fixed([u8; 3]),
}

/// A block declared by the workshop (`[[block]]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraBlock {
    pub name: String,
    /// sRGB colour without texture.
    pub color: [u8; 3],
    #[serde(default)]
    pub render: Render,
    #[serde(default)]
    pub tint: Tint,
    /// kg/m³.
    #[serde(default = "default_density")]
    pub density: f32,
    /// Texture file stems per face; unset faces follow the game's naming rule
    /// (`<name>_top`, `_bottom`, `_end`, `_side`, `<name>`).
    #[serde(default)]
    pub top: Option<String>,
    #[serde(default)]
    pub side: Option<String>,
    #[serde(default)]
    pub bottom: Option<String>,
}

fn default_density() -> f32 {
    600.0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraBlocks {
    #[serde(rename = "block", default)]
    pub blocks: Vec<ExtraBlock>,
}

impl ExtraBlocks {
    pub fn from_toml(s: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(s)?)
    }

    pub fn find(&self, name: &str) -> Option<&ExtraBlock> {
        self.blocks.iter().find(|b| b.name == name)
    }
}

/// The game's registry of a new world, then the declared blocks (a name already in the game's
/// registry is refused).
pub fn registry(extra: &ExtraBlocks) -> anyhow::Result<BlockRegistry> {
    let catalog = nascio_world::deposits::Catalog::default_catalog();
    let mut r = nascio_world::blocks::registry_with_catalog(&catalog)?;
    for b in &extra.blocks {
        anyhow::ensure!(!b.name.trim().is_empty(), "blocks.toml: empty block name");
        anyhow::ensure!(
            r.id(&b.name).is_none(),
            "blocks.toml: {} is already a block",
            b.name
        );
        let id = u16::try_from(r.blocks.len())?;
        r.blocks.push(BlockDef {
            id,
            name: b.name.clone(),
            color: b.color,
            matter: Matter::Solid,
            density: b.density,
        });
    }
    r.validate()?;
    Ok(r)
}

/// The block table for meshing: the registry, the declared see-through blocks marked as foliage.
pub fn table(
    registry: &BlockRegistry,
    extra: &ExtraBlocks,
) -> anyhow::Result<nascio_chunk::Blocks> {
    let mut t = nascio_chunk::Blocks::new(registry.clone())?;
    for b in &extra.blocks {
        if let Some(id) = t.id(&b.name) {
            t.set_foliage(id, b.render.see_through());
        }
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_blocks_follow_the_game_registry() {
        let extra = ExtraBlocks::from_toml(
            "[[block]]\nname = \"test_leaves\"\ncolor = [10, 120, 30]\nrender = \"cutout\"\n\
             tint = { fixed = [40, 70, 42] }\n\n[[block]]\nname = \"test_glass\"\n\
             color = [200, 220, 230]\nrender = \"translucent\"\n",
        )
        .unwrap();
        let game = nascio_world::blocks::registry_with_catalog(
            &nascio_world::deposits::Catalog::default_catalog(),
        )
        .unwrap();
        let r = registry(&extra).unwrap();
        assert_eq!(r.blocks[..game.blocks.len()], game.blocks[..]);
        let t = table(&r, &extra).unwrap();
        assert!(t.is_foliage(t.id("test_leaves").unwrap()));
        assert!(t.is_foliage(t.id("test_glass").unwrap()));
        assert!(t.is_foliage(t.id("spruce_leaves").unwrap()));
        assert!(!t.is_foliage(t.id("granite").unwrap()));
        let dup =
            ExtraBlocks::from_toml("[[block]]\nname = \"granite\"\ncolor = [0, 0, 0]\n").unwrap();
        assert!(registry(&dup).is_err());
    }
}
