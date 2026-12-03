//! The client's settings, kept in `client-settings.toml` next to the executable: the account
//! (name and secret, saved after a successful connection), the last server address, and the
//! display settings of the "Paramètres" window (view distance, horizon and its quality, transparency and its
//! distance, shadows, their distance and alpha shadows, ambient light, vsync, fullscreen (also
//! F11),
//! anti-aliasing, faintest star,
//! field of view) and of the game (automatic jump). The display curvature is fixed (`curvature::DEFAULT_RADIUS_M`;
//! `--curvature-radius` or `--render-config` for development).
//!
//! The command line overrides them for the session without saving. Benchmarks and captures
//! ignore the file (reproducible runs).

use std::path::PathBuf;

use bevy::prelude::{Resource, warn};
use bevy_egui::egui;
use serde::{Deserialize, Serialize};

use nascio_core::consts::CHUNK_SIZE;

use crate::fly::{FlySettings, VIEW_MAX, VIEW_MIN};

/// File name, next to the executable.
const FILE: &str = "client-settings.toml";

/// Anti-aliasing of the 3D view ("Anticrénelage"), in the order of the list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AntiAliasing {
    Off,
    /// Post-process on the final image: cheapest, a little blur.
    Fxaa,
    /// Post-process detecting edges: sharper than FXAA, a little dearer.
    Smaa,
    Msaa2,
    /// Bevy's default, the one of the viewer until 2026-12-01.
    #[default]
    Msaa4,
    Msaa8,
}

impl AntiAliasing {
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::Fxaa,
        Self::Smaa,
        Self::Msaa2,
        Self::Msaa4,
        Self::Msaa8,
    ];

    /// Name in the settings.
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Désactivé",
            Self::Fxaa => "FXAA",
            Self::Smaa => "SMAA",
            Self::Msaa2 => "MSAA 2x",
            Self::Msaa4 => "MSAA 4x",
            Self::Msaa8 => "MSAA 8x",
        }
    }

    /// Multisampling samples (1: none).
    pub fn samples(self) -> u32 {
        match self {
            Self::Msaa2 => 2,
            Self::Msaa4 => 4,
            Self::Msaa8 => 8,
            _ => 1,
        }
    }
}

impl std::str::FromStr for AntiAliasing {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Self::Off),
            "fxaa" => Ok(Self::Fxaa),
            "smaa" => Ok(Self::Smaa),
            "msaa2" => Ok(Self::Msaa2),
            "msaa4" => Ok(Self::Msaa4),
            "msaa8" => Ok(Self::Msaa8),
            _ => Err(format!(
                "anti-aliasing {s:?}: off, fxaa, smaa, msaa2, msaa4 or msaa8"
            )),
        }
    }
}

#[derive(Resource, Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// Account name.
    pub name: String,
    /// Account secret. Kept in clear in the file, like a saved password of a local game.
    pub secret: String,
    /// Last server address typed.
    pub address: String,
    pub view_distance_m: f32,
    pub horizon: bool,
    /// Resolution of the horizon ("Qualité de l'horizon").
    pub horizon_quality: crate::horizon::HorizonQuality,
    /// "Qualité des nuages".
    pub cloud_quality: crate::volumetric::CloudQuality,
    /// See-through foliage near the camera ("Transparence"), within this distance, m.
    pub transparency: bool,
    pub transparency_distance_m: f32,
    pub shadows: bool,
    /// Distance of the shadows from the camera ("Distance des ombres"), m.
    pub shadow_distance_m: f32,
    /// Shadows of see-through foliage cut out too ("Ombres alpha"); off, they are solid.
    pub alpha_shadows: bool,
    /// A floor of light that keeps the relief readable at night ("Lumière ambiante").
    pub ambient_light: bool,
    /// Rain and snow drawn around the camera ("Précipitations").
    pub precipitation: bool,
    pub vsync: bool,
    pub fullscreen: bool,
    /// "Anticrénelage".
    pub anti_aliasing: AntiAliasing,
    pub star_mag_limit: f64,
    /// Vertical field of view, degrees (1.3 times wider running or flying).
    pub fov_deg: f32,
    /// Jump by itself in front of a one-block step (off by default: author's decision).
    pub auto_jump: bool,
    /// A predicted edit the server has not answered after this long is undone, ms.
    pub edit_timeout_ms: u32,
    /// Disk cache of the columns received (`client-cache/`), MB at most (author's decision,
    /// 2026-11-29: about a hundred places seen at 4 096 m). 0: no column cache.
    pub column_cache_mb: u32,
}

impl Default for Saved {
    fn default() -> Self {
        let fly = FlySettings::default();
        Self {
            name: String::new(),
            secret: String::new(),
            address: "127.0.0.1".into(),
            // 512 m at the first launch (author's decision); up to VIEW_MAX in the settings.
            view_distance_m: 512.0,
            horizon: fly.horizon,
            horizon_quality: fly.horizon_quality,
            cloud_quality: fly.cloud_quality,
            transparency: fly.foliage_cutout_chunks >= 0,
            transparency_distance_m: (fly.foliage_cutout_chunks.max(1) * CHUNK_SIZE) as f32,
            shadows: fly.shadows,
            shadow_distance_m: fly.shadow_distance_m,
            alpha_shadows: fly.alpha_shadows,
            ambient_light: fly.night_floor,
            precipitation: fly.precipitation,
            vsync: fly.vsync,
            fullscreen: false,
            anti_aliasing: fly.anti_aliasing,
            star_mag_limit: fly.star_mag_limit,
            fov_deg: crate::player::FOV_DEFAULT_DEG,
            auto_jump: false,
            edit_timeout_ms: 1000,
            column_cache_mb: 2048,
        }
    }
}

impl Saved {
    /// `client-settings.toml` next to the executable (the working directory if unknown).
    pub fn path() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_default()
            .join(FILE)
    }

    /// The saved settings, or the defaults if the file is missing or unreadable.
    pub fn load() -> Self {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
                warn!("{}: {e}; default settings", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        let written = toml::to_string(self)
            .map_err(anyhow::Error::from)
            .and_then(|s| std::fs::write(&path, s).map_err(anyhow::Error::from));
        if let Err(e) = written {
            warn!("cannot save {}: {e:#}", path.display());
        }
    }

    /// Copies the display settings into the 3D view's.
    pub fn apply(&self, s: &mut FlySettings) {
        s.view_distance_m = self.view_distance_m.clamp(VIEW_MIN, VIEW_MAX);
        s.horizon = self.horizon;
        s.horizon_quality = self.horizon_quality;
        s.cloud_quality = self.cloud_quality;
        s.foliage_cutout_chunks = if self.transparency {
            cutout_chunks(self.transparency_distance_m)
        } else {
            -1
        };
        s.shadows = self.shadows;
        s.shadow_distance_m = self
            .shadow_distance_m
            .clamp(crate::fly::SHADOW_MIN, crate::fly::SHADOW_MAX);
        s.alpha_shadows = self.alpha_shadows;
        s.night_floor = self.ambient_light;
        s.precipitation = self.precipitation;
        s.vsync = self.vsync;
        s.fullscreen = self.fullscreen;
        s.anti_aliasing = self.anti_aliasing;
        s.star_mag_limit = self.star_mag_limit;
    }
}

/// F11, anywhere (menu or game): fullscreen on or off, saved as the "Plein écran" box is
/// (not in benchmarks and captures, which ignore the file).
pub fn toggle_fullscreen(
    keys: bevy::prelude::Res<bevy::prelude::ButtonInput<bevy::prelude::KeyCode>>,
    mut saved: bevy::prelude::ResMut<Saved>,
    mut fly: bevy::prelude::ResMut<FlySettings>,
    cam: bevy::prelude::Res<crate::fly::FlyCam>,
    bench: Option<bevy::prelude::Res<crate::bench::Bench>>,
) {
    if !keys.just_pressed(bevy::prelude::KeyCode::F11) {
        return;
    }
    fly.fullscreen = !fly.fullscreen;
    saved.fullscreen = fly.fullscreen;
    if bench.is_none() && !cam.scripted {
        saved.save();
    }
}

/// Range of the "Distance de transparence" slider, m: one chunk to the end of the full
/// resolution (512 m, `curvature::FULL_DETAIL_MAX_M`), beyond which foliage is drawn in
/// cells and opaque anyway (author's decision, 2026-11-30: 1 024 m or 512 m, whichever is
/// cheaper; they cost the same, since the cut-out ends with the full resolution).
const TRANSPARENCY_MIN: f32 = CHUNK_SIZE as f32;
pub const TRANSPARENCY_MAX: f32 = crate::curvature::FULL_DETAIL_MAX_M;

/// Cut-out radius, chunk columns, of a transparency distance in m.
fn cutout_chunks(distance_m: f32) -> i32 {
    (distance_m.clamp(TRANSPARENCY_MIN, TRANSPARENCY_MAX) / CHUNK_SIZE as f32).round() as i32
}

/// The "Paramètres" window, shown while `open`: a change applies at once, closing it (cross
/// or "Fermer") saves the file.
pub fn settings_window(
    ctx: &egui::Context,
    open: &mut bool,
    saved: &mut Saved,
    fly: &mut FlySettings,
) {
    if !*open {
        return;
    }
    let mut close = false;
    crate::theme::dialog(
        ctx,
        "settings",
        Some("Paramètres"),
        [0.0, 0.0],
        Some(&mut *open),
        |ui| {
            if settings_ui(ui, saved) {
                saved.apply(fly);
            }
            ui.add_space(8.0);
            close = ui.button("Fermer").clicked();
        },
    );
    if close {
        *open = false;
    }
    if !*open {
        saved.save();
    }
}

/// Width of the cell of a slider and its value, px: fixed, so that the window does not
/// change width as the value's text does.
const SLIDER_CELL: f32 = 200.0;

/// A cell of [`SLIDER_CELL`] px for one widget, left aligned.
fn fixed(ui: &mut egui::Ui) -> egui::Ui {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(SLIDER_CELL, ui.spacing().interact_size.y),
        egui::Sense::hover(),
    );
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    )
}

/// The widgets of the "Paramètres" window, in two columns. True if something changed.
///
/// A value typed in a slider's box applies once entered (`update_while_editing(false)`): applied
/// at each key, it was snapped to the step at once ("204" became 192, then "2048" 1 920).
pub fn settings_ui(ui: &mut egui::Ui, saved: &mut Saved) -> bool {
    let mut changed = false;
    ui.spacing_mut().slider_width = 110.0;
    ui.horizontal_top(|ui| {
        // Left: view and window, game.
        egui::Grid::new("settings_left")
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label("Distance de vue");
                changed |= fixed(ui)
                    .add(
                        egui::Slider::new(&mut saved.view_distance_m, VIEW_MIN..=VIEW_MAX)
                            .suffix(" m")
                            .step_by(32.0)
                        .update_while_editing(false),
                    )
                    .changed();
                ui.end_row();

                ui.label("Horizon lointain");
                changed |= ui.checkbox(&mut saved.horizon, "").changed();
                ui.end_row();

                ui.label("Qualité de l'horizon");
                ui.add_enabled_ui(saved.horizon, |ui| {
                    egui::ComboBox::from_id_salt("horizon_quality")
                        .selected_text(saved.horizon_quality.label())
                        .show_ui(ui, |ui| {
                            for q in crate::horizon::HorizonQuality::ALL {
                                changed |= ui
                                    .selectable_value(&mut saved.horizon_quality, q, q.label())
                                    .changed();
                            }
                        })
                        .response
                        .on_hover_text(
                            "Finesse du relief au-delà de la distance de vue ; Haute et Élevée \
                             demandent 4 et 16 fois plus de tuiles, de mémoire et de triangles",
                        );
                });
                ui.end_row();

                ui.label("Qualité des nuages");
                egui::ComboBox::from_id_salt("cloud_quality")
                    .selected_text(saved.cloud_quality.label())
                    .show_ui(ui, |ui| {
                        for q in crate::volumetric::CloudQuality::ALL {
                            changed |= ui
                                .selectable_value(&mut saved.cloud_quality, q, q.label())
                                .changed();
                        }
                    })
                    .response
                    .on_hover_text(
                        "Basse : couches plates, légères ; Moyenne et Haute : nuages en volume \
                         et leurs ombres, la Haute plus fine",
                    );
                ui.end_row();

                ui.label("Plein écran");
                changed |= ui.checkbox(&mut saved.fullscreen, "").changed();
                ui.end_row();

                ui.label("Synchronisation verticale");
                changed |= ui.checkbox(&mut saved.vsync, "").changed();
                ui.end_row();

                ui.label("Anticrénelage");
                egui::ComboBox::from_id_salt("anti_aliasing")
                    .selected_text(saved.anti_aliasing.label())
                    .show_ui(ui, |ui| {
                        for a in AntiAliasing::ALL {
                            changed |= ui
                                .selectable_value(&mut saved.anti_aliasing, a, a.label())
                                .changed();
                        }
                    })
                    .response
                    .on_hover_text(
                        "FXAA et SMAA lissent l'image finie (peu coûteux, un peu de flou) ; \
                         le MSAA lisse les bords des faces, d'autant plus cher qu'il a \
                         d'échantillons (8x ramené à 4x si la carte ne le permet pas)",
                    );
                ui.end_row();

                ui.label("Champ de vision");
                changed |= fixed(ui)
                    .add(
                        egui::Slider::new(
                            &mut saved.fov_deg,
                            crate::player::FOV_MIN_DEG..=crate::player::FOV_MAX_DEG,
                        )
                        .suffix("°")
                        .step_by(1.0)
                        .update_while_editing(false),
                    )
                    .on_hover_text("Vertical ; 1,3 fois plus large en course et en vol")
                    .changed();
                ui.end_row();

                ui.label("Saut automatique");
                changed |= ui
                    .checkbox(&mut saved.auto_jump, "")
                    .on_hover_text("Saute seul devant une marche d'un bloc")
                    .changed();
                ui.end_row();
            });
        ui.add_space(32.0);
        // Right: shadows, transparency, sky.
        egui::Grid::new("settings_right")
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label("Ombres");
                changed |= ui.checkbox(&mut saved.shadows, "").changed();
                ui.end_row();

                ui.label("Distance des ombres");
                changed |= fixed(ui)
                    .add_enabled(
                        saved.shadows,
                        egui::Slider::new(
                            &mut saved.shadow_distance_m,
                            crate::fly::SHADOW_MIN..=crate::fly::SHADOW_MAX,
                        )
                        .suffix(" m")
                        .step_by(CHUNK_SIZE as f64)
                        .update_while_editing(false),
                    )
                    .on_hover_text("Au-delà, rien ne projette ni ne reçoit d'ombre (plus rapide)")
                    .changed();
                ui.end_row();

                ui.label("Ombres alpha");
                changed |= ui
                    .add_enabled(
                        saved.shadows && saved.transparency,
                        egui::Checkbox::new(&mut saved.alpha_shadows, ""),
                    )
                    .on_hover_text(
                        "Désactivées, le feuillage ajouré projette des ombres pleines (plus rapide)",
                    )
                    .changed();
                ui.end_row();

                ui.label("Précipitations");
                changed |= ui
                    .checkbox(&mut saved.precipitation, "")
                    .on_hover_text(
                        "Pluie et neige autour de la caméra ; le ciel sombre et le sol mouillé restent",
                    )
                    .changed();
                ui.end_row();

                ui.label("Transparence");
                changed |= ui
                    .checkbox(&mut saved.transparency, "")
                    .on_hover_text("Feuillage ajouré près de la caméra ; opaque au-delà")
                    .changed();
                ui.end_row();

                ui.label("Distance de transparence");
                changed |= fixed(ui)
                    .add_enabled(
                        saved.transparency,
                        egui::Slider::new(
                            &mut saved.transparency_distance_m,
                            TRANSPARENCY_MIN..=TRANSPARENCY_MAX,
                        )
                        .suffix(" m")
                        .step_by(CHUNK_SIZE as f64)
                        .update_while_editing(false),
                    )
                    .changed();
                ui.end_row();

                ui.label("Lumière ambiante");
                changed |= ui
                    .checkbox(&mut saved.ambient_light, "")
                    .on_hover_text("Un minimum de lumière garde le relief lisible la nuit")
                    .changed();
                ui.end_row();

                ui.label("Étoiles (magnitude limite)");
                changed |= fixed(ui)
                    .add(
                        egui::Slider::new(
                            &mut saved.star_mag_limit,
                            crate::stars::SLIDER_BRIGHTEST..=crate::stars::FAINTEST,
                        )
                        .step_by(0.1)
                        .update_while_editing(false),
                    )
                    .changed();
                ui.end_row();
            });
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F11 turns fullscreen on, then off, in the view and the saved settings.
    #[test]
    fn f11_toggles_fullscreen() {
        use bevy::prelude::*;
        let mut app = App::new();
        app.insert_resource(ButtonInput::<KeyCode>::default())
            .insert_resource(Saved::default())
            .insert_resource(FlySettings::default())
            // Scripted: the file next to the test is not written.
            .insert_resource(crate::fly::FlyCam {
                pos: nascio_core::coords::WorldPos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                yaw: 0.0,
                pitch: 0.0,
                speed: 1.0,
                scripted: true,
            })
            .add_systems(Update, toggle_fullscreen);
        for want in [true, false] {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release(KeyCode::F11);
            keys.clear();
            keys.press(KeyCode::F11);
            app.update();
            assert_eq!(app.world().resource::<FlySettings>().fullscreen, want);
            assert_eq!(app.world().resource::<Saved>().fullscreen, want);
        }
        // Held into the next frame (the input plugin clears `just_pressed`): no repeat.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();
        app.update();
        assert!(!app.world().resource::<FlySettings>().fullscreen);
    }

    #[test]
    fn transparency_settings_reach_the_view() {
        let mut fly = FlySettings::default();
        let mut saved = Saved::default();
        // The defaults round-trip: 4 chunks, alpha shadows on.
        saved.apply(&mut fly);
        assert_eq!(
            fly.foliage_cutout_chunks,
            crate::curvature::DEFAULT_FOLIAGE_CUTOUT_CHUNKS
        );
        assert!(fly.alpha_shadows);
        saved.transparency_distance_m = 200.0;
        saved.alpha_shadows = false;
        saved.apply(&mut fly);
        assert_eq!(fly.foliage_cutout_chunks, 6);
        assert!(!fly.alpha_shadows);
        // Off: no cut-out foliage at all.
        saved.transparency = false;
        saved.apply(&mut fly);
        assert!(fly.foliage_cutout_chunks < 0);
        // Out of range distances are clamped.
        assert_eq!(cutout_chunks(0.0), 1);
        assert_eq!(
            cutout_chunks(1e6),
            (TRANSPARENCY_MAX / CHUNK_SIZE as f32) as i32
        );
    }
}
