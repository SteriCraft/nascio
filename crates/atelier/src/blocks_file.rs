//! Blocks of the workshop: the game's registry (its blocks and the ores of the deposit
//! catalogue, as a new world gets them) plus the blocks that the workshop's own `blocks.toml`
//! declares (`config/atelier/blocks.toml`), appended after them, in the game's format
//! ([`BlockSpec`], that of `config/blocks.toml`). They live in the workshop only until the game
//! takes them in.

use nascio_chunk::block::BlockRegistry;
pub use nascio_chunk::block::{
    BlockSpec as ExtraBlock, BlockSpecs as ExtraBlocks, Render, Tint, builtin_specs,
};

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
        r.blocks.push(b.def(id));
    }
    r.validate()?;
    Ok(r)
}

/// How a block's textures are picked and tinted: the workshop's declaration, else the game's.
pub fn spec<'a>(extra: &'a ExtraBlocks, name: &str) -> Option<&'a ExtraBlock> {
    extra.find(name).or_else(|| builtin_specs().find(name))
}

/// The block table for meshing (foliage comes with each block's `render`).
pub fn table(registry: &BlockRegistry) -> anyhow::Result<nascio_chunk::Blocks> {
    nascio_chunk::Blocks::new(registry.clone())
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
        let t = table(&r).unwrap();
        assert!(t.is_foliage(t.id("test_leaves").unwrap()));
        assert!(t.is_foliage(t.id("test_glass").unwrap()));
        assert!(t.is_foliage(t.id("spruce_leaves").unwrap()));
        assert!(!t.is_foliage(t.id("granite").unwrap()));
        assert_eq!(
            spec(&extra, "test_leaves").unwrap().tint,
            Tint::Fixed([40, 70, 42])
        );
        assert_eq!(spec(&extra, "grass").unwrap().top_tint, Some(Tint::Climate));
        let dup =
            ExtraBlocks::from_toml("[[block]]\nname = \"granite\"\ncolor = [0, 0, 0]\n").unwrap();
        assert!(registry(&dup).is_err());
    }
}
