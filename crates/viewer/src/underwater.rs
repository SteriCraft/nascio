//! The view under water (render only).
//!
//! - [`detect_submersion`]: once per frame, the block at the eyes; in water, the column is
//!   climbed to the last water block, whose top is the surface: the eye depth `e`. A column
//!   not held counts as dry.
//! - [`refracted_fov`]: under water the view narrows at once (no smoothing, author's
//!   decision), as through a flat mask: `tan(fov/2)` divided by the refractive index.
//! - A full-screen pass (`underwater.wesl`), before the tone mapping, reads the depth of the
//!   main pass and darkens and blues every pixel by the path of its light under water: from
//!   the surface down to the fragment, then from the fragment to the eye (cut where the ray
//!   leaves through the surface), plus the light the water scatters along the ray. Seen from
//!   below, the surface shows the outside only within Snell's window; beyond it, it mirrors the
//!   water. The surface is taken flat at the level above the eye.
//! - The surface seen from below is animated: a sum of travelling waves (integer wave vectors
//!   over a tile of [`WAVE_TILE_M`], so the pattern wraps with the torus, and frequencies that
//!   loop over [`ANIM_PERIOD_S`]) bends the light through it: the edge of Snell's window
//!   trembles, the outside is distorted, the sun glints on the crests. Shafts of sunlight come
//!   down from the surface, bright where its longer waves focus the light (a short ray march
//!   along the view ray, without the relief's shadows).

use bevy::asset::embedded_asset;
use bevy::core_pipeline::{
    Core3dSystems, FullscreenShader, schedule::Core3d, tonemapping::tonemapping,
};
use bevy::prelude::*;
use bevy::render::GpuResourceAppExt;
use bevy::render::{
    Render, RenderApp, RenderStartup, RenderSystems,
    diagnostic::RecordDiagnostics,
    extract_component::{
        ComponentUniforms, DynamicUniformIndex, ExtractComponent, ExtractComponentPlugin,
        UniformComponentPlugin,
    },
    render_resource::{
        BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
        CachedRenderPipelineId, ColorTargetState, ColorWrites, FragmentState, Operations,
        PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor,
        Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages, ShaderType,
        SpecializedRenderPipeline, SpecializedRenderPipelines, TextureFormat, TextureSampleType,
        binding_types::{
            sampler, texture_2d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer,
        },
    },
    renderer::{RenderContext, RenderDevice, ViewQuery},
    view::{
        ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniform, ViewUniformOffset,
        ViewUniforms,
    },
};
use nascio_core::coords::BlockPos;
use serde::Deserialize;

use crate::fly::{FlyCam, FlyCamera, FlySettings};

const SHADER: &str = "embedded://nascio_viewer/underwater.wesl";
/// Highest column of water climbed to find the surface, blocks.
const SURFACE_SEARCH: i32 = 512;
/// Side of the tile the waves repeat over, m (divides the world, `underwater.wesl` has the
/// same constant).
pub const WAVE_TILE_M: f64 = 200.0;
/// The waves' motion repeats after this time, s (`underwater.wesl` has the same constant).
pub const ANIM_PERIOD_S: f64 = 360.0;
/// Number of waves of the surface (`underwater.wesl` has the same constant).
pub const WAVES: usize = 20;
/// Wavelength of the longest wave, m; each next one is [`WAVE_RATIO`] times shorter
/// (6 m down to 0.15 m).
const LONGEST_WAVE_M: f64 = 6.0;
const WAVE_RATIO: f64 = 0.8236;

/// The surface's waves, longest first: wave vector (rad/m) in x and y, angular frequency
/// (rad/s) in z. Each turns by the golden angle from the previous one; its whole number of
/// crests across the tile keeps it periodic, its frequency is deep water's √(g k) times
/// `speed`, rounded to a whole number of turns per [`ANIM_PERIOD_S`], so the motion loops.
/// Swell, then the waves that make the shafts, ripples, and capillary waves that break the sun
/// into glints.
pub fn waves(speed: f32) -> [Vec4; WAVES] {
    use std::f64::consts::TAU;
    std::array::from_fn(|i| {
        let crests = WAVE_TILE_M / (LONGEST_WAVE_M * WAVE_RATIO.powi(i as i32));
        let a = i as f64 * 2.399_963_2;
        let n = [(crests * a.cos()).round(), (crests * a.sin()).round()];
        let k = [n[0] * TAU / WAVE_TILE_M, n[1] * TAU / WAVE_TILE_M];
        let omega = (9.81 * k[0].hypot(k[1])).sqrt() * f64::from(speed.max(0.0));
        let turns = (omega * ANIM_PERIOD_S / TAU).round();
        Vec4::new(
            k[0] as f32,
            k[1] as f32,
            (turns * TAU / ANIM_PERIOD_S) as f32,
            0.0,
        )
    })
}

/// Look of the water seen from inside (`--render-config`, `[render.underwater]`).
#[derive(Resource, Clone, Copy, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UnderwaterConfig {
    /// Extinction of light in water per channel (red, green, blue), 1/m: red goes first,
    /// blue last. 0.10 /m for blue lets one see about 40 m (author's choice).
    pub extinction_per_m: [f32; 3],
    /// Attenuation of the daylight going down, per channel, 1/m: smaller than the extinction
    /// of a view ray, since most of the light the water scatters keeps going down. It darkens
    /// what lies deep and the water itself as the eye goes down.
    pub light_extinction_per_m: [f32; 3],
    /// Linear colour of an endless horizontal view just under the surface in full daylight.
    pub scatter_color: [f32; 3],
    /// Refractive index of water: narrows the view and sets Snell's window.
    pub refractive_index: f32,
    /// Seen from below, the surface shows the outside only within Snell's window.
    pub snell_window: bool,
    /// Slope of each of the surface's waves seen from below (0: a still, flat surface).
    pub wave_slope: f32,
    /// Brightness of the sun's glints on the surface seen from below (0: none).
    pub sparkle_strength: f32,
    /// Scattering of sunlight into the shafts, relative to `scatter_color`, 1/m (0: none).
    pub shaft_strength: f32,
    /// Speed of the surface's waves, relative to deep water's (author's choice: 3 times
    /// slower).
    pub wave_speed: f32,
    /// Depth over which the shafts fade, relative to the daylight's own fading (author's
    /// choice: twice shorter).
    pub shaft_length: f32,
}

impl Default for UnderwaterConfig {
    fn default() -> Self {
        Self {
            extinction_per_m: [0.40, 0.14, 0.10],
            light_extinction_per_m: [0.30, 0.07, 0.045],
            scatter_color: [0.02, 0.09, 0.16],
            refractive_index: 1.33,
            snell_window: true,
            wave_slope: 0.045,
            sparkle_strength: 4.0,
            shaft_strength: 0.15,
            wave_speed: 1.0 / 3.0,
            shaft_length: 0.5,
        }
    }
}

/// Where the eyes are: in water, and how deep below its surface.
#[derive(Resource, Default, Debug)]
pub struct Submersion {
    /// Depth of the eyes below the surface above them, m; `None` out of water.
    pub depth_m: Option<f64>,
    /// The eyes went in or out of the water this frame (the field of view jumps).
    pub changed: bool,
}

/// Depth of an eye at height `eye_y` below the surface of the water around it, m: `None`
/// when its block is not water (or not known). `water(y)` tells whether the block at height
/// `y` of the eye's column is water (`None`: not known, taken as the surface).
pub fn eye_depth(eye_y: f64, mut water: impl FnMut(i32) -> Option<bool>) -> Option<f64> {
    let by = eye_y.floor() as i32;
    if water(by) != Some(true) {
        return None;
    }
    let mut top = by + 1;
    while top - by < SURFACE_SEARCH && water(top) == Some(true) {
        top += 1;
    }
    Some(f64::from(top) - eye_y)
}

/// Pressure gained per metre under water, hPa: 1 bar every 10 m (author's decision).
pub const WATER_HPA_PER_M: f64 = 100.0;

/// Pressure `depth` metres under a water surface where the air is at `surface_hpa`.
pub fn water_pressure_hpa(surface_hpa: f64, depth: f64) -> f64 {
    surface_hpa + WATER_HPA_PER_M * depth.max(0.0)
}

/// Vertical field of view seen through a flat mask under water of refractive index `n`.
pub fn refracted_fov(fov: f32, n: f32) -> f32 {
    2.0 * ((0.5 * fov).tan() / n.max(1.0)).atan()
}

/// Once per frame, after the camera moved: is the eye in water, how deep.
pub fn detect_submersion(
    cam: Res<FlyCam>,
    table: Option<Res<crate::god::BlockTable>>,
    remote: Option<Res<crate::remote::Remote>>,
    terrain: Option<Res<crate::fly::SharedTerrain>>,
    deltas: Option<Res<crate::fly::SharedDeltas>>,
    mut god: ResMut<crate::god::God>,
    mut sub: ResMut<Submersion>,
) {
    let water_id = table.and_then(|t| t.0.id("water"));
    let b = cam.pos.block();
    let (x, z) = (nascio_core::torus::wrap(b.x), nascio_core::torus::wrap(b.z));
    let depth = water_id.and_then(|w| {
        let at = |y: i32| BlockPos::new(x, y, z);
        if let Some(r) = &remote {
            eye_depth(cam.pos.y, |y| r.block(at(y)).map(|id| id == w))
        } else if let (Some(t), Some(d)) = (&terrain, &deltas) {
            eye_depth(cam.pos.y, |y| Some(god.block_at(&t.0, &d.0, at(y)) == w))
        } else {
            None
        }
    });
    sub.changed = depth.is_some() != sub.depth_m.is_some();
    sub.depth_m = depth;
}

/// Light reaching the water's surface, relative to full daylight on a horizontal face: the
/// curved materials' direct light and sky light (`curvature.wesl`), and their night floor.
fn surface_light(e_vis: f64, cloud: f64, night_floor: bool) -> f32 {
    let smooth = |a: f64, b: f64, x: f64| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let fade = 10f64.to_radians();
    let direct = smooth(0.0, fade, e_vis) * (1.0 - 0.8 * cloud) * e_vis.sin().max(0.0);
    let sky = smooth(-6f64.to_radians(), fade, e_vis) * 0.45 * 0.5;
    let night = if night_floor { 0.05 } else { 0.0 };
    (direct + sky + night) as f32
}

/// Colour of the direct sunlight at the surface: warmer and weaker near the horizon, dimmed
/// by clouds (as the curved materials' `sun_color · direct`).
fn sun_light(e_vis: f64, cloud: f64) -> [f32; 3] {
    let smooth = |a: f64, b: f64, x: f64| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let direct = smooth(0.0, 10f64.to_radians(), e_vis) * (1.0 - 0.8 * cloud);
    let warm = smooth(0.0, 0.35, e_vis);
    let mix = |a: f64, b: f64| ((a + (b - a) * warm) * direct) as f32;
    [mix(1.0, 1.0), mix(0.6, 0.96), mix(0.35, 0.9)]
}

/// Pushes the eye depth, the water and the light to the camera's pass.
#[allow(clippy::too_many_arguments)]
pub fn sync_underwater(
    sub: Res<Submersion>,
    cfg: Res<UnderwaterConfig>,
    sky: Res<crate::sky::SkyState>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    time: Res<Time<Real>>,
    mut cameras: Query<&mut UnderwaterView, With<FlyCamera>>,
) {
    let view = match sub.depth_m {
        None => UnderwaterView::default(),
        Some(e) => {
            let p = sky.sun();
            let light = surface_light(p.visible_elevation, sky.cloud, settings.night_floor);
            let d = p.direction();
            let [cr, cg, cb] = sun_light(p.visible_elevation, sky.cloud);
            let tile = |v: f64| v.rem_euclid(WAVE_TILE_M) as f32;
            let [r, g, b] = cfg.extinction_per_m;
            let [kr, kg, kb] = cfg.light_extinction_per_m;
            let [sr, sg, sb] = cfg.scatter_color;
            let n = cfg.refractive_index.max(1.0);
            UnderwaterView {
                extinction: Vec4::new(r, g, b, 1.0),
                scatter: Vec4::new(sr, sg, sb, 0.0) * light + Vec4::W * e as f32,
                // cos of the edge of Snell's window, the half width of its blur, on.
                window: Vec4::new(
                    (1.0 - 1.0 / (n * n)).sqrt(),
                    0.03,
                    if cfg.snell_window { 1.0 } else { 0.0 },
                    0.0,
                ),
                light: Vec4::new(kr, kg, kb, 0.0),
                sun: Vec4::new(d[0] as f32, d[1] as f32, d[2] as f32, 0.0),
                sun_color: Vec4::new(cr, cg, cb, 0.0),
                anim: Vec4::new(
                    time.elapsed_secs_f64().rem_euclid(ANIM_PERIOD_S) as f32,
                    tile(cam.pos.x),
                    tile(cam.pos.z),
                    cfg.wave_slope.max(0.0),
                ),
                fx: Vec4::new(
                    cfg.shaft_strength.max(0.0),
                    cfg.sparkle_strength.max(0.0),
                    cfg.shaft_length.max(0.01),
                    0.0,
                ),
                waves: waves(cfg.wave_speed),
            }
        }
    };
    for mut v in &mut cameras {
        if *v != view {
            *v = view;
        }
    }
}

/// The pass's data on the main camera (layout of `Underwater` in `underwater.wesl`).
#[derive(Component, Clone, Copy, Default, Debug, PartialEq, ExtractComponent, ShaderType)]
#[extract_app(RenderApp)]
pub struct UnderwaterView {
    /// rgb: extinction (1/m); w: 1 under water (the pass runs), 0 otherwise.
    pub extinction: Vec4,
    /// rgb: scattered colour times the light at the surface; w: eye depth (m).
    pub scatter: Vec4,
    /// x: cos of the edge of Snell's window; y: half width of its blur; z: window on.
    pub window: Vec4,
    /// rgb: attenuation of the daylight going down (1/m).
    pub light: Vec4,
    /// xyz: towards the sun at the camera (in the air).
    pub sun: Vec4,
    /// rgb: colour of the direct sunlight at the surface (0 at night).
    pub sun_color: Vec4,
    /// x: time within [`ANIM_PERIOD_S`] (s); y, z: eye x and z within [`WAVE_TILE_M`] (m);
    /// w: slope of each wave (0: flat).
    pub anim: Vec4,
    /// x: shaft strength (1/m); y: glint strength; z: shaft length (relative).
    pub fx: Vec4,
    /// The surface's waves ([`waves`]).
    pub waves: [Vec4; WAVES],
}

pub struct UnderwaterPlugin;

impl Plugin for UnderwaterPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "underwater.wesl");
        app.add_plugins((
            ExtractComponentPlugin::<UnderwaterView>::default(),
            UniformComponentPlugin::<UnderwaterView>::default(),
        ))
        .init_resource::<Submersion>();
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_gpu_resource::<SpecializedRenderPipelines<UnderwaterPipeline>>()
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare_pipelines.in_set(RenderSystems::Prepare))
            .add_systems(
                Core3d,
                underwater_pass
                    .in_set(Core3dSystems::PostProcess)
                    .before(tonemapping),
            );
    }
}

#[derive(Resource)]
pub struct UnderwaterPipeline {
    /// Bind group layouts with a single-sampled and a multisampled depth texture.
    layouts: [BindGroupLayoutDescriptor; 2],
    sampler: Sampler,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnderwaterKey {
    target_format: TextureFormat,
    multisample: bool,
}

fn layout(multisample: bool) -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "underwater bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                if multisample {
                    texture_depth_2d_multisampled()
                } else {
                    texture_depth_2d()
                },
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<UnderwaterView>(true),
            ),
        ),
    )
}

fn init_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    assets: Res<AssetServer>,
    fullscreen: Res<FullscreenShader>,
) {
    commands.insert_resource(UnderwaterPipeline {
        layouts: [layout(false), layout(true)],
        sampler: device.create_sampler(&SamplerDescriptor::default()),
        shader: assets.load(SHADER),
        fullscreen: fullscreen.clone(),
    });
}

impl SpecializedRenderPipeline for UnderwaterPipeline {
    type Key = UnderwaterKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let mut shader_defs = vec![];
        if key.multisample {
            shader_defs.push("MULTISAMPLED".into());
        }
        RenderPipelineDescriptor {
            label: Some("underwater pipeline".into()),
            layout: vec![self.layouts[usize::from(key.multisample)].clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format: key.target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

#[derive(Component)]
pub struct UnderwaterPipelineId(CachedRenderPipelineId);

fn prepare_pipelines(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    pipeline: Option<Res<UnderwaterPipeline>>,
    mut pipelines: ResMut<SpecializedRenderPipelines<UnderwaterPipeline>>,
    views: Query<(Entity, &ExtractedView, &Msaa), With<UnderwaterView>>,
) {
    let Some(pipeline) = pipeline else { return };
    for (entity, view, msaa) in &views {
        let key = UnderwaterKey {
            target_format: view.target_format,
            multisample: *msaa != Msaa::Off,
        };
        let id = pipelines.specialize(&cache, &pipeline, key);
        commands.entity(entity).insert(UnderwaterPipelineId(id));
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn underwater_pass(
    view: ViewQuery<(
        &ViewUniformOffset,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &UnderwaterView,
        &DynamicUniformIndex<UnderwaterView>,
        &UnderwaterPipelineId,
        &Msaa,
    )>,
    cache: Res<PipelineCache>,
    pipeline: Option<Res<UnderwaterPipeline>>,
    view_uniforms: Res<ViewUniforms>,
    uniforms: Res<ComponentUniforms<UnderwaterView>>,
    mut ctx: RenderContext,
) {
    let (view_offset, target, depth, water, index, id, msaa) = view.into_inner();
    if water.extinction.w < 0.5 {
        return;
    }
    let (Some(pipeline), Some(render_pipeline), Some(view_binding), Some(water_binding)) = (
        pipeline,
        cache.get_render_pipeline(id.0),
        view_uniforms.uniforms.binding(),
        uniforms.uniforms().binding(),
    ) else {
        return;
    };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else {
        return;
    };
    let post = target.post_process_write();
    let layout = &pipeline.layouts[usize::from(*msaa != Msaa::Off)];
    let bind_group = ctx.render_device().create_bind_group(
        Some("underwater bind group"),
        &cache.get_bind_group_layout(layout),
        &BindGroupEntries::sequential((
            view_binding,
            depth_view,
            post.source,
            &pipeline.sampler,
            water_binding,
        )),
    );
    // Timed in the F3 panel's GPU time (`crate::perf`).
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("underwater pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: post.destination,
                depth_slice: None,
                resolve_target: None,
                ops: Operations::default(),
            })],
            ..default()
        });
    let span = diagnostics.pass_span(&mut pass, "underwater");
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &bind_group, &[view_offset.offset, index.index()]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column of water from 10 to 19 (surface at 20 m), stone below, air above.
    fn lake(y: i32) -> Option<bool> {
        Some((10..20).contains(&y))
    }

    #[test]
    fn depth_below_the_surface() {
        assert_eq!(eye_depth(15.5, lake), Some(4.5));
        assert_eq!(eye_depth(19.9, lake).map(|d| (d * 10.0).round()), Some(1.0));
        // Just above the surface, or in the stone: dry.
        assert_eq!(eye_depth(20.0, lake), None);
        assert_eq!(eye_depth(9.5, lake), None);
    }

    #[test]
    fn unknown_blocks() {
        // The eye's block not known: dry; a block above not known: the surface.
        assert_eq!(eye_depth(5.0, |_| None), None);
        assert_eq!(eye_depth(5.5, |y| (y <= 7).then_some(true)), Some(2.5));
        // An endless column stops at the search limit.
        assert_eq!(
            eye_depth(0.0, |_| Some(true)),
            Some(f64::from(SURFACE_SEARCH))
        );
    }

    #[test]
    fn pressure_gains_a_bar_every_ten_metres() {
        assert_eq!(water_pressure_hpa(1013.0, 0.0), 1013.0);
        assert_eq!(water_pressure_hpa(1013.0, 10.0), 2013.0);
        assert_eq!(water_pressure_hpa(1000.0, 25.0), 3500.0);
    }

    #[test]
    fn view_narrows_under_water() {
        let fov = 60f32.to_radians();
        let w = refracted_fov(fov, 1.33).to_degrees();
        assert!((w - 46.9).abs() < 0.1, "{w}");
        // An index of 1 (or less) changes nothing.
        assert_eq!(refracted_fov(fov, 1.0), fov);
        assert_eq!(refracted_fov(fov, 0.5), fov);
    }

    #[test]
    fn light_follows_the_sun() {
        let noon = surface_light(60f64.to_radians(), 0.0, false);
        let cloudy = surface_light(60f64.to_radians(), 1.0, false);
        let night = surface_light(-20f64.to_radians(), 0.0, false);
        assert!(noon > 0.9 && noon < 1.2, "{noon}");
        assert!(cloudy < 0.5 * noon);
        assert_eq!(night, 0.0);
        assert!(surface_light(-20f64.to_radians(), 0.0, true) > 0.0);
    }

    #[test]
    fn waves_wrap_with_the_world() {
        let n = nascio_core::consts::WORLD_SIZE_F64 / WAVE_TILE_M;
        assert_eq!(n, n.round());
        let src = include_str!("underwater.wesl");
        assert!(src.contains(&format!("const WAVE_TILE: f32 = {WAVE_TILE_M:.1};")));
        assert!(src.contains(&format!("const ANIM_PERIOD: f32 = {ANIM_PERIOD_S:.1};")));
        assert!(src.contains(&format!("const WAVES: u32 = {WAVES}u;")));
        assert!(src.contains(&format!("waves: array<vec4<f32>, {WAVES}>,")));
        // Whole crests across the tile, whole turns per period, longest first.
        let tile = (WAVE_TILE_M as f32) / std::f32::consts::TAU;
        let period = (ANIM_PERIOD_S as f32) / std::f32::consts::TAU;
        let w = waves(1.0 / 3.0);
        for v in w {
            for c in [v.x * tile, v.y * tile, v.z * period] {
                assert!((c - c.round()).abs() < 1e-3, "{v}");
            }
        }
        let len = |v: Vec4| v.truncate().truncate().length();
        assert!(w.windows(2).all(|p| len(p[0]) <= len(p[1])));
        // A third of the speed: a third of the frequency, within the rounding to whole turns.
        let full = waves(1.0);
        let step = std::f32::consts::TAU / ANIM_PERIOD_S as f32;
        assert!(
            w.iter()
                .zip(&full)
                .all(|(a, b)| (a.z - b.z / 3.0).abs() <= step)
        );
        let shortest = std::f32::consts::TAU / len(w[WAVES - 1]);
        assert!((0.1..0.2).contains(&shortest), "{shortest}");
    }

    #[test]
    fn sunlight_warms_and_fades() {
        let noon = sun_light(60f64.to_radians(), 0.0);
        let low = sun_light(3f64.to_radians(), 0.0);
        assert!((noon[0] - 1.0).abs() < 1e-6 && noon[2] > 0.85);
        assert!(low[0] < noon[0] && low[2] < 0.5 * low[0]);
        assert_eq!(sun_light(-5f64.to_radians(), 0.0), [0.0; 3]);
    }

    #[test]
    fn config_parses() {
        let c = crate::curvature::RenderConfig::from_toml(
            "[render.underwater]\nextinction_per_m = [0.5, 0.2, 0.1]\nsnell_window = false\n",
        )
        .unwrap();
        assert_eq!(c.underwater.extinction_per_m, [0.5, 0.2, 0.1]);
        assert!(!c.underwater.snell_window);
        assert_eq!(c.underwater.refractive_index, 1.33);
    }
}
