//! `nascio-atelier`: the structure workshop, a development tool (see the library's docs).
//!
//! ```powershell
//! cargo run -p nascio-atelier --release
//! cargo run -p nascio-atelier --release -- --screenshot out/atelier/vue.png
//! ```

mod app;
mod render;
mod textures;
mod ui;

use std::path::PathBuf;

use bevy::prelude::*;
use bevy_egui::{EguiPlugin, EguiPrimaryContextPass};
use clap::Parser;

#[derive(Parser, Debug)]
#[command(
    name = "nascio-atelier",
    about = "Structure workshop: species and structure editor"
)]
struct Args {
    /// Species file (`[[voxel.species]]`, `[[voxel.vegetation]]`); created from the game's
    /// defaults when missing.
    #[arg(long, default_value = "config/species.toml")]
    species: PathBuf,
    /// Blocks of the workshop, absent from the game's registry.
    #[arg(long, default_value = "config/atelier/blocks.toml")]
    blocks: PathBuf,
    /// Settings of the workshop (plot, typical climate of each biome).
    #[arg(long, default_value = "config/atelier/atelier.toml")]
    config: PathBuf,
    /// Folder of the structures.
    #[arg(long, default_value = "structures")]
    structures: PathBuf,
    /// Folder of the sessions.
    #[arg(long, default_value = "out/atelier")]
    sessions: PathBuf,
    /// Folder of the block textures (default: `textures/` next to the executable).
    #[arg(long)]
    textures: Option<PathBuf>,
    /// Commands run at start, one per frame, separated by `;` (see `ui::run_command`).
    #[arg(long)]
    run: Option<String>,
    /// Captures the window into this PNG once the commands are run, then quits.
    #[arg(long)]
    screenshot: Option<PathBuf>,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let paths = app::Paths {
        species: args.species,
        blocks: args.blocks,
        config: args.config,
        structures: args.structures,
        sessions: args.sessions,
        textures: args.textures.unwrap_or_else(textures::default_dir),
    };
    if let Some(dir) = args.screenshot.as_ref().and_then(|p| p.parent()) {
        std::fs::create_dir_all(dir)?;
    }
    let atelier = app::Atelier::new(paths)?;
    let ground = atelier.cfg.plot.ground_y as f32;
    let cam = render::FlyCam {
        // South-west of the plot, looking at the rows.
        pos: Vec3::new(-14.0, ground + 22.0, -14.0),
        yaw: 135f32.to_radians(),
        pitch: -20f32.to_radians(),
        speed: 12.0,
        captured: false,
    };
    let commands = args
        .run
        .map(|r| r.split(';').map(|c| c.trim().to_string()).collect())
        .unwrap_or_default();
    let window = Window {
        title: "Nascio — atelier".into(),
        resolution: (1600, 900).into(),
        ..default()
    };
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(window),
            ..default()
        }))
        .add_plugins(EguiPlugin::default())
        .insert_resource(ClearColor(Color::srgb(0.62, 0.76, 0.92)))
        .insert_resource(atelier)
        .insert_resource(cam)
        .insert_resource(ui::Script {
            commands,
            screenshot: args.screenshot,
            ..default()
        })
        .init_resource::<ui::Typing>()
        .init_resource::<ui::PointerOnUi>()
        .init_resource::<ui::Menu>()
        .init_resource::<ui::Icons>()
        .add_plugins(render::RenderPlugin)
        .add_systems(Update, (ui::script, ui::input).chain())
        .add_systems(EguiPrimaryContextPass, ui::panel)
        .run();
    Ok(())
}
