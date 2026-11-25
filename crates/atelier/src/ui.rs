//! The edit panel (egui), the keys and mouse of the 3D view, and the `--run` commands.

use bevy::input::mouse::{AccumulatedMouseScroll, MouseScrollUnit};
use bevy::prelude::*;
use bevy::render::view::window::screenshot::{Screenshot, save_to_disk};
use bevy_egui::{EguiContexts, egui};
use nascio_atelier::fields::{NUM_FIELDS, ground_label, shape_label, used};
use nascio_atelier::raycast;
use nascio_chunk::block::{AIR, BlockId};
use nascio_voxel::vegetation::{Ground, Shape};

use crate::app::{Atelier, BoxStage, Hit, Pending, Tool};
use crate::render::FlyCam;

/// The panel has the keyboard (a text field is focused).
#[derive(Resource, Default)]
pub struct Typing(pub bool);

/// The pause menu (Escape): resume or quit.
#[derive(Resource, Default)]
pub struct Menu(pub bool);

/// The pointer is over the panel.
#[derive(Resource, Default)]
pub struct PointerOnUi(pub bool);

/// Block icons for the panel, rebuilt with the textures.
#[derive(Resource, Default)]
pub struct Icons {
    textures_gen: u64,
    tex: Vec<Option<egui::TextureHandle>>,
}

/// Commands of `--run`, one per frame, then the screenshot of `--screenshot`.
#[derive(Resource, Default)]
pub struct Script {
    pub commands: Vec<String>,
    pub next: usize,
    pub screenshot: Option<std::path::PathBuf>,
    pub frame: u32,
    pub shot_at: Option<u32>,
}

/// Edit reach from the camera, m.
const REACH_M: f32 = 8.0;
const SPEED_RANGE: std::ops::RangeInclusive<f32> = 1.0..=100.0;

fn icon(
    icons: &mut Icons,
    ctx: &egui::Context,
    a: &Atelier,
    id: BlockId,
) -> Option<egui::TextureId> {
    if icons.textures_gen != a.textures_gen || icons.tex.len() != a.table.len() {
        let px = crate::textures::icons(&a.textures, &a.table, a.grass_tint());
        icons.tex = px
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                let p = p?;
                let s = crate::textures::TEXTURE_SIZE as usize;
                let img = egui::ColorImage::from_rgba_unmultiplied([s, s], &p);
                Some(ctx.load_texture(format!("block-{i}"), img, egui::TextureOptions::NEAREST))
            })
            .collect();
        icons.textures_gen = a.textures_gen;
    }
    icons
        .tex
        .get(usize::from(id))?
        .as_ref()
        .map(egui::TextureHandle::id)
}

fn block_button(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    a: &Atelier,
    id: BlockId,
    selected: bool,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let name = a.name(id).to_string();
    let r = match icon(icons, &ctx, a, id) {
        Some(t) => ui.add(
            egui::Button::image(egui::Image::new((t, egui::vec2(28.0, 28.0)))).selected(selected),
        ),
        None => {
            let c = a.table.def(id).color;
            ui.add(
                egui::Button::new("  ")
                    .fill(egui::Color32::from_rgb(c[0], c[1], c[2]))
                    .min_size(egui::vec2(34.0, 34.0))
                    .selected(selected),
            )
        }
    };
    r.on_hover_text(name)
}

/// The ↺ button of a parameter: back to its last saved value (enabled when it differs).
fn restore(ui: &mut egui::Ui, differs: bool) -> bool {
    ui.add_enabled(differs, egui::Button::new("↺").small())
        .on_hover_text("Restaurer la valeur enregistrée")
        .clicked()
}

/// A block chooser (combo box) over the whole registry.
fn block_combo(ui: &mut egui::Ui, salt: &str, a: &Atelier, value: &mut String) {
    egui::ComboBox::from_id_salt(salt)
        .selected_text(value.as_str())
        .height(400.0)
        .show_ui(ui, |ui| {
            for b in a.registry.blocks.iter().skip(1) {
                ui.selectable_value(value, b.name.clone(), &b.name);
            }
        });
}

#[allow(clippy::too_many_arguments)]
pub fn panel(
    mut contexts: EguiContexts,
    mut a: ResMut<Atelier>,
    mut cam: ResMut<FlyCam>,
    mut icons: ResMut<Icons>,
    mut typing: ResMut<Typing>,
    mut on_ui: ResMut<PointerOnUi>,
    mut menu: ResMut<Menu>,
    mut exit: MessageWriter<AppExit>,
) -> Result {
    let ctx = contexts.ctx_mut()?.clone();
    let a = &mut *a;
    egui::Window::new("Atelier — essences et structures")
        .default_pos([8.0, 8.0])
        .default_width(380.0)
        .default_height(860.0)
        .resizable(true)
        .vscroll(true)
        .show(&ctx, |ui| {
            // File.
            ui.horizontal(|ui| {
                let state = if a.unsaved() { "modifié, non enregistré" } else { "enregistré" };
                ui.label(format!("{} — {state}", a.paths.species.display()));
            });
            ui.horizontal(|ui| {
                if ui.button("Enregistrer").clicked() {
                    a.save_species();
                }
                if ui.button("Recharger").clicked() {
                    a.request(Pending::Reload);
                }
                if ui.button("Replanter").clicked() {
                    a.request(Pending::Replant);
                }
            });
            ui.separator();

            egui::CollapsingHeader::new("Essences").default_open(true).show(ui, |ui| {
                let names: Vec<String> = a.file.species.iter().map(|s| s.name.clone()).collect();
                ui.horizontal_wrapped(|ui| {
                    for (i, n) in names.iter().enumerate() {
                        if ui.selectable_label(i == a.current, n).clicked() && i != a.current {
                            a.select_species(i);
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Ajouter").clicked() {
                        a.add_species(false);
                    }
                    if ui.button("Dupliquer").clicked() {
                        a.add_species(true);
                    }
                    if ui.button("Supprimer").clicked() {
                        a.delete_species();
                    }
                });
            });

            egui::CollapsingHeader::new("Paramètres de l'essence").default_open(true).show(ui, |ui| {
                let mut d = a.draft.clone();
                // The species as last saved (same name): what ↺ restores.
                let saved = a.saved.species(&a.current_species().name).cloned();
                egui::Grid::new("species").num_columns(3).show(ui, |ui| {
                    ui.label("Nom");
                    ui.text_edit_singleline(&mut d.name);
                    if restore(ui, saved.as_ref().is_some_and(|s| s.name != d.name))
                        && let Some(s) = &saved
                    {
                        d.name = s.name.clone();
                    }
                    ui.end_row();
                    ui.label("Forme");
                    egui::ComboBox::from_id_salt("shape")
                        .selected_text(shape_label(d.shape))
                        .show_ui(ui, |ui| {
                            for s in Shape::ALL {
                                ui.selectable_value(&mut d.shape, s, shape_label(s));
                            }
                        });
                    if restore(ui, saved.as_ref().is_some_and(|s| s.shape != d.shape))
                        && let Some(s) = &saved
                    {
                        d.shape = s.shape;
                    }
                    ui.end_row();
                    ui.label("Sol");
                    egui::ComboBox::from_id_salt("ground")
                        .selected_text(ground_label(d.ground))
                        .show_ui(ui, |ui| {
                            for g in Ground::ALL {
                                ui.selectable_value(&mut d.ground, g, ground_label(g));
                            }
                        });
                    if restore(ui, saved.as_ref().is_some_and(|s| s.ground != d.ground))
                        && let Some(s) = &saved
                    {
                        d.ground = s.ground;
                    }
                    ui.end_row();
                    let shape = d.shape;
                    for f in NUM_FIELDS.iter().filter(|f| used(f.key, shape)) {
                        ui.label(f.label).on_hover_text(format!(
                            "{} : de {} à {}",
                            f.key,
                            f.range.start(),
                            f.range.end()
                        ));
                        let mut v = (f.get)(&d);
                        let mut w = egui::DragValue::new(&mut v).speed(f.speed);
                        if f.integer {
                            w = w.fixed_decimals(0);
                        } else {
                            w = w.max_decimals(3);
                        }
                        if ui.add(w).changed() {
                            (f.set)(&mut d, v);
                        }
                        let old = saved.as_ref().map(|s| (f.get)(s));
                        if restore(ui, old.is_some_and(|o| o != (f.get)(&d)))
                            && let Some(o) = old
                        {
                            (f.set)(&mut d, o);
                        }
                        ui.end_row();
                    }
                    ui.label("Bloc du tronc");
                    block_combo(ui, "log", a, &mut d.log);
                    if restore(ui, saved.as_ref().is_some_and(|s| s.log != d.log))
                        && let Some(s) = &saved
                    {
                        d.log = s.log.clone();
                    }
                    ui.end_row();
                    ui.label("Bloc de la couronne");
                    let mut leaves = d.leaves.clone().unwrap_or_default();
                    ui.horizontal(|ui| {
                        let mut has = d.leaves.is_some();
                        ui.checkbox(&mut has, "");
                        if has {
                            if leaves.is_empty() {
                                leaves = "spruce_leaves".into();
                            }
                            block_combo(ui, "leaves", a, &mut leaves);
                            d.leaves = Some(leaves.clone());
                        } else {
                            ui.label("aucune");
                            d.leaves = None;
                        }
                    });
                    if restore(ui, saved.as_ref().is_some_and(|s| s.leaves != d.leaves))
                        && let Some(s) = &saved
                    {
                        d.leaves = s.leaves.clone();
                    }
                    ui.end_row();
                });
                if d != a.draft {
                    a.draft = d;
                    a.apply_draft();
                }
                if let Some(e) = &a.draft_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, format!("Paramètre refusé, non appliqué : {e}"));
                }
            });

            egui::CollapsingHeader::new("Biomes de l'essence").default_open(true).show(ui, |ui| {
                let name = a.current_species().name.clone();
                let has: Vec<String> = a.file.biomes_of(&name).iter().map(|s| s.to_string()).collect();
                ui.horizontal_wrapped(|ui| {
                    for b in nascio_world::biomes::NAMES {
                        let mut on = has.iter().any(|h| h == b);
                        if ui.checkbox(&mut on, b).changed() {
                            a.file.set_biome(&name, b, on);
                            if on {
                                a.set_biome(b);
                            }
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Biome de la scène");
                    let mut biome = a.biome.clone();
                    egui::ComboBox::from_id_salt("scene biome")
                        .selected_text(&biome)
                        .show_ui(ui, |ui| {
                            for b in &has {
                                ui.selectable_value(&mut biome, b.clone(), b);
                            }
                        });
                    if biome != a.biome {
                        a.set_biome(&biome);
                    }
                });
                let biome = a.biome.clone();
                let mut d = a.file.density(&biome);
                ui.horizontal(|ui| {
                    ui.label("Densité du biome");
                    let r = ui.add_enabled(has.contains(&biome), egui::Slider::new(&mut d, 0.0..=1.0));
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        a.set_density(d);
                    } else if r.changed() {
                        a.file.set_density(&biome, d);
                    }
                })
                .response
                .on_hover_text("Part des cellules qui portent une plante, partagée par toutes les essences du biome");
                ui.label(format!("{} arbres plantés", a.trees.len()));
                let [x0, z0, x1, z1] = a.free_zone();
                ui.label(format!(
                    "Zone libre (jamais replantée, cerclée de gravier) : x {x0}–{}, z {z0}–{}",
                    x1 - 1,
                    z1 - 1
                ));
            });

            egui::CollapsingHeader::new("Blocs").default_open(true).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Outil :");
                    ui.selectable_value(&mut a.tool, Tool::Blocks, "Blocs");
                    ui.selectable_value(&mut a.tool, Tool::Place, "Poser une structure");
                });
                ui.horizontal(|ui| {
                    for k in 0..9 {
                        let id = a.hotbar[k];
                        let r = block_button(ui, &mut icons, a, id, k == a.slot);
                        if r.clicked() {
                            a.slot = k;
                        }
                    }
                });
                // A click in the palette puts the block in the bar's active slot.
                egui::CollapsingHeader::new("Palette").show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for id in a.palette.clone() {
                            let r = block_button(ui, &mut icons, a, id, id == a.chosen_block());
                            if r.clicked() {
                                a.choose(id);
                            }
                        }
                    });
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(a.history.can_undo(), egui::Button::new("Annuler (Ctrl+Z)")).clicked() {
                        a.undo();
                    }
                    if ui.add_enabled(a.history.can_redo(), egui::Button::new("Rétablir (Ctrl+Y)")).clicked() {
                        a.redo();
                    }
                });
            });

            egui::CollapsingHeader::new("Boîte et structures").default_open(true).show(ui, |ui| {
                // Corners and anchor, editable (a box gets its height here: the clicks only
                // reach existing blocks).
                egui::Grid::new("box").num_columns(4).show(ui, |ui| {
                    for (label, c) in [
                        ("Coin 1", &mut a.corner_a),
                        ("Coin 2", &mut a.corner_b),
                        ("Ancrage", &mut a.anchor),
                    ] {
                        ui.label(label);
                        match c {
                            Some(p) => {
                                for (k, axis) in ["x", "y", "z"].iter().enumerate() {
                                    ui.add(egui::DragValue::new(&mut p[k]).prefix(format!("{axis} ")).speed(0.1));
                                }
                            }
                            None => {
                                ui.label("—");
                            }
                        }
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Remplir").clicked() {
                        let id = a.chosen_block();
                        a.fill(id);
                    }
                    if ui.button("Vider").clicked() {
                        a.fill(AIR);
                    }
                    if ui.button("Ancrage = bloc visé (G)").clicked()
                        && let Some(h) = a.target
                    {
                        a.anchor = Some(h.block);
                    }
                    if ui.button("Effacer").clicked() {
                        a.corner_a = None;
                        a.corner_b = None;
                        a.anchor = None;
                        a.boxing = None;
                    }
                });
                if ui.button("Nouvelle boîte (B)").clicked() {
                    a.box_start();
                }
                if let Some(h) = a.box_height() {
                    ui.label(format!("Hauteur : {h} blocs"));
                }
                if ui.button("Figer l'arbre visé (F)").clicked()
                    && let Some(h) = a.target
                {
                    a.freeze_at(h.block);
                }
                ui.horizontal(|ui| {
                    ui.label("Nom");
                    ui.text_edit_singleline(&mut a.structure_name);
                    if ui.button("Enregistrer la structure").clicked() {
                        a.save_structure();
                    }
                });
                ui.label(format!("Dossier : {}", a.paths.structures.display()));
                for name in a.structure_list() {
                    ui.horizontal(|ui| {
                        ui.label(&name);
                        if ui.small_button("Charger").clicked() {
                            a.load_structure(&name);
                        }
                    });
                }
                if let Some((s, _)) = &a.structure {
                    let txt = format!("Structure chargée : {}, {} quart(s) de tour", s.name, a.place_rot);
                    ui.horizontal(|ui| {
                        ui.label(txt);
                        if ui.button("Tourner (R)").clicked() {
                            a.rotate_structure();
                        }
                    });
                }
            });

            egui::CollapsingHeader::new("Séances").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Nom");
                    ui.text_edit_singleline(&mut a.session_name);
                    if ui.button("Enregistrer la séance").clicked() {
                        let n = a.session_name.clone();
                        a.save_session(&n);
                    }
                });
                for name in a.session_list() {
                    ui.horizontal(|ui| {
                        ui.label(&name);
                        if ui.small_button("Recharger").clicked() {
                            a.load_session(&name);
                        }
                    });
                }
            });

            ui.separator();
            let p = cam.pos;
            ui.label(format!("Position : {:.1}, {:.1}, {:.1}", p.x, p.y, p.z));
            match a.target {
                Some(h) => ui.label(format!("Bloc visé : {} en {:?}", a.name(a.plot.get(h.block)), h.block)),
                None => ui.label("Bloc visé : —"),
            };
            ui.label(format!("Bloc choisi : {}", a.name(a.chosen_block())));
            ui.horizontal(|ui| {
                ui.label("Vitesse (m/s)");
                ui.add(egui::Slider::new(&mut cam.speed, SPEED_RANGE).logarithmic(true));
            });
            if !a.status.is_empty() {
                ui.label(egui::RichText::new(&a.status).italics());
            }
            ui.label(
                egui::RichText::new(
                    "E : libérer la souris (clic dans la vue : la reprendre). Échap : menu. \
                     ZQSD, Espace, Maj : voler. Clic gauche : casser, droit : poser, milieu : prendre \
                     (8 m). Molette, 1-9 : bloc. B : nouvelle boîte. T : textures. R : tourner la structure.",
                )
                .small(),
            );
        });

    if menu.0 {
        egui::Window::new("Menu")
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(&ctx, |ui| {
                ui.vertical_centered(|ui| {
                    let size = egui::vec2(160.0, 32.0);
                    if ui
                        .add(egui::Button::new("Reprendre").min_size(size))
                        .clicked()
                    {
                        menu.0 = false;
                        cam.captured = true;
                    }
                    if ui
                        .add(egui::Button::new("Quitter").min_size(size))
                        .clicked()
                    {
                        exit.write(AppExit::Success);
                    }
                });
            });
    }

    if let Some(what) = a.pending {
        egui::Window::new("Replanter ?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(&ctx, |ui| {
                if a.history.has_edits() {
                    ui.label("La replantation efface les retouches manuelles de la scène.");
                }
                if what == Pending::Reload && a.unsaved() {
                    ui.label("Relire le fichier perd les modifications non enregistrées.");
                }
                ui.horizontal(|ui| {
                    if ui.button("Continuer").clicked() {
                        a.run_pending(what);
                    }
                    if ui.button("Annuler").clicked() {
                        a.pending = None;
                    }
                });
            });
    }

    // Crosshair while the mouse is captured.
    if cam.captured {
        let c = ctx.content_rect().center();
        let p = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("cross"),
        ));
        let s = egui::Stroke::new(2.0, egui::Color32::WHITE);
        p.line_segment([c - egui::vec2(8.0, 0.0), c + egui::vec2(8.0, 0.0)], s);
        p.line_segment([c - egui::vec2(0.0, 8.0), c + egui::vec2(0.0, 8.0)], s);
    }

    // The menu keeps the keyboard from the view (no flight behind it).
    typing.0 = ctx.egui_wants_keyboard_input() || menu.0;
    on_ui.0 = ctx.is_pointer_over_egui() || ctx.egui_wants_pointer_input();
    Ok(())
}

/// Keys and mouse of the 3D view.
#[allow(clippy::too_many_arguments)]
pub fn input(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    scroll: Res<AccumulatedMouseScroll>,
    typing: Res<Typing>,
    on_ui: Res<PointerOnUi>,
    mut menu: ResMut<Menu>,
    mut cam: ResMut<FlyCam>,
    mut a: ResMut<Atelier>,
) {
    let a = &mut *a;
    // Escape opens or closes the menu (not over a confirmation).
    if keys.just_pressed(KeyCode::Escape) && a.pending.is_none() {
        menu.0 = !menu.0;
        cam.captured = !menu.0;
    }
    if menu.0 {
        cam.captured = false;
        a.target = None;
        return;
    }
    // Aim from the centre of the view while captured.
    a.target = if cam.captured {
        let f = cam.forward();
        raycast::cast(cam.pos.to_array(), f.to_array(), REACH_M, |p| {
            a.plot.get(p) != AIR
        })
        .map(|(block, before)| Hit { block, before })
    } else {
        None
    };
    if typing.0 || a.pending.is_some() {
        return;
    }
    // E frees the cursor (a click in the view captures it again).
    if keys.just_pressed(KeyCode::KeyE) {
        cam.captured = false;
    }
    let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    if ctrl && keys.just_pressed(KeyCode::KeyZ) {
        a.undo();
    }
    if ctrl && keys.just_pressed(KeyCode::KeyY) {
        a.redo();
    }
    if keys.just_pressed(KeyCode::KeyT) {
        a.reload_textures();
        a.say("textures relues");
    }
    if !ctrl && keys.just_pressed(KeyCode::KeyR) {
        a.rotate_structure();
    }
    let digits = [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    for (k, d) in digits.iter().enumerate() {
        if keys.just_pressed(*d) {
            a.slot = k;
        }
    }
    if !cam.captured {
        if buttons.just_pressed(MouseButton::Left) && !on_ui.0 {
            cam.captured = true;
        }
        return;
    }
    let notches = match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
    };
    let wheel = if notches > 0.0 {
        1
    } else if notches < 0.0 {
        -1
    } else {
        0
    };
    if keys.just_pressed(KeyCode::KeyB) {
        a.box_start();
    }
    // Selecting a box: the clicks, the wheel and Enter belong to it.
    if let Some(stage) = a.boxing {
        if buttons.just_pressed(MouseButton::Right) {
            a.box_cancel();
        } else if buttons.just_pressed(MouseButton::Left)
            && let Some(h) = a.target
        {
            a.box_click(h.block);
        } else if stage == BoxStage::Height && wheel != 0 {
            a.box_grow(wheel);
        } else if stage == BoxStage::Height
            && (keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter))
        {
            a.box_validate();
        }
        return;
    }
    if wheel != 0 {
        a.cycle(-wheel);
    }
    let Some(h) = a.target else { return };
    if keys.just_pressed(KeyCode::KeyF) {
        a.freeze_at(h.block);
    }
    if keys.just_pressed(KeyCode::KeyG) {
        a.anchor = Some(h.block);
    }
    let (l, r, m) = (
        buttons.just_pressed(MouseButton::Left),
        buttons.just_pressed(MouseButton::Right),
        buttons.just_pressed(MouseButton::Middle),
    );
    if m {
        a.pick(h.block);
    }
    match a.tool {
        Tool::Blocks => {
            if l {
                a.break_block(h.block);
            }
            if r {
                let id = a.chosen_block();
                a.put_block(h.before, id);
            }
        }
        Tool::Place => {
            if r {
                a.place_structure(h.before);
            }
        }
    }
}

fn parse<T: std::str::FromStr>(w: &[&str], i: usize) -> anyhow::Result<T> {
    w.get(i)
        .ok_or_else(|| anyhow::anyhow!("missing argument {i}"))?
        .parse()
        .map_err(|_| anyhow::anyhow!("bad argument {:?}", w[i]))
}

fn ivec(w: &[&str], i: usize) -> anyhow::Result<[i32; 3]> {
    Ok([parse(w, i)?, parse(w, i + 1)?, parse(w, i + 2)?])
}

/// One `--run` command (`;`-separated in the option).
pub fn run_command(a: &mut Atelier, cam: &mut FlyCam, cmd: &str) -> anyhow::Result<()> {
    let w: Vec<&str> = cmd.split_whitespace().collect();
    match w.first().copied().unwrap_or("") {
        "" => {}
        "species" => {
            let i = a
                .file
                .species
                .iter()
                .position(|s| s.name == w[1])
                .ok_or_else(|| anyhow::anyhow!("no species {}", w[1]))?;
            a.select_species(i);
        }
        "set" => a.set_field(w[1], parse(&w, 2)?)?,
        "biome" => a.set_biome(&w[1..].join(" ")),
        "density" => a.set_density(parse(&w, 1)?),
        "save" => a.save_species(),
        "replant" => a.run_pending(Pending::Replant),
        "freeze" => {
            let t = *a
                .trees
                .get(parse::<usize>(&w, 1)?)
                .ok_or_else(|| anyhow::anyhow!("no tree {}", w[1]))?;
            a.freeze(t);
        }
        "fill" => {
            a.corner_a = Some(ivec(&w, 1)?);
            a.corner_b = Some(ivec(&w, 4)?);
            let id = if w[7] == "air" {
                AIR
            } else {
                a.registry
                    .id(w[7])
                    .ok_or_else(|| anyhow::anyhow!("no block {}", w[7]))?
            };
            a.fill(id);
        }
        "fill-anchor" => {
            let o = a.anchor.ok_or_else(|| anyhow::anyhow!("no anchor"))?;
            let (p, q) = (ivec(&w, 1)?, ivec(&w, 4)?);
            let (sa, sb, sc) = (a.corner_a, a.corner_b, a.anchor);
            a.corner_a = Some(std::array::from_fn(|k| o[k] + p[k]));
            a.corner_b = Some(std::array::from_fn(|k| o[k] + q[k]));
            let id = if w[7] == "air" {
                AIR
            } else {
                a.registry
                    .id(w[7])
                    .ok_or_else(|| anyhow::anyhow!("no block {}", w[7]))?
            };
            a.fill(id);
            (a.corner_a, a.corner_b, a.anchor) = (sa, sb, sc);
        }
        "corners" => {
            a.corner_a = Some(ivec(&w, 1)?);
            a.corner_b = Some(ivec(&w, 4)?);
        }
        "anchor" => a.anchor = Some(ivec(&w, 1)?),
        "box-start" => a.box_start(),
        "box-click" => a.box_click(ivec(&w, 1)?),
        "box-grow" => a.box_grow(parse(&w, 1)?),
        "box-validate" => a.box_validate(),
        "box-cancel" => a.box_cancel(),
        "save-structure" => {
            a.structure_name = w[1].to_string();
            a.save_structure();
        }
        "load-structure" => a.load_structure(w[1]),
        "place" => {
            a.place_rot = parse::<u8>(&w, 4)? % 4;
            a.place_structure(ivec(&w, 1)?);
        }
        "save-session" => a.save_session(w[1]),
        "load-session" => a.load_session(w[1]),
        "undo" => a.undo(),
        "redo" => a.redo(),
        "camera" => {
            cam.pos = Vec3::new(parse(&w, 1)?, parse(&w, 2)?, parse(&w, 3)?);
            cam.yaw = parse::<f32>(&w, 4)?.to_radians();
            cam.pitch = parse::<f32>(&w, 5)?.to_radians();
        }
        "textures" => a.reload_textures(),
        "aim" => cam.captured = true,
        other => anyhow::bail!("unknown command {other}"),
    }
    Ok(())
}

/// Runs the `--run` commands, one per frame, then takes the screenshot and quits.
pub fn script(
    mut commands: Commands,
    mut s: ResMut<Script>,
    mut a: ResMut<Atelier>,
    mut cam: ResMut<FlyCam>,
    mut exit: MessageWriter<AppExit>,
) {
    s.frame += 1;
    if s.frame < 5 {
        return;
    }
    if s.next < s.commands.len() {
        let cmd = s.commands[s.next].clone();
        s.next += 1;
        if let Err(e) = run_command(&mut a, &mut cam, &cmd) {
            a.say(format!("--run {cmd:?}: {e:#}"));
            error!("--run {cmd:?}: {e:#}");
        }
        return;
    }
    let Some(path) = s.screenshot.clone() else {
        return;
    };
    match s.shot_at {
        None if s.frame > s.commands.len() as u32 + 40 => {
            commands
                .spawn(Screenshot::primary_window())
                .observe(save_to_disk(path));
            s.shot_at = Some(s.frame);
        }
        Some(f) if s.frame > f + 15 => {
            exit.write(AppExit::Success);
        }
        _ => {}
    }
}
