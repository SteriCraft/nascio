//! Settings of the workshop (`config/atelier/atelier.toml`): the plot and the typical climate
//! of each biome (the plot has no world, hence no climate: its grass takes the tint of the
//! chosen biome's typical climate, through the game's formula `VoxelConfig::grass_tint`).

use serde::{Deserialize, Serialize};

/// Typical surface climate of a biome, for the grass tint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BiomeClimate {
    /// Biome name, as in `nascio_world::biomes::NAMES`.
    pub biome: String,
    /// Annual precipitation, mm.
    pub precip_mm: f64,
    /// Annual mean temperature at the surface, °C.
    pub temp_c: f64,
}

/// The plot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlotConfig {
    /// Size in chunks of 32, `[x, y, z]`.
    pub size_chunks: [i32; 3],
    /// First air block above the ground (the grass is one below), blocks.
    pub ground_y: i32,
    /// Free space around the rows of trees, blocks.
    pub margin: i32,
    /// Rectangle left empty for building by hand, `[x0, z0, x1, z1]` blocks
    /// (`x0 <= x < x1`, `z0 <= z < z1`, every height): never planted, kept as it is when the
    /// plot is replanted.
    pub free_zone: [i32; 4],
}

impl Default for PlotConfig {
    fn default() -> Self {
        Self {
            size_chunks: [4, 4, 4],
            ground_y: 20,
            margin: 4,
            free_zone: [64, 0, 128, 48],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AtelierConfig {
    pub plot: PlotConfig,
    #[serde(rename = "climate")]
    pub climates: Vec<BiomeClimate>,
}

impl Default for AtelierConfig {
    fn default() -> Self {
        let climates = [
            ("lake", 800.0, 8.0),
            ("tundra", 300.0, -8.0),
            ("boreal forest", 550.0, -1.0),
            ("temperate forest", 900.0, 10.0),
            ("mediterranean", 550.0, 16.0),
            ("steppe", 350.0, 8.0),
            ("hot desert", 80.0, 26.0),
            ("cold desert", 150.0, 2.0),
            ("savanna", 900.0, 25.0),
            ("tropical rainforest", 2500.0, 26.0),
            ("mangrove", 2000.0, 27.0),
            ("marsh", 1000.0, 12.0),
        ]
        .into_iter()
        .map(|(b, p, t)| BiomeClimate {
            biome: b.into(),
            precip_mm: p,
            temp_c: t,
        })
        .collect();
        Self {
            plot: PlotConfig::default(),
            climates,
        }
    }
}

impl AtelierConfig {
    pub fn from_toml(s: &str) -> anyhow::Result<Self> {
        let c: Self = toml::from_str(s)?;
        for k in 0..3 {
            anyhow::ensure!(
                (1..=16).contains(&c.plot.size_chunks[k]),
                "plot.size_chunks: 1 to 16 chunks per axis"
            );
        }
        anyhow::ensure!(
            (1..c.plot.size_chunks[1] * 32).contains(&c.plot.ground_y),
            "plot.ground_y outside the plot"
        );
        let [x0, z0, x1, z1] = c.plot.free_zone;
        anyhow::ensure!(
            0 <= x0 && x0 <= x1 && x1 <= c.plot.size_chunks[0] * 32,
            "plot.free_zone: 0 <= x0 <= x1 <= plot size"
        );
        anyhow::ensure!(
            0 <= z0 && z0 <= z1 && z1 <= c.plot.size_chunks[2] * 32,
            "plot.free_zone: 0 <= z0 <= z1 <= plot size"
        );
        Ok(c)
    }

    /// Typical climate of a biome (`None`: not listed).
    pub fn climate(&self, biome: &str) -> Option<&BiomeClimate> {
        self.climates.iter().find(|c| c.biome == biome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_files_hold_the_defaults() {
        let c =
            AtelierConfig::from_toml(include_str!("../../../config/atelier/atelier.toml")).unwrap();
        assert_eq!(c, AtelierConfig::default());
        let b = crate::blocks_file::ExtraBlocks::from_toml(include_str!(
            "../../../config/atelier/blocks.toml"
        ))
        .unwrap();
        crate::blocks_file::registry(&b).unwrap();
        // The species file changes with the essences (step 5): it only has to stay readable,
        // by the workshop and by the game.
        let text = include_str!("../../../config/species.toml");
        let s = crate::species_file::SpeciesFile::from_toml(text).unwrap();
        assert!(!s.species.is_empty());
        assert_eq!(
            nascio_voxel::VoxelConfig::from_toml(text).unwrap().species,
            s.species
        );
    }

    #[test]
    fn default_round_trips_and_names_real_biomes() {
        let c = AtelierConfig::default();
        let back = AtelierConfig::from_toml(&toml::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        for k in &c.climates {
            assert!(
                nascio_world::biomes::NAMES.contains(&k.biome.as_str()),
                "{}",
                k.biome
            );
        }
    }
}
