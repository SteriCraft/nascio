//! The species file (`config/species.toml`): `[[voxel.species]]` and `[[voxel.vegetation]]`, in
//! the game's format (`nascio_voxel::VoxelConfig::from_toml` reads it, every other voxel setting
//! taking its default). Rewriting it drops its comments (the `toml` crate keeps none).

use nascio_voxel::vegetation::{BiomePlants, Species, default_species, default_vegetation};
use serde::{Deserialize, Serialize};

/// Density given to a biome that receives its first species in the workshop.
pub const NEW_BIOME_DENSITY: f64 = 0.1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeciesFile {
    #[serde(default)]
    pub species: Vec<Species>,
    #[serde(default)]
    pub vegetation: Vec<BiomePlants>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    voxel: SpeciesFile,
}

impl Default for SpeciesFile {
    /// The game's defaults.
    fn default() -> Self {
        Self {
            species: default_species(),
            vegetation: default_vegetation(),
        }
    }
}

impl SpeciesFile {
    pub fn from_toml(s: &str) -> anyhow::Result<Self> {
        let f: File = toml::from_str(s)?;
        Ok(f.voxel)
    }

    pub fn to_toml(&self) -> anyhow::Result<String> {
        let body = toml::to_string(&File {
            voxel: self.clone(),
        })?;
        Ok(format!(
            "# Plant species and vegetation by biome, in the game's format ([voxel] of a world's\n\
             # settings). Written by the structure workshop (nascio-atelier): comments are not kept.\n\n{body}"
        ))
    }

    pub fn species(&self, name: &str) -> Option<&Species> {
        self.species.iter().find(|s| s.name == name)
    }

    /// Biomes that receive a species.
    pub fn biomes_of(&self, name: &str) -> Vec<&str> {
        self.vegetation
            .iter()
            .filter(|v| v.plants.iter().any(|p| p == name))
            .map(|v| v.biome.as_str())
            .collect()
    }

    /// Gives or takes a species to or from a biome (a new biome gets [`NEW_BIOME_DENSITY`]).
    pub fn set_biome(&mut self, species: &str, biome: &str, on: bool) {
        let entry = match self.vegetation.iter().position(|v| v.biome == biome) {
            Some(i) => i,
            None if on => {
                self.vegetation.push(BiomePlants {
                    biome: biome.into(),
                    density: NEW_BIOME_DENSITY,
                    plants: Vec::new(),
                });
                self.vegetation.len() - 1
            }
            None => return,
        };
        let plants = &mut self.vegetation[entry].plants;
        let has = plants.iter().any(|p| p == species);
        if on && !has {
            plants.push(species.into());
        } else if !on {
            plants.retain(|p| p != species);
        }
    }

    /// Density of a biome (0 if not listed).
    pub fn density(&self, biome: &str) -> f64 {
        self.vegetation
            .iter()
            .find(|v| v.biome == biome)
            .map_or(0.0, |v| v.density)
    }

    pub fn set_density(&mut self, biome: &str, density: f64) {
        if let Some(v) = self.vegetation.iter_mut().find(|v| v.biome == biome) {
            v.density = density.clamp(0.0, 1.0);
        }
    }

    /// Renames a species and its mentions in the vegetation table.
    pub fn rename(&mut self, from: &str, to: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!to.trim().is_empty(), "empty name");
        anyhow::ensure!(self.species(to).is_none(), "{to} already exists");
        let s = self
            .species
            .iter_mut()
            .find(|s| s.name == from)
            .ok_or_else(|| anyhow::anyhow!("no species {from}"))?;
        s.name = to.into();
        for v in &mut self.vegetation {
            for p in &mut v.plants {
                if p == from {
                    *p = to.into();
                }
            }
        }
        Ok(())
    }

    /// Removes a species and its mentions.
    pub fn remove(&mut self, name: &str) {
        self.species.retain(|s| s.name != name);
        for v in &mut self.vegetation {
            v.plants.retain(|p| p != name);
        }
    }

    /// A name not yet taken, from `base`.
    pub fn free_name(&self, base: &str) -> String {
        if self.species(base).is_none() {
            return base.into();
        }
        (2..)
            .map(|k| format!("{base}_{k}"))
            .find(|n| self.species(n).is_none())
            .expect("a free name")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_reads_back_and_the_game_reads_it() {
        let mut f = SpeciesFile::default();
        f.species[0].height_m = 21.0;
        f.set_biome("cactus", "steppe", true);
        let text = f.to_toml().unwrap();
        assert!(text.contains("[[voxel.species]]"), "{text}");
        assert!(text.contains("[[voxel.vegetation]]"), "{text}");
        let back = SpeciesFile::from_toml(&text).unwrap();
        assert_eq!(back, f);
        assert_eq!(back.to_toml().unwrap(), text);
        let game = nascio_voxel::VoxelConfig::from_toml(&text).unwrap();
        assert_eq!(game.species, f.species);
        assert_eq!(game.vegetation, f.vegetation);
    }

    #[test]
    fn biomes_rename_and_remove() {
        let mut f = SpeciesFile::default();
        assert!(f.biomes_of("spruce").contains(&"boreal forest"));
        f.set_biome("spruce", "boreal forest", false);
        assert!(!f.biomes_of("spruce").contains(&"boreal forest"));
        f.set_biome("spruce", "cold desert", true);
        assert_eq!(f.density("cold desert"), NEW_BIOME_DENSITY);
        f.rename("spruce", "fir").unwrap();
        assert!(f.biomes_of("fir").contains(&"cold desert"));
        assert!(f.rename("fir", "cactus").is_err());
        assert_eq!(f.free_name("cactus"), "cactus_2");
        f.remove("fir");
        assert!(f.biomes_of("fir").is_empty() && f.species("fir").is_none());
    }
}
