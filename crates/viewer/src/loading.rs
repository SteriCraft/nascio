//! The first load of a game (connected or local flight): until every column in view is
//! meshed and the horizon is built, a grey veil covers the world, with "Chargement" and a
//! spinner in the middle of the screen. It shows once per entry in the game, not when the
//! player moves on later.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};

use crate::fly::Streamer;
use crate::horizon::HorizonStats;

/// Frames everything must stay loaded before the veil goes (a column count that touches 0
/// for one frame is not the end of the load).
const SETTLE_FRAMES: u32 = 10;

/// The veil goes after this long whatever is missing, s.
const MAX_WAIT_S: f64 = 120.0;

/// State of the first load.
#[derive(Resource, Default)]
pub struct Loading {
    /// Since the game was entered, s.
    waited: f64,
    /// Frames in a row with everything loaded.
    settled: u32,
    pub done: bool,
}

/// A new game: the veil again until it is loaded.
pub fn reset_loading(mut loading: ResMut<Loading>) {
    *loading = Loading::default();
}

/// Follows the load: the columns in view meshed, the horizon built (the bench's test).
pub fn track_loading(
    mut loading: ResMut<Loading>,
    streamer: Res<Streamer>,
    horizon: Res<HorizonStats>,
    time: Res<Time<Real>>,
) {
    let l = &mut *loading;
    if l.done {
        return;
    }
    l.waited += time.delta_secs_f64();
    let loaded = streamer.ready_columns > 0 && streamer.missing == 0 && horizon.pending == 0;
    l.settled = if loaded { l.settled + 1 } else { 0 };
    if l.settled >= SETTLE_FRAMES || l.waited >= MAX_WAIT_S {
        info!("first load done in {:.1} s", l.waited);
        l.done = true;
    }
}

/// The veil, "Chargement" and a spinner, while the first load lasts (the player neither
/// moves nor turns meanwhile: `fly_input`, `player::walk`, `god_input`). The benchmark
/// measures only once it is over. Not under the pause menu or a disconnection, which take
/// the middle of the screen.
pub fn loading_ui(
    mut contexts: EguiContexts,
    loading: Res<Loading>,
    pause: Res<crate::pause::Pause>,
    remote: Option<Res<crate::remote::Remote>>,
) -> Result {
    let closed =
        remote.is_some_and(|r| r.closed.lock().unwrap_or_else(|e| e.into_inner()).is_some());
    if loading.done || pause.open || closed {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?;
    egui::Area::new(egui::Id::new("loading-veil"))
        .order(egui::Order::Background)
        .fixed_pos(egui::Pos2::ZERO)
        .interactable(false)
        .show(ctx, |ui| {
            ui.painter().rect_filled(
                ctx.viewport_rect(),
                0.0,
                egui::Color32::from_rgba_unmultiplied(70, 70, 70, 170),
            );
        });
    egui::Area::new(egui::Id::new("loading-text"))
        .order(egui::Order::Middle)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .interactable(false)
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new("Chargement")
                        .size(30.0)
                        .color(egui::Color32::WHITE),
                );
                ui.add_space(12.0);
                ui.add(egui::Spinner::new().size(28.0).color(egui::Color32::WHITE));
            });
        });
    Ok(())
}
