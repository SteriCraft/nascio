//! Nascio client and development viewer.
//!
//! It opens on a menu ("Se connecter", "Paramètres", "Quitter"); once connected to a server,
//! the 3D view shows the columns it sends, with the player walking on them ([`player`]), the
//! chat (Enter), a debug panel (F3), fullscreen (F11) and a menu (Esc). The
//! world map lives in the server's window. The account and the display settings are kept in
//! `client-settings.toml` next to the executable ([`settings`]); the options of the command
//! line override them for the session. `--fly` flies over a local world without a server (development: chunks
//! generated here, benchmarks, captures).
//!
//! ```text
//! cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026
//! cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly --pos 21000,1500
//! ```

mod bench;
mod chat;
mod cloud_noise;
mod curvature;
mod fetch;
mod fly;
mod generating;
mod god;
mod horizon;
mod loading;
mod menu;
mod pause;
mod perf;
mod player;
mod precip;
mod remote;
mod sea;
mod settings;
mod shore;
mod sky;
mod stars;
mod textures;
mod theme;
mod tiles;
mod underwater;
mod volumetric;
mod weather;

use std::path::PathBuf;
use std::sync::Arc;

use bevy::prelude::*;
use bevy::render::view::window::screenshot::{Screenshot, save_to_disk};
use bevy::window::PresentMode;
use bevy_egui::{EguiPlugin, EguiPrimaryContextPass};
use clap::Parser;
use nascio_core::consts::WORLD_SIZE_F64;
use nascio_core::coords::{BlockPos, WorldPos};
use nascio_voxel::{DEV_OVERRIDE_MARK, DeltaStore, GenConfig, Terrain};
use nascio_worldgen::world_io::World;

use fly::{FlyCam, FlySettings, RenderOrigin};

#[derive(Parser, Debug)]
#[command(about = "Nascio world viewer")]
struct Args {
    /// World directory (from `nascio-worldgen generate`), read only by local flight (`--fly`,
    /// `--bench`) and written by `--generate`. Connected, everything comes from the server.
    #[arg(default_value = "out/world-nascio_dev_2026")]
    world: PathBuf,
    /// Fly over the local world without a server (development).
    #[arg(long)]
    fly: bool,
    /// Camera position `x,z` (height: 60 m above ground) or `x,y,z` (may be underground).
    #[arg(long, value_delimiter = ',')]
    pos: Option<Vec<f64>>,
    /// Heading from north towards east, degrees.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    yaw: f64,
    /// Pitch, degrees (negative looks down).
    #[arg(long, default_value_t = -15.0, allow_hyphen_values = true)]
    pitch: f64,
    /// Camera speed, m/s.
    #[arg(long, default_value_t = 40.0)]
    speed: f64,
    /// Chunk view distance, m (default: the saved setting, else 512 m).
    #[arg(long)]
    view_distance: Option<f32>,
    /// Fixed local solar hour for lighting, local world only (default: real time).
    #[arg(long)]
    hour: Option<f64>,
    /// Day of the year (0..365) for the 3D sky, local world only (default: real time).
    #[arg(long)]
    day: Option<f64>,
    /// Disable the sun shadows.
    #[arg(long)]
    no_shadows: bool,
    /// Disable the horizon.
    #[arg(long)]
    no_horizon: bool,
    /// Horizon resolution: low (cells of 16 m), high (8 m) or ultra (4 m) (default: the saved
    /// setting, else low).
    #[arg(long)]
    horizon_quality: Option<horizon::HorizonQuality>,
    /// Clouds: low (flat layers), medium or high (volumetric) (default: the saved setting,
    /// else high).
    #[arg(long)]
    cloud_quality: Option<volumetric::CloudQuality>,
    /// Anti-aliasing: off, fxaa, smaa, msaa2, msaa4 or msaa8 (default: the saved setting, else
    /// msaa4).
    #[arg(long)]
    anti_aliasing: Option<settings::AntiAliasing>,
    /// Force the weather cloud cover everywhere, 0 to 1 (captures; default: the climate).
    #[arg(long)]
    clouds: Option<f64>,
    /// Force the precipitation everywhere, mm per game day (captures; default: the weather).
    #[arg(long)]
    rain: Option<f64>,
    /// With `--rain`: share falling as snow, 0 to 1 (default 0).
    #[arg(long)]
    snow: Option<f64>,
    /// Force the wind over the water, `speed,towards`: m/s, and degrees from north towards
    /// east (default 5 m/s towards 60°; the F3 panel changes it).
    #[arg(long, value_delimiter = ',')]
    wind: Option<Vec<f64>>,
    /// Show the shore field instead of the surface: off, distance, depth or direction
    /// (checks; the F3 panel changes it).
    #[arg(long)]
    shore_debug: Option<String>,
    /// Capture the window once the scene is loaded, then quit.
    #[arg(long)]
    screenshot: Option<PathBuf>,
    /// TOML file with a `[voxel]` section overriding chunk generation parameters (needs
    /// `--dev-override`: it changes the world's chunks).
    #[arg(long)]
    voxel_config: Option<PathBuf>,
    /// Allow `--voxel-config`. Deltas are then kept in memory and every output (window
    /// title, screenshot, benchmark files) is marked `DEV-OVERRIDE`.
    #[arg(long)]
    dev_override: bool,
    /// TOML file with a `[render]` section (display curvature radius…).
    #[arg(long)]
    render_config: Option<PathBuf>,
    /// Display curvature radius `R_vis`, m (render only; 0: flat). Overrides `--render-config`.
    #[arg(long)]
    curvature_radius: Option<f64>,
    /// Borderless fullscreen.
    #[arg(long)]
    fullscreen: bool,
    /// Disable vsync (measure the real frame cost).
    #[arg(long)]
    no_vsync: bool,
    /// Connect at once to this server (`ip`, `ip:port`), without the menu.
    #[arg(long)]
    connect: Option<String>,
    /// Server certificate (DER). Default: the one the server gives with its answer to the
    /// scan probe, pinned at the first connection to an address (`--known-servers`).
    #[arg(long)]
    cert: Option<PathBuf>,
    /// Certificates pinned by server address.
    #[arg(long, default_value = "out/client/known_servers.toml")]
    known_servers: PathBuf,
    /// Account name (created on first use if the server allows it). Default: the saved one.
    #[arg(long)]
    name: Option<String>,
    /// Account secret (at least 8 characters). Default: the saved one.
    #[arg(long)]
    secret: Option<String>,
    /// Log in with this token from the site (`site token … --name <name>`) instead of the
    /// secret, which servers keep for administrators.
    #[arg(long)]
    token: Option<String>,
    /// Run a scripted benchmark path (TOML, see `bench/default.toml`), then quit.
    /// Implies the 3D mode, 1920x1080, no vsync and the file's settings.
    #[arg(long)]
    bench: Option<PathBuf>,
    /// Benchmark output: one CSV line per frame, plus a `.summary.txt` next to it.
    #[arg(long, default_value = "out/bench.csv")]
    bench_out: PathBuf,
    /// Generate world SEED into the world directory with a progress window, then quit.
    #[arg(long, value_name = "SEED")]
    generate: Option<String>,
    /// With `--generate`: resolution divisor (1, 5 or 25).
    #[arg(long, default_value_t = 1)]
    scale: u32,
    /// With `--generate`: TOML file overriding generation parameters.
    #[arg(long)]
    world_config: Option<PathBuf>,
    /// Folder of the block textures (`<block>.png`, `_side`, `_top`, `_bottom`, `_end`); default:
    /// `textures/` next to the executable; missing: the block colours.
    #[arg(long, default_value_os_t = textures::default_dir())]
    textures: PathBuf,
    /// With `--generate`: deposit catalogue (default: config/deposits.toml, else built in).
    #[arg(long)]
    deposits: Option<PathBuf>,
}

/// The menu (and its connection dialog), then the 3D view.
#[derive(States, Default, Clone, Copy, Eq, PartialEq, Hash, Debug)]
pub enum Mode {
    #[default]
    Menu,
    Fly,
}

fn main() {
    let args = Args::parse();
    if let Err(e) = run(args) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(mut args: Args) -> anyhow::Result<()> {
    if let Some(seed) = args.generate {
        return generating::run(
            seed,
            args.scale,
            args.world_config.clone(),
            args.deposits.clone(),
            args.world.clone(),
            args.screenshot.clone(),
        );
    }
    let bench_file = args
        .bench
        .as_deref()
        .map(bench::BenchFile::load)
        .transpose()?;
    if let Some(b) = &bench_file {
        args.fly = true;
        args.no_vsync = true;
        args.no_horizon = false;
        args.view_distance = Some(b.view_distance_m.unwrap_or(fly::VIEW_MAX));
        if b.horizon_quality.is_some() {
            args.horizon_quality = b.horizon_quality;
        }
        if b.cloud_quality.is_some() {
            args.cloud_quality = b.cloud_quality;
        }
        args.hour = Some(b.hour.unwrap_or(10.0));
        if b.day.is_some() {
            args.day = b.day;
        }
        if b.clouds.is_some() {
            args.clouds = b.clouds;
        }
        if b.curvature_radius_m.is_some() {
            args.curvature_radius = b.curvature_radius_m;
        }
        let w = &b.waypoint[0];
        args.pos = Some(vec![w.x, w.z]);
    }
    anyhow::ensure!(
        !(args.fly && args.connect.is_some()),
        "--fly flies over a local world: it does not go with --connect"
    );
    let gen_cfg = GenConfig::load(args.voxel_config.as_deref(), args.dev_override)?;
    if let Some(p) = args.screenshot.take() {
        args.screenshot = Some(gen_cfg.mark_path(p));
    }
    args.bench_out = gen_cfg.mark_path(args.bench_out.clone());
    let mut render_cfg = match &args.render_config {
        Some(p) => curvature::RenderConfig::from_toml(&std::fs::read_to_string(p)?)?,
        None => curvature::RenderConfig::default(),
    };
    if let Some(r) = args.curvature_radius {
        render_cfg.curvature_radius_m = r;
    }
    // The local world only for local flight: connected, everything comes from the server.
    let mut local = if args.fly {
        Some(LocalWorld::load(&args.world, &gen_cfg)?)
    } else {
        None
    };
    let god = god::God::new();

    let (x, z, y) = match args.pos.as_deref() {
        Some([x, z]) => (*x, *z, None),
        Some([x, y, z]) => (*x, *z, Some(*y)),
        _ => (WORLD_SIZE_F64 / 2.0, WORLD_SIZE_F64 / 2.0, None),
    };
    let ground = local
        .as_ref()
        .map_or(0.0, |l| l.terrain.height(x, z).max(0.0));
    // An explicit height may be underground (HUD checks); the default stays above it.
    // Connected, the server's spawn point replaces it.
    let y = y.unwrap_or(ground + 60.0);
    let cam = FlyCam {
        pos: WorldPos::new(x, y, z),
        yaw: args.yaw.to_radians(),
        pitch: args.pitch.to_radians(),
        speed: args.speed.clamp(fly::SPEED_MIN, fly::SPEED_MAX),
        // A capture ignores the keyboard and the mouse (reproducible pictures).
        scripted: args.screenshot.is_some(),
    };
    // Saved settings, then the command line on top (not saved). Benchmarks and captures keep
    // the defaults: reproducible runs.
    let saved = if bench_file.is_some() || args.screenshot.is_some() {
        settings::Saved::default()
    } else {
        settings::Saved::load()
    };
    let mut settings = FlySettings {
        fixed_hour: args.hour,
        fixed_day: args.day,
        fixed_clouds: args.clouds.map(|c| c.clamp(0.0, 1.0)),
        fixed_precip: args
            .rain
            .map(|p| (p.max(0.0), args.snow.unwrap_or(0.0).clamp(0.0, 1.0))),
        ..default()
    };
    saved.apply(&mut settings);
    if let Some(v) = args.view_distance {
        settings.view_distance_m = v.clamp(fly::VIEW_MIN, fly::VIEW_MAX);
    }
    if args.render_config.is_some() || args.curvature_radius.is_some() {
        settings.curvature_radius_m = render_cfg.radius();
    }
    if args.render_config.is_some() {
        settings.foliage_cutout_chunks = render_cfg.foliage_cutout_chunks;
        settings.lod_distances_m = render_cfg.lod_distances_m;
        settings.lod_view_fractions = render_cfg.lod_view_fractions;
        settings.lod_cell8_m = render_cfg.lod_cell8_m;
        settings.region_from_m = render_cfg.region_from_m;
        settings.ahead = render_cfg.ahead;
        if let Some(d) = render_cfg.shadow_distance_m {
            settings.shadow_distance_m = d.clamp(fly::SHADOW_MIN, fly::SHADOW_MAX);
        }
    }
    settings.horizon &= !args.no_horizon;
    if let Some(q) = args.horizon_quality {
        settings.horizon_quality = q;
    }
    if let Some(a) = args.anti_aliasing {
        settings.anti_aliasing = a;
    }
    if let Some(q) = args.cloud_quality {
        settings.cloud_quality = q;
    }
    settings.shadows &= !args.no_shadows;
    settings.vsync &= !args.no_vsync;
    settings.fullscreen |= args.fullscreen;

    let login = menu::Login {
        name: args.name.clone().unwrap_or_else(|| saved.name.clone()),
        auth: match &args.token {
            Some(t) => nascio_client::Auth::Token(t.trim().to_owned()),
            None => nascio_client::Auth::Secret(
                args.secret.clone().unwrap_or_else(|| saved.secret.clone()),
            ),
        },
        cert: args.cert.clone(),
        known: args.known_servers.clone(),
    };
    let mut cam = cam;
    let remote = match &args.connect {
        Some(addr) => {
            anyhow::ensure!(
                !login.name.trim().is_empty(),
                "no account name: give --name (or connect once from the menu)"
            );
            let r = menu::connect(addr, &login)?;
            // Only the columns the server sends can be shown, and a column is meshed once its
            // neighbours arrived: keep one column inside the radius.
            settings.view_distance_m = settings
                .view_distance_m
                .min((r.radius_m - remote::VIEW_MARGIN_M) as f32);
            // The server gives the feet; the camera is at the eyes.
            let eyes = nascio_physics::PlayerParams::default().eye_height;
            cam.pos = WorldPos::new(r.spawn[0], r.spawn[1] + eyes, r.spawn[2]);
            info!("connected to {addr}, columns within {} m", r.radius_m);
            Some(r)
        }
        None => None,
    };

    let horizon_cfg =
        horizon::HorizonConfig::for_view(settings.view_distance_m, settings.horizon_quality);
    for q in horizon::HorizonQuality::ALL {
        horizon::check_layout(&horizon::HorizonConfig::for_view(fly::VIEW_MAX, q));
        horizon::check_layout(&horizon::HorizonConfig::for_view(fly::VIEW_MIN, q));
    }

    let mut window = Window {
        title: match &args.connect {
            Some(a) => format!("Nascio — server {a}"),
            None if local.is_some() => {
                format!("{}Nascio — {}", gen_cfg.mark(), args.world.display())
            }
            None => "Nascio".to_owned(),
        },
        present_mode: if settings.vsync {
            PresentMode::AutoVsync
        } else {
            PresentMode::AutoNoVsync
        },
        ..default()
    };
    if bench_file.is_some() || args.screenshot.is_some() {
        // Exactly 1920x1080 physical pixels whatever the desktop scaling.
        window.resolution =
            bevy::window::WindowResolution::new(1920, 1080).with_scale_factor_override(1.0);
    }
    if settings.fullscreen {
        window.mode =
            bevy::window::WindowMode::BorderlessFullscreen(bevy::window::MonitorSelection::Primary);
    }

    let mut wind = sea::SeaWind::default();
    match args.wind.as_deref() {
        None => {}
        Some([speed, towards]) => {
            wind.speed_m_s = speed.clamp(0.0, sea::WIND_MAX_M_S);
            wind.towards_deg = towards.rem_euclid(360.0);
            wind.from_weather = false;
        }
        Some(_) => anyhow::bail!("--wind takes speed,towards (m/s, degrees)"),
    }
    let shore_debug = match args.shore_debug.as_deref() {
        None => shore::ShoreDebug::Off,
        Some(s) => shore::ShoreDebug::parse(s).ok_or_else(|| {
            anyhow::anyhow!("--shore-debug takes off, distance, depth or direction")
        })?,
    };

    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin {
        primary_window: Some(window),
        ..default()
    }))
    .add_plugins(EguiPlugin::default())
    // The primary context is put on the main camera in `setup`: left automatic, egui may
    // take the first camera it sees, the aurora camera, and draw the menus off screen.
    .insert_resource(bevy_egui::EguiGlobalSettings {
        auto_create_primary_context: false,
        ..default()
    })
    .add_plugins(curvature::CurvaturePlugin)
    .add_plugins(underwater::UnderwaterPlugin)
    .insert_resource(render_cfg.underwater)
    .insert_resource(render_cfg.sea)
    .insert_resource(render_cfg.precipitation)
    .add_plugins(precip::PrecipPlugin)
    .insert_resource(volumetric::CloudsBase(render_cfg.clouds))
    .insert_resource(settings.cloud_quality.apply(&render_cfg.clouds))
    .add_plugins(volumetric::VolumetricPlugin)
    .insert_resource(wind)
    .insert_resource(sea::SeaState::new(&render_cfg.sea, &wind))
    .insert_resource(shore::InitialDebug(shore_debug))
    .add_plugins(sky::SkyPlugin)
    .init_resource::<weather::Weather>()
    .insert_resource(ClimateSource(
        local
            .as_mut()
            .and_then(|l| Some((l.climate.take()?, l.terrain.clone()))),
    ))
    .add_plugins(perf::PerfPlugin)
    .init_state::<Mode>()
    .insert_resource(menu::Menu::new(login, saved.address.clone()))
    .insert_resource(saved)
    .init_resource::<chat::ChatBox>()
    .init_resource::<pause::Pause>()
    .init_resource::<player::Life>()
    .insert_resource(cam)
    .insert_resource(settings)
    .insert_resource(
        local
            .as_ref()
            .map_or_else(fly::WorldInfo::unknown, |l| l.info.clone()),
    )
    .insert_resource(fly::Workers::new())
    .insert_resource(fly::Streamer::new())
    .insert_resource(god)
    .init_resource::<god::Icons>()
    .insert_resource(horizon::Horizon::new(
        horizon_cfg,
        horizon::WaterColors::new(
            local
                .as_ref()
                .map_or(&nascio_chunk::Blocks::builtin(), |l| {
                    l.terrain.blocks().table()
                }),
        ),
    ))
    .insert_resource(RenderOrigin(BlockPos::new(0, 0, 0)))
    .insert_resource(textures::TextureDir(args.textures.clone()))
    .insert_resource(ClearColor(Color::srgb(0.45, 0.64, 0.9)))
    .init_resource::<fly::UiCapture>()
    // The debug panel (F3) is open at once in local flight (development).
    .insert_resource(fly::HudState {
        shown: args.fly,
        ..default()
    })
    .init_resource::<horizon::HorizonStats>()
    .init_resource::<loading::Loading>()
    .add_systems(
        Startup,
        (
            setup,
            sky::setup_sky,
            precip::setup_precip,
            volumetric::setup_clouds,
        )
            .chain(),
    )
    .add_systems(
        EguiPrimaryContextPass,
        (
            theme::install_fonts,
            menu::menu_ui.run_if(in_state(Mode::Menu)),
            (
                god::god_ui,
                fly::hud,
                sea::sea_ui,
                loading::loading_ui,
                chat::chat_ui,
                player::life_ui,
                pause::pause_ui,
                menu::disconnected_ui,
            )
                .chain()
                .run_if(in_state(Mode::Fly)),
        ),
    )
    .add_systems(
        Update,
        (
            settings::toggle_fullscreen.before(fly::apply_window),
            fly::apply_window,
            fly::apply_anti_aliasing,
            volumetric::apply_cloud_quality,
            (
                pause::pause_input,
                fly::fly_input,
                player::walk,
                god::god_input,
                remote::remote_sync,
                remote::ask_view_radius,
                fly::stream_chunks,
                horizon::update_horizon,
                loading::track_loading,
                fly::column_visibility,
                (fly::place_camera, underwater::detect_submersion).chain(),
                player::field_of_view,
                remote::draw_players,
                (weather::update_weather_map, sky::update_sky_state),
                (
                    sky::update_light_and_clear,
                    precip::update_precip,
                    sea::follow_weather_wind,
                ),
                sky::update_sky,
                sky::update_aurora_camera,
                sky::update_star_limit,
                (
                    (sea::update_sea, shore::update_shore, curvature::sync_curved).chain(),
                    underwater::sync_underwater,
                    volumetric::sync_clouds,
                ),
                curvature::sync_foliage_shadows,
            )
                .chain()
                .run_if(in_state(Mode::Fly)),
        )
            .chain(),
    )
    .add_systems(
        Update,
        (textures::adopt_remote_textures, adopt_remote)
            .chain()
            .run_if(resource_added::<remote::Remote>)
            .before(pause::pause_input),
    )
    .add_systems(
        OnEnter(Mode::Fly),
        (fly::reset_visibility, loading::reset_loading),
    )
    .add_systems(Last, leave_on_exit.after(bevy::window::ExitSystems))
    .add_systems(
        OnEnter(Mode::Menu),
        (menu::leave_game, remote::clear_players, player::reset_life),
    );
    if let Some(l) = local {
        app.insert_resource(fly::SharedTerrain(l.terrain.clone()))
            .insert_resource(fly::SharedDeltas(Arc::new(l.deltas)))
            .insert_resource(god::BlockTable(Arc::new(
                l.terrain.blocks().table().clone(),
            )))
            .insert_resource(tiles::TileStore::new(tiles::TileSource::Local(l.terrain)));
    }
    if args.fly || remote.is_some() {
        app.insert_state(Mode::Fly);
    }
    if let Some(r) = remote {
        app.insert_resource(r);
    }
    if let Some(file) = bench_file {
        let opt = |v: Option<f64>| v.map_or_else(|| "real".to_owned(), |v| format!("{v}"));
        let settings = format!(
            "view {} m, horizon {:?}, clouds quality {:?}, hour {}, day {}, clouds {}, shadows {}, foliage cutout {} chunks, curvature {} m, shadow distance {} m, lod {:?} m or {:?} of the view, cells of 8 from {} m, regions from {} m",
            args.view_distance.unwrap_or(fly::VIEW_MAX),
            args.horizon_quality.unwrap_or_default(),
            args.cloud_quality.unwrap_or_default(),
            opt(args.hour),
            opt(args.day),
            args.clouds
                .map_or_else(|| "climate".to_owned(), |c| format!("{c}")),
            if args.no_shadows { "off" } else { "on" },
            render_cfg.foliage_cutout_chunks,
            render_cfg.curvature_radius_m,
            render_cfg.shadow_distance_m.unwrap_or(fly::SHADOW_MAX),
            render_cfg.lod_distances_m,
            render_cfg.lod_view_fractions,
            render_cfg.lod_cell8_m,
            render_cfg.region_from_m,
        );
        app.insert_resource(bench::Bench::new(file, args.bench_out.clone(), settings))
            .add_systems(
                Update,
                bench::drive
                    .before(fly::fly_input)
                    .run_if(in_state(Mode::Fly)),
            )
            .add_systems(Last, bench::record.after(perf::end_frame));
    }
    if let Some(path) = args.screenshot {
        app.insert_resource(AutoScreenshot {
            path,
            frame: 0,
            settled: 0,
            shot_at: None,
        })
        .add_systems(Last, auto_screenshot);
    }
    app.run();
    Ok(())
}

/// The local world's climate layers and terrain, kept for the 3D sky until [`setup`] builds
/// [`sky::ClimateMaps`] (`None` in network mode: clear skies until [`adopt_remote`]).
#[derive(Resource)]
struct ClimateSource(Option<(World, Arc<Terrain>)>);

/// The local world of `--fly`: terrain, deltas, climate layers and settings.
struct LocalWorld {
    terrain: Arc<Terrain>,
    deltas: DeltaStore,
    /// Taken by [`ClimateSource`].
    climate: Option<World>,
    info: fly::WorldInfo,
}

impl LocalWorld {
    fn load(dir: &std::path::Path, gen_cfg: &GenConfig) -> anyhow::Result<Self> {
        let world = World::load(dir).map_err(|e| {
            anyhow::anyhow!(
                "cannot load world from {}: {e:#}\ngenerate one first: cargo run -p nascio-worldgen --release -- generate --seed nascio_dev_2026 --scale 1",
                dir.display()
            )
        })?;
        let fingerprint = gen_cfg.fingerprint(&world);
        let delta_cfg = nascio_voxel::DeltaConfig {
            palette_above: gen_cfg.voxel.delta_palette_above,
            ..Default::default()
        };
        let terrain = Arc::new(Terrain::from_world(&world, gen_cfg.voxel.clone())?);
        // Player modifications (god mode), `world-<seed>/deltas/`. Deltas of another world are
        // left untouched: edits then stay in memory, as under `--dev-override` (other chunks).
        let opened = if gen_cfg.dev_override {
            Err(anyhow::anyhow!(
                "{DEV_OVERRIDE_MARK}: chunks differ from the world's"
            ))
        } else {
            DeltaStore::open(
                &dir.join("deltas"),
                nascio_worldgen::config::GENERATOR_VERSION,
                &fingerprint,
                terrain.blocks(),
                delta_cfg.clone(),
            )
        };
        let deltas = match opened {
            Ok((d, warnings)) => {
                for w in warnings {
                    warn!("deltas: {w}");
                }
                d
            }
            Err(e) => {
                error!("deltas not loaded, edits will not be saved: {e:#}");
                DeltaStore::new(
                    nascio_worldgen::config::GENERATOR_VERSION,
                    "",
                    terrain.blocks(),
                    delta_cfg,
                )
            }
        };
        // Cloud, snow, temperature, humidity, precipitation and wind harmonics, the diurnal
        // range and the fine elevation (snow line, weather) for the 3D mode.
        let climate = World {
            config: world.config.clone(),
            layers: world
                .layers
                .iter()
                .filter(|l| {
                    [
                        "cloud_cover_",
                        "snow_fraction_",
                        "temperature_",
                        "humidity_",
                        "precipitation_",
                        "wind_u_",
                        "wind_v_",
                    ]
                    .iter()
                    .any(|p| l.name.starts_with(p))
                        || l.name == "elevation"
                        || l.name == "diurnal_range"
                })
                .cloned()
                .collect(),
            files: Default::default(),
        };
        let info = fly::WorldInfo {
            astro: world.config.astro,
            clock: world.config.clock,
            seed: Some(world.config.seed.to_string()),
            lapse_rate_c_per_m: world.config.climate.lapse_rate_c_per_m,
            atmosphere: world.config.atmosphere,
            geotherm: world.config.geotherm,
            server_time: None,
        };
        Ok(Self {
            terrain,
            deltas,
            climate: Some(climate),
            info,
        })
    }
}

/// The game ends (Quitter, window closed): the server is told, so the player leaves its map
/// and its list at once.
fn leave_on_exit(mut exit: MessageReader<AppExit>, remote: Option<Res<remote::Remote>>) {
    if exit.read().next().is_some()
        && let Some(r) = remote
    {
        r.disconnect();
    }
}

/// Once connected: the server's sky, climate, far ground, block table and horizon tiles
/// replace the placeholders of the network mode.
#[allow(clippy::too_many_arguments)]
fn adopt_remote(
    mut commands: Commands,
    remote: Res<remote::Remote>,
    mut maps: ResMut<sky::ClimateMaps>,
    ground: Res<sky::GroundAlbedo>,
    mut images: ResMut<Assets<Image>>,
    mut horizon: ResMut<horizon::Horizon>,
    mut god: ResMut<god::God>,
) {
    let sky = &remote.sky;
    commands.insert_resource(fly::WorldInfo {
        server_time: Some(remote.time.clone()),
        ..fly::WorldInfo::from_sky(&sky.world)
    });
    match sky.climate.decode() {
        Ok(c) => maps.replace(sky::ClimateParts::from_sky(c), &mut images),
        Err(e) => error!("the server's climate: {e:#}"),
    }
    match sky.weather_model() {
        Ok(m) => commands.insert_resource(weather::Weather(Some(Arc::new(m)))),
        Err(e) => error!("the server's weather: {e:#}"),
    }
    ground.replace(&sky.ground, &mut images);
    horizon.set_colors(horizon::WaterColors::new(&remote.blocks));
    commands.insert_resource(tiles::TileStore::new(tiles::TileSource::Remote(
        (*remote).clone(),
    )));
    commands.insert_resource(god::BlockTable(remote.blocks.clone()));
    god.reset();
}

#[allow(clippy::too_many_arguments)]
fn setup(
    mut commands: Commands,
    source: Res<ClimateSource>,
    mut images: ResMut<Assets<Image>>,
    mut buffers: ResMut<Assets<bevy::render::storage::ShaderBuffer>>,
    mut materials: ResMut<Assets<curvature::CurvedMaterial>>,
    texture_dir: Res<textures::TextureDir>,
    terrain: Option<Res<fly::SharedTerrain>>,
    shore_debug: Res<shore::InitialDebug>,
    clouds_cfg: Res<volumetric::CloudsConfig>,
) {
    let shore = shore::Shore::new(&mut images, shore_debug.0);
    let shore_handle = [
        shore.texture.clone(),
        shore.fetch_window.clone(),
        shore.fetch_world.clone(),
    ];
    commands.insert_resource(shore);
    // Local flight textures the world's blocks now; connected, the server's table gets them
    // (`textures::adopt_remote_textures`).
    let mut array = None;
    if let Some(t) = &terrain {
        let (blocks, image) = textures::textured(&texture_dir.0, t.0.blocks().table());
        commands.insert_resource(textures::RenderBlocks(Arc::new(blocks)));
        array = image;
    }
    let block_array = images.add(array.unwrap_or_else(textures::placeholder));
    commands.insert_resource(textures::BlockArray(block_array.clone()));
    if let Some((world, _)) = &source.0 {
        let started = std::time::Instant::now();
        match weather::from_world(world) {
            Ok(m) => {
                info!(
                    "weather calibrated in {:.1} s",
                    started.elapsed().as_secs_f64()
                );
                commands.insert_resource(weather::Weather(Some(Arc::new(m))));
            }
            Err(e) => error!("weather: {e:#}"),
        }
    }
    let (maps, ground) = match &source.0 {
        Some((world, terrain)) => (
            sky::ClimateMaps::new(sky::ClimateParts::from_world(world), &mut images),
            sky::GroundAlbedo::from_terrain(terrain, &mut images),
        ),
        None => (
            sky::ClimateMaps::new(sky::ClimateParts::clear(), &mut images),
            sky::GroundAlbedo::neutral(&mut images),
        ),
    };
    let ground_handle = ground.0.clone();
    commands.insert_resource(ground);
    let weather_map = weather::WeatherMap::new(&mut images);
    let cloud_shadow = volumetric::CloudShadow::new(&clouds_cfg, &mut images);
    let textures = curvature::CurvedTextures {
        climate: maps.texture.clone(),
        ground: ground_handle.clone(),
        blocks: block_array.clone(),
        shore: shore_handle.clone(),
        weather: weather_map.texture.clone(),
        wet: weather_map.wet.clone(),
        cloud_shadow: cloud_shadow.image.clone(),
    };
    commands.insert_resource(cloud_shadow);
    commands.insert_resource(weather_map);
    let frame = curvature::CurvedFrame::new(&mut buffers);
    let frame_handle = frame.0.clone();
    commands.insert_resource(frame);
    commands.insert_resource(maps);
    commands.remove_resource::<ClimateSource>();
    commands.spawn((
        // The underwater pass reads the depth of the main pass.
        Camera3d {
            depth_texture_usages: (bevy::render::render_resource::TextureUsages::RENDER_ATTACHMENT
                | bevy::render::render_resource::TextureUsages::TEXTURE_BINDING)
                .into(),
            ..default()
        },
        underwater::UnderwaterView::default(),
        Projection::from(PerspectiveProjection {
            // The player's field of view; `player::field_of_view` follows the setting.
            fov: player::FOV_DEFAULT_DEG.to_radians(),
            near: 0.1,
            far: 60_000.0,
            ..default()
        }),
        fly::FlyCamera,
        // The UI belongs to this camera, not to the aurora camera (sky.rs) that renders
        // into an image.
        bevy_egui::PrimaryEguiContext,
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 10_000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        fly::shadow_cascades(fly::SHADOW_MAX),
        Transform::default(),
        fly::Sun,
    ));
    let opaque = materials.add(curvature::material(
        StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.95,
            reflectance: 0.15,
            // The curved materials add their own haze (same air as the sky dome).
            fog_enabled: false,
            ..default()
        },
        frame_handle.clone(),
        textures.clone(),
    ));
    let water = materials.add(curvature::material(
        StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.15,
            reflectance: 0.4,
            alpha_mode: AlphaMode::Blend,
            fog_enabled: false,
            ..default()
        },
        frame_handle.clone(),
        textures.clone(),
    ));
    // Foliage: cut out by the alpha of its texture (`curvature.wesl`, and its prepass for the
    // shadows), not blended: no sorting, depth written. Opaque when "Ombres alpha" is off
    // (`curvature::sync_foliage_shadows`): solid shadows.
    let foliage = materials.add(curvature::material(
        StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.95,
            reflectance: 0.15,
            alpha_mode: AlphaMode::Mask(curvature::FOLIAGE_CUTOFF),
            fog_enabled: false,
            ..default()
        },
        frame_handle.clone(),
        textures.clone(),
    ));
    commands.insert_resource(fly::TerrainMaterials {
        opaque,
        foliage,
        water,
    });
    let horizon = materials.add(curvature::material(
        StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.95,
            reflectance: 0.15,
            double_sided: true,
            cull_mode: None,
            fog_enabled: false,
            ..default()
        },
        frame_handle.clone(),
        textures.clone(),
    ));
    commands.insert_resource(horizon::HorizonMaterial(horizon));
}

/// `--screenshot <file>`: capture once the scene has settled (everything in range loaded),
/// then quit.
#[derive(Resource)]
struct AutoScreenshot {
    path: PathBuf,
    frame: u32,
    settled: u32,
    shot_at: Option<u32>,
}

/// Frames the scene must stay fully loaded before the capture.
const SETTLE_FRAMES: u32 = 20;
/// Capture anyway after this many frames.
const MAX_SCREENSHOT_FRAMES: u32 = 30_000;
/// The capture waits at least this many frames: Bevy compiles the pipelines in the
/// background, and a mesh whose pipeline is not ready yet is not drawn (the relief's shader,
/// the largest, can take a few seconds).
const MIN_SCREENSHOT_FRAMES: u32 = 600;

fn auto_screenshot(
    mut commands: Commands,
    mut shot: ResMut<AutoScreenshot>,
    state: Res<State<Mode>>,
    streamer: Res<fly::Streamer>,
    horizon: Res<horizon::HorizonStats>,
    mut exit: MessageWriter<AppExit>,
) {
    shot.frame += 1;
    let loaded = match state.get() {
        Mode::Menu => true,
        Mode::Fly => streamer.missing == 0 && horizon.pending == 0,
    };
    shot.settled = if loaded { shot.settled + 1 } else { 0 };
    match shot.shot_at {
        None if (shot.settled >= SETTLE_FRAMES && shot.frame >= MIN_SCREENSHOT_FRAMES)
            || shot.frame >= MAX_SCREENSHOT_FRAMES =>
        {
            // What the capture shows, for comparisons (resident memory: Linux only).
            let rss = std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|s| {
                    s.lines()
                        .find_map(|l| l.strip_prefix("VmRSS:").map(|v| v.trim().to_owned()))
                })
                .unwrap_or_else(|| "?".to_owned());
            bevy::log::info!(
                "screenshot: {} columns ready, {} missing, {} k quads, {} entities, resident memory {rss}",
                streamer.ready_columns,
                streamer.missing,
                streamer.quads / 1000,
                streamer.entities
            );
            commands
                .spawn(Screenshot::primary_window())
                .observe(save_to_disk(shot.path.clone()));
            shot.shot_at = Some(shot.frame);
        }
        Some(f) if shot.frame >= f + 10 => {
            exit.write(AppExit::Success);
        }
        _ => {}
    }
}
