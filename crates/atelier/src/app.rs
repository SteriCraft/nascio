//! The workshop's state and its actions, shared by the panel, the keys and `--run` commands.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bevy::prelude::*;
use nascio_atelier::blocks_file::{self, ExtraBlocks};
use nascio_atelier::config::AtelierConfig;
use nascio_atelier::fields::NUM_FIELDS;
use nascio_atelier::history::History;
use nascio_atelier::planting::{self, Layout, Placed};
use nascio_atelier::plot::{Change, Plot};
use nascio_atelier::session;
use nascio_atelier::species_file::SpeciesFile;
use nascio_chunk::block::{AIR, BlockId, BlockRegistry};
use nascio_voxel::VoxelConfig;
use nascio_voxel::vegetation::{Species, SpeciesModels};
use nascio_world::structure::Structure;

use crate::textures::{self, TextureSet};

/// A structure's blocks: offsets from its anchor and ids.
pub type Resolved = Vec<(i32, i32, i32, BlockId)>;

/// Files and folders the workshop reads and writes.
#[derive(Clone, Debug)]
pub struct Paths {
    pub species: PathBuf,
    pub blocks: PathBuf,
    pub config: PathBuf,
    pub structures: PathBuf,
    pub sessions: PathBuf,
    pub textures: PathBuf,
}

/// What the mouse does in the 3D view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Left: break, right: place, middle: pick.
    Blocks,
    /// Right: put the loaded structure, its anchor on the aimed cell.
    Place,
}

/// Selection of a box (started with B): left clicks fix the two corners, then the wheel sets
/// its height and Enter validates it; a right click cancels it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxStage {
    First,
    Second,
    Height,
}

/// What a replanting waits for (a confirmation when it would erase manual edits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pending {
    /// Replant the scene.
    Replant,
    /// Read the species file again, then replant.
    Reload,
}

/// The aimed block and the empty cell in front of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub block: [i32; 3],
    pub before: [i32; 3],
}

#[derive(Resource)]
pub struct Atelier {
    pub paths: Paths,
    pub cfg: AtelierConfig,
    pub voxel: VoxelConfig,
    pub extra: ExtraBlocks,
    pub registry: BlockRegistry,
    /// The registry as the species resolve their blocks.
    pub gen_blocks: nascio_voxel::block::Blocks,
    /// The meshing table, with textures.
    pub table: Arc<nascio_chunk::Blocks>,
    pub textures: TextureSet,
    /// Bumped when the textures change (the renderer rebuilds its array and icons).
    pub textures_gen: u64,
    pub file: SpeciesFile,
    /// The file as last read or written (unsaved changes differ from it).
    pub saved: SpeciesFile,
    pub current: usize,
    /// The panel's copy of the current species; applied when valid.
    pub draft: Species,
    pub draft_error: Option<String>,
    /// Biome of the scene (tint, density).
    pub biome: String,
    pub plot: Plot,
    pub trees: Vec<Placed>,
    pub models: Option<SpeciesModels>,
    pub history: History,
    pub pending: Option<Pending>,
    pub tool: Tool,
    /// Blocks of the palette (every block but air).
    pub palette: Vec<BlockId>,
    /// Nine slots (keys 1 to 9) and the current one: the chosen block.
    pub hotbar: [BlockId; 9],
    pub slot: usize,
    pub corner_a: Option<[i32; 3]>,
    pub corner_b: Option<[i32; 3]>,
    /// A box being selected (`None`: none, or the box is validated).
    pub boxing: Option<BoxStage>,
    pub anchor: Option<[i32; 3]>,
    pub structure_name: String,
    /// The loaded structure and its blocks resolved in the registry.
    pub structure: Option<(Structure, Resolved)>,
    pub place_rot: u8,
    pub session_name: String,
    pub target: Option<Hit>,
    /// Last message shown in the panel.
    pub status: String,
    /// Bumped when the whole scene must be remeshed (tint, textures).
    pub remesh_all: bool,
}

fn read_or_default<T>(
    path: &Path,
    parse: fn(&str) -> anyhow::Result<T>,
    default: T,
) -> anyhow::Result<T> {
    match std::fs::read_to_string(path) {
        Ok(s) => parse(&s).map_err(|e| anyhow::anyhow!("{}: {e:#}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default),
        Err(e) => Err(anyhow::anyhow!("{}: {e}", path.display())),
    }
}

/// The biome of a species with the highest density (the scene's default).
fn densest_biome(file: &SpeciesFile, species: &str) -> Option<String> {
    file.biomes_of(species)
        .into_iter()
        .max_by(|a, b| file.density(a).total_cmp(&file.density(b)))
        .map(str::to_string)
}

impl Atelier {
    pub fn new(paths: Paths) -> anyhow::Result<Self> {
        let cfg = read_or_default(
            &paths.config,
            AtelierConfig::from_toml,
            AtelierConfig::default(),
        )?;
        let extra = read_or_default(
            &paths.blocks,
            ExtraBlocks::from_toml,
            ExtraBlocks::default(),
        )?;
        let registry = blocks_file::registry(&extra)?;
        let gen_blocks = nascio_voxel::block::Blocks::new(registry.clone())?;
        // Flat from the start: the first replanting keeps the free zone of the plot it replaces.
        let plot = Plot::flat(
            cfg.plot.size_chunks,
            cfg.plot.ground_y,
            gen_blocks.ids.grass,
            gen_blocks.ids.dirt,
        );
        let mut status = String::new();
        let file = if paths.species.is_file() {
            SpeciesFile::from_toml(&std::fs::read_to_string(&paths.species)?)
                .map_err(|e| anyhow::anyhow!("{}: {e:#}", paths.species.display()))?
        } else {
            let f = SpeciesFile::default();
            if let Some(dir) = paths.species.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&paths.species, f.to_toml()?)?;
            status = format!("{} créé (essences du jeu)", paths.species.display());
            f
        };
        anyhow::ensure!(
            !file.species.is_empty(),
            "{}: no species",
            paths.species.display()
        );
        let palette = (1..registry.blocks.len() as u16).collect();
        let biome = densest_biome(&file, &file.species[0].name)
            .unwrap_or_else(|| "temperate forest".to_string());
        let table = blocks_file::table(&registry)?;
        let mut a = Self {
            cfg: cfg.clone(),
            voxel: VoxelConfig::default(),
            extra,
            registry,
            gen_blocks,
            table: Arc::new(table),
            textures: textures::placeholder(),
            textures_gen: 0,
            draft: file.species[0].clone(),
            saved: file.clone(),
            file,
            current: 0,
            draft_error: None,
            biome,
            plot,
            trees: Vec::new(),
            models: None,
            history: History::default(),
            pending: None,
            tool: Tool::Blocks,
            palette,
            hotbar: [AIR; 9],
            slot: 0,
            corner_a: None,
            corner_b: None,
            boxing: None,
            anchor: None,
            structure_name: String::new(),
            structure: None,
            place_rot: 0,
            session_name: "seance".into(),
            target: None,
            status,
            remesh_all: true,
            paths,
        };
        let start = [
            "spruce_log",
            "spruce_leaves",
            "grass",
            "dirt",
            "sand",
            "granite",
            "water",
            "snow",
            "cactus",
        ];
        for (k, n) in start.iter().enumerate() {
            a.hotbar[k] = a.registry.id(n).unwrap_or(1);
        }
        a.reload_textures();
        a.replant();
        Ok(a)
    }

    pub fn say(&mut self, s: impl Into<String>) {
        self.status = s.into();
        info!("{}", self.status);
    }

    pub fn name(&self, id: BlockId) -> &str {
        &self.registry.blocks[usize::from(id)].name
    }

    pub fn chosen_block(&self) -> BlockId {
        self.hotbar[self.slot]
    }

    /// Puts a block in the current slot.
    pub fn choose(&mut self, id: BlockId) {
        self.hotbar[self.slot] = id;
    }

    /// The next or previous slot of the bar (mouse wheel), wrapping around.
    pub fn cycle(&mut self, step: i32) {
        let n = self.hotbar.len() as i32;
        self.slot = (self.slot as i32 + step).rem_euclid(n) as usize;
    }

    pub fn unsaved(&self) -> bool {
        self.file != self.saved
    }

    /// Grass tint of the scene's biome (linear RGB).
    pub fn grass_tint(&self) -> [f32; 3] {
        let c = self.cfg.climate(&self.biome);
        let (p, t) = c.map_or((800.0, 10.0), |c| (c.precip_mm, c.temp_c));
        self.voxel.grass_tint(p, t)
    }

    pub fn current_species(&self) -> &Species {
        &self.file.species[self.current]
    }

    // -----------------------------------------------------------------------------------------
    // Species

    /// Applies the draft if valid (and replants), else keeps the error.
    pub fn apply_draft(&mut self) {
        if self.draft == self.file.species[self.current] {
            return;
        }
        let renamed = self.draft.name != self.file.species[self.current].name;
        if renamed && self.file.species(&self.draft.name).is_some() {
            self.draft_error = Some(format!("{} existe déjà", self.draft.name));
            return;
        }
        match self.draft.validate(&self.gen_blocks) {
            Ok(()) => {
                self.draft_error = None;
                if renamed {
                    let from = self.file.species[self.current].name.clone();
                    let _ = self.file.rename(&from, &self.draft.name);
                }
                self.file.species[self.current] = self.draft.clone();
                self.request(Pending::Replant);
            }
            Err(e) => self.draft_error = Some(e),
        }
    }

    pub fn select_species(&mut self, i: usize) {
        if i >= self.file.species.len() {
            return;
        }
        self.current = i;
        self.draft = self.file.species[i].clone();
        self.draft_error = None;
        let name = self.draft.name.clone();
        if let Some(b) = densest_biome(&self.file, &name) {
            self.biome = b;
            self.remesh_all = true;
        }
        self.request(Pending::Replant);
    }

    pub fn add_species(&mut self, duplicate: bool) {
        let mut s = if duplicate {
            self.current_species().clone()
        } else {
            nascio_voxel::vegetation::default_species()[0].clone()
        };
        s.name = self
            .file
            .free_name(if duplicate { &s.name } else { "nouvelle" });
        self.file.species.push(s);
        let i = self.file.species.len() - 1;
        self.select_species(i);
    }

    pub fn delete_species(&mut self) {
        if self.file.species.len() <= 1 {
            self.say("impossible de supprimer la dernière essence");
            return;
        }
        let name = self.current_species().name.clone();
        self.file.remove(&name);
        self.say(format!("essence {name} supprimée (non enregistré)"));
        self.select_species(self.current.min(self.file.species.len() - 1));
    }

    pub fn set_field(&mut self, key: &str, value: f64) -> anyhow::Result<()> {
        let f = NUM_FIELDS
            .iter()
            .find(|f| f.key == key)
            .ok_or_else(|| anyhow::anyhow!("no field {key}"))?;
        (f.set)(&mut self.draft, value);
        self.apply_draft();
        match &self.draft_error {
            Some(e) => anyhow::bail!("{e}"),
            None => Ok(()),
        }
    }

    pub fn save_species(&mut self) {
        let r = self
            .file
            .to_toml()
            .and_then(|t| Ok(std::fs::write(&self.paths.species, t)?));
        match r {
            Ok(()) => {
                self.saved = self.file.clone();
                self.say(format!("{} enregistré", self.paths.species.display()));
            }
            Err(e) => self.say(format!("échec de l'enregistrement : {e:#}")),
        }
    }

    fn reload_species(&mut self) {
        let r = std::fs::read_to_string(&self.paths.species)
            .map_err(anyhow::Error::from)
            .and_then(|s| SpeciesFile::from_toml(&s));
        match r {
            Ok(f) if !f.species.is_empty() => {
                self.file = f.clone();
                self.saved = f;
                let name = self.current_species_name_or_first();
                self.current = self
                    .file
                    .species
                    .iter()
                    .position(|s| s.name == name)
                    .unwrap_or(0);
                self.draft = self.file.species[self.current].clone();
                self.draft_error = None;
                self.say(format!("{} relu", self.paths.species.display()));
            }
            Ok(_) => self.say("fichier sans essence : non relu"),
            Err(e) => self.say(format!("relecture impossible : {e:#}")),
        }
    }

    fn current_species_name_or_first(&self) -> String {
        self.file
            .species
            .get(self.current)
            .map_or_else(String::new, |s| s.name.clone())
    }

    // -----------------------------------------------------------------------------------------
    // Scene

    /// Replants now, or asks first when manual edits or unsaved changes would be lost.
    /// The free zone (built by hand, never planted), `[x0, z0, x1, z1]`.
    pub fn free_zone(&self) -> [i32; 4] {
        self.cfg.plot.free_zone
    }

    pub fn request(&mut self, what: Pending) {
        // Edits in the free zone survive a replanting.
        let free = self.free_zone();
        let loses = self
            .history
            .touches(|p| !planting::in_rect(free, p[0], p[2]))
            || (what == Pending::Reload && self.unsaved());
        if loses {
            self.pending = Some(what);
        } else {
            self.run_pending(what);
        }
    }

    pub fn run_pending(&mut self, what: Pending) {
        self.pending = None;
        if what == Pending::Reload {
            self.reload_species();
        }
        self.replant();
    }

    /// Rebuilds the plot: flat ground, rows of the current species and its stand.
    pub fn replant(&mut self) {
        let g = self.cfg.plot.ground_y;
        let ids = self.gen_blocks.ids;
        let old = std::mem::replace(
            &mut self.plot,
            Plot::flat(self.cfg.plot.size_chunks, g, ids.grass, ids.dirt),
        );
        // The free zone is kept as it is, with its undo steps; a gravel ring marks its edge.
        let free = self.free_zone();
        if old.size() == self.plot.size() {
            self.plot.copy_rect(&old, free);
            self.history.retain(|p| planting::in_rect(free, p[0], p[2]));
        } else {
            self.history.clear();
        }
        if free[0] < free[2]
            && free[1] < free[3]
            && let Some(gravel) = self.registry.id("gravel")
        {
            for x in free[0] - 1..=free[2] {
                for z in free[1] - 1..=free[3] {
                    if !planting::in_rect(free, x, z) {
                        self.plot.set([x, g - 1, z], gravel);
                    }
                }
            }
        }
        self.trees.clear();
        self.models = SpeciesModels::new(self.current_species(), &self.gen_blocks);
        let Some(m) = &self.models else {
            self.say("essence invalide : rien de planté");
            return;
        };
        let layout = Layout {
            ground_y: g,
            margin: self.cfg.plot.margin,
            density: self.file.density(&self.biome),
            cell: self.voxel.plant_cell_m,
            gap: self.voxel.plant_trunk_gap,
            salt: 0x5eed,
            free,
        };
        self.trees = planting::layout(m, self.plot.size(), &layout);
        planting::stamp(&mut self.plot, m, &self.trees, g);
        self.remesh_all = true;
    }

    pub fn set_biome(&mut self, biome: &str) {
        if self.biome != biome {
            self.biome = biome.to_string();
            self.remesh_all = true;
            self.request(Pending::Replant);
        }
    }

    pub fn set_density(&mut self, d: f64) {
        let biome = self.biome.clone();
        if (self.file.density(&biome) - d).abs() > 1e-9 {
            self.file.set_density(&biome, d);
            self.request(Pending::Replant);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Edits

    fn record(&mut self, changes: Vec<Change>) {
        self.history.push(changes);
    }

    pub fn break_block(&mut self, p: [i32; 3]) {
        let c = self.plot.set(p, AIR).into_iter().collect();
        self.record(c);
    }

    pub fn put_block(&mut self, p: [i32; 3], id: BlockId) {
        let c = self.plot.set(p, id).into_iter().collect();
        self.record(c);
    }

    pub fn pick(&mut self, p: [i32; 3]) {
        let id = self.plot.get(p);
        if id != AIR {
            self.choose(id);
        }
    }

    pub fn fill(&mut self, id: BlockId) {
        let (Some(a), Some(b)) = (self.corner_a, self.corner_b) else {
            self.say("boîte : deux coins d'abord");
            return;
        };
        let c = self.plot.fill(a, b, id);
        let n = c.len();
        self.record(c);
        self.say(format!("{n} blocs changés"));
    }

    pub fn undo(&mut self) {
        if !self.history.undo(&mut self.plot) {
            self.say("rien à annuler");
        }
    }

    pub fn redo(&mut self) {
        if !self.history.redo(&mut self.plot) {
            self.say("rien à rétablir");
        }
    }

    // -----------------------------------------------------------------------------------------
    // Structures

    /// Selects the planted tree that holds `p` (or the nearest trunk), anchor at its foot.
    pub fn freeze_at(&mut self, p: [i32; 3]) {
        let Some(m) = &self.models else { return };
        let tree = planting::tree_at(&self.trees, m, p).or_else(|| {
            self.trees
                .iter()
                .min_by_key(|t| (t.x - p[0]).pow(2) + (t.z - p[2]).pow(2))
                .copied()
        });
        let Some(t) = tree else {
            self.say("aucun arbre ici");
            return;
        };
        self.freeze(t);
    }

    pub fn freeze(&mut self, t: Placed) {
        let Some(m) = &self.models else { return };
        let (lo, hi) = t.bounds(m);
        self.corner_a = Some(lo);
        self.corner_b = Some(hi);
        self.anchor = Some([t.x, t.base, t.z]);
        self.boxing = None;
        let base = self.current_species().name.clone();
        self.structure_name = (1..)
            .map(|k| format!("{base}_{k}"))
            .find(|n| !self.structure_path(n).exists())
            .expect("a free name");
        self.say(format!(
            "arbre figé : boîte {lo:?} – {hi:?}, ancrage au pied du tronc ; retouchez puis enregistrez « {} »",
            self.structure_name
        ));
    }

    /// Starts selecting a box (B).
    pub fn box_start(&mut self) {
        self.corner_a = None;
        self.corner_b = None;
        self.boxing = Some(BoxStage::First);
        self.say("boîte : clic gauche sur le premier coin");
    }

    /// A left click on block `p` while selecting a box.
    pub fn box_click(&mut self, p: [i32; 3]) {
        match self.boxing {
            Some(BoxStage::First) => {
                self.corner_a = Some(p);
                self.boxing = Some(BoxStage::Second);
                self.say("boîte : clic gauche sur le second coin");
            }
            Some(BoxStage::Second) => {
                self.corner_b = Some(p);
                self.boxing = Some(BoxStage::Height);
                self.say(
                    "boîte : molette pour la hauteur, Entrée pour valider, clic droit pour annuler",
                );
            }
            _ => {}
        }
    }

    /// Height of the box, blocks.
    pub fn box_height(&self) -> Option<i32> {
        let (a, b) = (self.corner_a?, self.corner_b?);
        Some((a[1] - b[1]).abs() + 1)
    }

    /// Changes the height of the box by `step` blocks: its bottom stays, its top moves, the
    /// height stays at least one block and the top inside the plot.
    pub fn box_grow(&mut self, step: i32) {
        let (Some(a), Some(b)) = (self.corner_a.as_mut(), self.corner_b.as_mut()) else {
            return;
        };
        let lo = a[1].min(b[1]);
        let hi = (a[1].max(b[1]) + step).clamp(lo, self.plot.size()[1] - 1);
        a[1] = lo;
        b[1] = hi;
    }

    /// Validates the box (Enter).
    pub fn box_validate(&mut self) {
        if self.boxing != Some(BoxStage::Height) {
            return;
        }
        self.boxing = None;
        if let (Some(a), Some(b)) = (self.corner_a, self.corner_b) {
            let s: [i32; 3] = std::array::from_fn(|k| (a[k] - b[k]).abs() + 1);
            self.say(format!(
                "boîte validée : {} × {} × {} blocs",
                s[0], s[1], s[2]
            ));
        }
    }

    /// Cancels the box (right click while selecting).
    pub fn box_cancel(&mut self) {
        self.corner_a = None;
        self.corner_b = None;
        self.boxing = None;
        self.say("boîte annulée");
    }

    pub fn structure_path(&self, name: &str) -> PathBuf {
        self.paths.structures.join(format!("{name}.toml"))
    }

    pub fn structure_list(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.paths.structures)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                (p.extension()? == "toml").then(|| p.file_stem()?.to_str().map(str::to_string))?
            })
            .collect();
        v.sort();
        v
    }

    pub fn save_structure(&mut self) {
        let (Some(a), Some(b)) = (self.corner_a, self.corner_b) else {
            self.say("structure : choisissez une boîte d'abord");
            return;
        };
        let anchor = self
            .anchor
            .unwrap_or([(a[0] + b[0]) / 2, a[1].min(b[1]), (a[2] + b[2]) / 2]);
        let name = self.structure_name.trim().to_string();
        let reg = &self.registry;
        let names = |id: BlockId| reg.blocks[usize::from(id)].name.clone();
        let r = self
            .plot
            .capture(&name, a, b, anchor, &names, &|_| false)
            .and_then(|s| {
                let text = s.to_toml()?;
                std::fs::create_dir_all(&self.paths.structures)?;
                let path = self.structure_path(&name);
                let existed = path.exists();
                std::fs::write(&path, text)?;
                Ok((path, existed, s.blocks().len()))
            });
        match r {
            Ok((path, existed, n)) => self.say(format!(
                "{} {} ({n} blocs)",
                path.display(),
                if existed {
                    "remplacée"
                } else {
                    "enregistrée"
                }
            )),
            Err(e) => self.say(format!("structure non enregistrée : {e:#}")),
        }
    }

    pub fn load_structure(&mut self, name: &str) {
        let r = std::fs::read_to_string(self.structure_path(name))
            .map_err(anyhow::Error::from)
            .and_then(|t| Structure::from_toml(&t))
            .and_then(|s| {
                let blocks = s.resolve(&self.registry)?;
                Ok((s, blocks))
            });
        match r {
            Ok((s, blocks)) => {
                self.say(format!(
                    "structure {} chargée ({} blocs) : clic droit pour la poser, R pour la tourner",
                    s.name,
                    blocks.len()
                ));
                self.structure_name = s.name.clone();
                self.structure = Some((s, blocks));
                self.place_rot = 0;
                self.tool = Tool::Place;
            }
            Err(e) => self.say(format!("structure {name} illisible : {e:#}")),
        }
    }

    /// The loaded structure's blocks, turned by the current rotation.
    pub fn placed_blocks(&self) -> Option<Vec<(i32, i32, i32, BlockId)>> {
        let (s, _) = self.structure.as_ref()?;
        s.rotated(self.place_rot).resolve(&self.registry).ok()
    }

    pub fn place_structure(&mut self, at: [i32; 3]) {
        let Some(blocks) = self.placed_blocks() else {
            self.say("aucune structure chargée");
            return;
        };
        let c = self.plot.place(&blocks, at);
        let n = c.len();
        self.record(c);
        self.say(format!("structure posée en {at:?} ({n} blocs changés)"));
    }

    pub fn rotate_structure(&mut self) {
        self.place_rot = (self.place_rot + 1) % 4;
    }

    // -----------------------------------------------------------------------------------------
    // Sessions

    pub fn session_path(&self, name: &str) -> PathBuf {
        self.paths.sessions.join(format!("{name}.session"))
    }

    pub fn session_list(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.paths.sessions)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                (p.extension()? == "session")
                    .then(|| p.file_stem()?.to_str().map(str::to_string))?
            })
            .collect();
        v.sort();
        v
    }

    pub fn save_session(&mut self, name: &str) {
        let r = session::save(&self.plot, &self.registry).and_then(|b| {
            std::fs::create_dir_all(&self.paths.sessions)?;
            std::fs::write(self.session_path(name), &b)?;
            Ok(b.len())
        });
        match r {
            Ok(n) => self.say(format!("séance {name} enregistrée ({} Kio)", n / 1024)),
            Err(e) => self.say(format!("séance non enregistrée : {e:#}")),
        }
    }

    pub fn load_session(&mut self, name: &str) {
        let r = std::fs::read(self.session_path(name))
            .map_err(anyhow::Error::from)
            .and_then(|b| session::load(&b, &self.registry));
        match r {
            Ok((plot, warnings)) => {
                self.plot = plot;
                self.history.clear();
                self.remesh_all = true;
                let w = if warnings.is_empty() {
                    String::new()
                } else {
                    format!(" ; {}", warnings.join(", "))
                };
                self.say(format!("séance {name} rechargée{w}"));
            }
            Err(e) => self.say(format!("séance {name} illisible : {e:#}")),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Blocks and textures

    /// Reads `blocks.toml` again (only if it adds blocks after the known ones: ids stay) and
    /// every texture.
    pub fn reload_textures(&mut self) {
        match read_or_default(
            &self.paths.blocks,
            ExtraBlocks::from_toml,
            ExtraBlocks::default(),
        ) {
            Ok(extra) if extra != self.extra => {
                let same_start = extra.blocks.len() >= self.extra.blocks.len()
                    && extra
                        .blocks
                        .iter()
                        .zip(&self.extra.blocks)
                        .all(|(a, b)| a.name == b.name);
                match blocks_file::registry(&extra) {
                    Ok(r) if same_start => {
                        if let Ok(g) = nascio_voxel::block::Blocks::new(r.clone()) {
                            self.registry = r;
                            self.gen_blocks = g;
                            self.extra = extra;
                            self.palette = (1..self.registry.blocks.len() as u16).collect();
                        }
                    }
                    Ok(_) => {
                        self.say("blocks.toml : blocs retirés ou réordonnés, relancez l'atelier")
                    }
                    Err(e) => self.say(format!("blocks.toml : {e:#}")),
                }
            }
            Ok(_) => {}
            Err(e) => self.say(format!("{e:#}")),
        }
        let mut table = match blocks_file::table(&self.registry) {
            Ok(t) => t,
            Err(e) => {
                self.say(format!("{e:#}"));
                return;
            }
        };
        let set = textures::load(&self.paths.textures, &table, &self.extra);
        match set {
            Some(set) => {
                let _ = table.set_textures(set.table.clone());
                self.textures = set;
            }
            None => self.textures = textures::placeholder(),
        }
        self.table = Arc::new(table);
        self.textures_gen += 1;
        self.remesh_all = true;
    }
}
