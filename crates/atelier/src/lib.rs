//! Structure workshop (`nascio-atelier`): a development tool, the visual editor of the files
//! that define the world's species (`[[voxel.species]]`, `[[voxel.vegetation]]`) and its
//! hand-made structures (`structures/*.toml`, spec §5.1).
//!
//! The scene is a flat plot **outside the world**: its edges are closed and nothing wraps (no
//! torus, invariant 1 does not apply). Its trees are the game's own models (`SpeciesModels`
//! and `rotate` of `nascio-voxel`), stamped by the same rule as the chunk generator.
//!
//! This library holds everything that needs no engine (and is tested); `main.rs` and its
//! modules draw and edit it with Bevy.

pub mod blocks_file;
pub mod config;
pub mod fields;
pub mod history;
pub mod planting;
pub mod plot;
pub mod raycast;
pub mod session;
pub mod species_file;
