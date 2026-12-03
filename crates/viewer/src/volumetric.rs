//! Volumetric clouds (spec §4.7, rendering step c).
//!
//! Two full-screen passes on the main camera, after the main pass and before the tone mapping
//! (and before the underwater pass, which sees them through Snell's window):
//! - **march** (`volumetric.wesl`): at a fraction of the screen's resolution
//!   ([`CloudsConfig::scale`]), each pixel marches its view ray through the slab that can hold
//!   clouds, up to the scene's depth, and writes the clouds' light and the share of the scene
//!   they leave, with the distance its ray stopped at;
//! - **composite** (`volumetric_composite.wesl`): at full resolution, the scene times that
//!   share plus that light, upsampled with the depth so the edges of the relief stay sharp.
//!
//! The clouds' places come from the weather maps (`weather::WeatherMap`: cover, and the low
//! clouds' base and top), their shapes and light from the model of bevy-volumetric-clouds
//! 0.2.0 (MIT, ported into `volumetric.wesl` and [`crate::cloud_noise`]; the crate itself
//! targets Bevy 0.18 and draws its clouds on a sky box, out of reach), on noise whose tiles
//! divide 100 km. With the volumetric clouds on, the sky
//! dome, the relief and the stars no longer draw the thin layers of `clouds.wesl`
//! ([`CloudsConfig::layers`]); the shadows on the ground still come from the thin layers'
//! field, at the same places.

use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::core_pipeline::{
    Core3dSystems, FullscreenShader, schedule::Core3d, tonemapping::tonemapping,
};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::GpuResourceAppExt;
use bevy::render::{
    Render, RenderApp, RenderStartup, RenderSystems,
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    extract_component::{
        ComponentUniforms, DynamicUniformIndex, ExtractComponent, ExtractComponentPlugin,
        UniformComponentPlugin,
    },
    render_asset::RenderAssets,
    render_resource::{
        AddressMode, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
        CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d, FilterMode, FragmentState,
        Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor,
        RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages,
        ShaderType, SpecializedRenderPipeline, SpecializedRenderPipelines, TextureDescriptor,
        TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
        binding_types::{
            sampler, texture_2d, texture_3d, texture_depth_2d, texture_depth_2d_multisampled,
            uniform_buffer,
        },
    },
    renderer::{RenderContext, RenderDevice, ViewQuery},
    texture::{CachedTexture, GpuImage, TextureCache},
    view::{
        ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniform, ViewUniformOffset,
        ViewUniforms,
    },
};
use nascio_core::consts::WORLD_SIZE_F64;
use serde::Deserialize;

use crate::cloud_noise::{ATLAS_RES, DETAIL_RES, atlas, detail_volume};
use crate::fly::{FlyCam, FlyCamera, FlySettings, WorldInfo};

const SHADER: &str = "embedded://nascio_viewer/volumetric.wesl";
const COMPOSITE: &str = "embedded://nascio_viewer/volumetric_composite.wesl";
/// The mid clouds' slab, m (`volumetric.wesl` has the same constants).
pub const MID_BASE_M: f64 = 4200.0;
pub const MID_TOP_M: f64 = 5400.0;
/// Format of the clouds' image (light, share of the scene left) and of their depths.
const COLOUR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const DEPTH_FORMAT: TextureFormat = TextureFormat::Rg32Float;

/// Look and cost of the volumetric clouds (`--render-config`, `[render.clouds]`). The look's
/// defaults are bevy-volumetric-clouds' (`CloudsConfig::default` there).
#[derive(Resource, Clone, Copy, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CloudsConfig {
    /// Volumetric clouds; off, the thin layers of `clouds.wesl` (cheap).
    pub volumetric: bool,
    /// The clouds' image is this many times smaller than the screen, per side.
    pub scale: u32,
    /// Most steps along a view ray.
    pub max_steps: u32,
    /// Steps towards the sun from each step in a cloud (the shadow), the first `shadow_step_m`
    /// long, each next one `shadow_step_growth` times longer.
    pub shadow_steps: u32,
    pub shadow_step_m: f32,
    pub shadow_step_growth: f32,
    /// Horizontal distance the clouds reach, m (they fade out over its last quarter).
    pub reach_m: f32,
    /// Horizontal distance up to which the detail noise wears the clouds' edges, m.
    pub detail_reach_m: f32,
    /// Step in a cloud next to the camera, m; it grows by `step_growth` metres per metre of
    /// distance. Three times longer in clear air.
    pub step_m: f32,
    pub step_growth: f32,
    /// Extinction in the densest low clouds, 1/m.
    pub extinction_per_m: f32,
    /// Extinction in the densest mid clouds, 1/m.
    pub mid_extinction_per_m: f32,
    /// Lengths over which the shape atlas and the detail noise repeat, m (rounded to divide
    /// the world).
    pub atlas_tile_m: f64,
    pub detail_tile_m: f64,
    /// How much the detail noise wears the edges.
    pub detail_erosion: f32,
    /// Softness of the cover's edge, and of the clouds' bottom (height fraction).
    pub edge_softness: f32,
    pub bottom_softness: f32,
    /// Strength of the sunlight and of the skylight on the clouds.
    pub sun_light: f32,
    pub sky_light: f32,
    /// Share of the forward lobe (g = 0.8) in the phase, against the backward one (g = −0.2).
    pub forward_share: f32,
    /// Ambient light at the clouds' tops and bases (linear RGB, full daylight).
    pub ambient_top: [f32; 3],
    pub ambient_bottom: [f32; 3],
    /// Share of the shape kept under the thinnest and the fullest cover (the original keeps
    /// 0.5); a closed deck only under rain.
    pub cover_min: f32,
    pub cover_max: f32,
    /// How much the clouds narrow upwards over their height (on the cover smoothed over 2 km).
    pub narrowing: f32,
    /// Scale of the clouds' thickness from the weather's base and top.
    pub thickness_scale: f32,
}

impl Default for CloudsConfig {
    fn default() -> Self {
        Self {
            volumetric: true,
            scale: 2,
            max_steps: 96,
            shadow_steps: 6,
            shadow_step_m: 10.0,
            shadow_step_growth: 1.3,
            reach_m: 45_000.0,
            detail_reach_m: 12_000.0,
            step_m: 15.0,
            step_growth: 0.004,
            extinction_per_m: 0.03,
            mid_extinction_per_m: 0.01,
            atlas_tile_m: 6_250.0,
            detail_tile_m: 312.5,
            detail_erosion: 0.27,
            edge_softness: 0.1,
            bottom_softness: 0.25,
            sun_light: 1.4,
            sky_light: 1.0,
            forward_share: 0.5,
            ambient_top: [
                149.0 * 1.5 / 225.0,
                167.0 * 1.5 / 225.0,
                200.0 * 1.5 / 225.0,
            ],
            ambient_bottom: [39.0 * 1.5 / 225.0, 67.0 * 1.5 / 225.0, 87.0 * 1.5 / 225.0],
            cover_min: 0.42,
            cover_max: 0.7,
            narrowing: 0.2,
            thickness_scale: 0.35,
        }
    }
}

/// The nearest length to `v` that divides the world (at least one tile per world).
fn dividing(v: f64) -> f64 {
    WORLD_SIZE_F64 / (WORLD_SIZE_F64 / v.max(1.0)).round().max(1.0)
}

impl CloudsConfig {
    /// 1.0 when the thin layers are drawn by the sky, the relief and the stars (volumetric
    /// clouds off), else 0.0 (the uniforms' flag).
    pub fn layers(&self) -> f32 {
        if self.volumetric { 0.0 } else { 1.0 }
    }

    pub fn atlas_tile(&self) -> f64 {
        dividing(self.atlas_tile_m)
    }

    pub fn detail_tile(&self) -> f64 {
        dividing(self.detail_tile_m)
    }
}

/// The pass's data on the main camera (layout of `Clouds` in `volumetric.wesl`).
#[derive(Component, Clone, Copy, Default, Debug, PartialEq, ExtractComponent, ShaderType)]
#[extract_app(RenderApp)]
pub struct CloudsView {
    pub sun: Vec4,
    pub sun_geo: Vec4,
    pub cam: Vec4,
    pub time: Vec4,
    pub seam: Vec4,
    pub rain: Vec4,
    /// xy: drift of the clouds (m); z: frame number; w: 1 when the pass runs.
    pub drift: Vec4,
    pub march: Vec4,
    pub slab: Vec4,
    pub shape: Vec4,
    pub light: Vec4,
    pub size: Vec4,
    pub look: Vec4,
    pub ambient_top: Vec4,
    pub ambient_bottom: Vec4,
    /// x, y: [`CloudsConfig::cover_min`], `cover_max`; z: `narrowing`; w: `thickness_scale`.
    pub form: Vec4,
    /// The previous frame's clip space from a position relative to the current camera
    /// shifted by `prev_offset` (its projection and rotation, [`prev_clip`]).
    pub prev_clip: Mat4,
    /// xyz: where the previous camera saw today's point: the camera's move (on the torus) and
    /// the clouds' drift since, m; w: 1 when the history can be used.
    pub prev_offset: Vec4,
}

/// The previous frame of the main camera, for the clouds' temporal reprojection.
#[derive(Clone, Copy)]
pub struct PrevFrame {
    pos: nascio_core::coords::WorldPos,
    clip: Mat4,
    drift: [f64; 2],
    size: UVec2,
}

/// A camera move longer than this between two frames is a jump: no history, m.
const HISTORY_JUMP_M: f32 = 500.0;

/// The clip space of a camera of projection `clip_from_view` and rotation `rotation`, from a
/// position relative to it.
pub fn prev_clip(clip_from_view: Mat4, rotation: Quat) -> Mat4 {
    clip_from_view * Mat4::from_quat(rotation.inverse())
}

/// Where the previous camera saw today's point (relative to today's camera): the camera's move
/// and the clouds' drift (a cloud at `q = p + drift` stays put in `q`), m; `None` after a jump.
pub fn history_offset(
    prev_pos: nascio_core::coords::WorldPos,
    pos: nascio_core::coords::WorldPos,
    prev_drift: [f64; 2],
    drift: [f64; 2],
) -> Option<Vec3> {
    let moved = Vec3::from_array(pos.relative_to(prev_pos));
    let dd = |a: f64, b: f64| nascio_core::torus::delta_f64(a, b) as f32;
    let shift = moved
        + Vec3::new(
            dd(prev_drift[0], drift[0]),
            0.0,
            dd(prev_drift[1], drift[1]),
        );
    (moved.length() < HISTORY_JUMP_M).then_some(shift)
}

/// The textures the pass reads, on the main camera.
#[derive(Component, Clone, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct CloudsImages {
    pub weather: Handle<Image>,
    pub clouds: Handle<Image>,
    /// The maps before the last upload, faded out of (`weather::WeatherMap::blend`).
    pub prev_weather: Handle<Image>,
    pub prev_clouds: Handle<Image>,
    pub shape: Handle<Image>,
    pub detail: Handle<Image>,
}

/// A periodic RGBA8 noise texture of side `res`, 2D or 3D, filtered.
fn noise_image(res: usize, dimension: TextureDimension, data: Vec<u8>) -> Image {
    let depth = if dimension == TextureDimension::D3 {
        res as u32
    } else {
        1
    };
    let mut image = Image::new(
        Extent3d {
            width: res as u32,
            height: res as u32,
            depth_or_array_layers: depth,
        },
        dimension,
        data,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        address_mode_w: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..Default::default()
    });
    image
}

/// Computes the noise volumes and puts the textures on the main camera.
pub fn setup_clouds(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    weather: Res<crate::weather::WeatherMap>,
    camera: Query<Entity, With<FlyCamera>>,
) {
    let t0 = std::time::Instant::now();
    let shape = images.add(noise_image(ATLAS_RES, TextureDimension::D2, atlas()));
    let detail = images.add(noise_image(
        DETAIL_RES,
        TextureDimension::D3,
        detail_volume(),
    ));
    info!(
        "cloud noise computed in {:.2} s",
        t0.elapsed().as_secs_f64()
    );
    for e in &camera {
        commands.entity(e).insert((
            CloudsView::default(),
            CloudsImages {
                weather: weather.texture.clone(),
                clouds: weather.clouds.clone(),
                prev_weather: weather.prev_texture.clone(),
                prev_clouds: weather.prev_clouds.clone(),
                shape: shape.clone(),
                detail: detail.clone(),
            },
        ));
    }
}

/// Pushes the sky, the camera and the settings to the pass.
#[allow(clippy::too_many_arguments)]
pub fn sync_clouds(
    cfg: Res<CloudsConfig>,
    sky: Res<crate::sky::SkyState>,
    info: Res<WorldInfo>,
    settings: Res<FlySettings>,
    cam: Res<FlyCam>,
    weather: Res<crate::weather::WeatherMap>,
    precip: Res<crate::precip::PrecipConfig>,
    mut frame: Local<u32>,
    mut prev: Local<Option<PrevFrame>>,
    time: Res<Time<Real>>,
    mut cameras: Query<(&mut CloudsView, &Camera, &Transform), With<FlyCamera>>,
) {
    *frame = frame.wrapping_add(1);
    let p = sky.sun();
    let d = p.direction();
    let sun_geo = nascio_core::astro::direction(p.elevation, p.azimuth);
    let astro = info.astro;
    let k = settings.curvature_radius_m.map_or(0.0, |r| 0.5 / r) as f32;
    let [rain, top] = crate::precip::rain_gpu(&precip, &weather);
    let slab = weather
        .cloud_slab(
            cam.pos.x,
            cam.pos.z,
            f64::from(cfg.reach_m),
            (MID_BASE_M, MID_TOP_M),
        )
        .unwrap_or((0.0, 0.0));
    for (mut v, camera, transform) in &mut cameras {
        let full = camera
            .physical_viewport_size()
            .unwrap_or(UVec2::ONE)
            .max(UVec2::ONE);
        let scale = cfg.scale.max(1);
        let low = UVec2::new(full.x.div_ceil(scale), full.y.div_ceil(scale));
        let clip = prev_clip(camera.clip_from_view(), transform.rotation);
        let history = prev.and_then(|p| {
            (p.size == full).then_some(())?;
            Some((
                p.clip,
                history_offset(p.pos, cam.pos, p.drift, weather.drift)?,
            ))
        });
        *prev = Some(PrevFrame {
            pos: cam.pos,
            clip,
            drift: weather.drift,
            size: full,
        });
        let (prev_clip, prev_offset) = match history {
            Some((c, o)) => (c, o.extend(1.0)),
            None => (Mat4::IDENTITY, Vec4::ZERO),
        };
        let u = CloudsView {
            prev_clip,
            prev_offset,
            sun: Vec4::new(
                d[0] as f32,
                d[1] as f32,
                d[2] as f32,
                p.visible_elevation as f32,
            ),
            sun_geo: Vec4::new(
                sun_geo[0] as f32,
                sun_geo[1] as f32,
                sun_geo[2] as f32,
                // No grey air: the clouds themselves show the overcast.
                0.0,
            ),
            cam: Vec4::new(
                nascio_core::torus::wrap_f64(cam.pos.x) as f32,
                nascio_core::torus::wrap_f64(cam.pos.z) as f32,
                cam.pos.y as f32,
                k,
            ),
            time: Vec4::new(
                sky.hour_angle as f32,
                sky.declination as f32,
                weather.blend(time.elapsed_secs_f64()),
                0.0,
            ),
            seam: Vec4::new(
                astro.s_fade as f32,
                astro.s_dark as f32,
                astro.s_light as f32,
                astro.s_clear as f32,
            ),
            rain: rain.truncate().extend(top.x),
            drift: Vec4::new(
                weather.drift[0] as f32,
                weather.drift[1] as f32,
                (*frame % 1024) as f32,
                if cfg.volumetric { 1.0 } else { 0.0 },
            ),
            march: Vec4::new(
                cfg.max_steps as f32,
                cfg.shadow_steps as f32,
                cfg.reach_m,
                cfg.detail_reach_m,
            ),
            slab: Vec4::new(slab.0 as f32, slab.1 as f32, cfg.step_m, cfg.step_growth),
            shape: Vec4::new(
                cfg.extinction_per_m,
                cfg.atlas_tile() as f32,
                cfg.detail_tile() as f32,
                cfg.detail_erosion,
            ),
            light: Vec4::new(
                cfg.sun_light,
                cfg.sky_light,
                cfg.mid_extinction_per_m,
                cfg.forward_share,
            ),
            size: Vec4::new(full.x as f32, full.y as f32, low.x as f32, low.y as f32),
            look: Vec4::new(
                cfg.edge_softness.max(1e-3),
                cfg.bottom_softness.max(1e-3),
                cfg.shadow_step_m,
                cfg.shadow_step_growth,
            ),
            ambient_top: Vec3::from_array(cfg.ambient_top).extend(0.0),
            ambient_bottom: Vec3::from_array(cfg.ambient_bottom).extend(0.0),
            form: Vec4::new(
                cfg.cover_min,
                cfg.cover_max,
                cfg.narrowing,
                cfg.thickness_scale,
            ),
        };
        if *v != u {
            *v = u;
        }
    }
}

pub struct VolumetricPlugin;

impl Plugin for VolumetricPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "volumetric.wesl");
        embedded_asset!(app, "volumetric_composite.wesl");
        app.add_plugins((
            ExtractComponentPlugin::<CloudsView>::default(),
            UniformComponentPlugin::<CloudsView>::default(),
            ExtractComponentPlugin::<CloudsImages>::default(),
        ));
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_gpu_resource::<SpecializedRenderPipelines<MarchPipeline>>()
            .init_gpu_resource::<SpecializedRenderPipelines<CompositePipeline>>()
            .add_systems(RenderStartup, init_pipelines)
            .add_systems(
                Render,
                (
                    prepare_pipelines.in_set(RenderSystems::Prepare),
                    prepare_targets.in_set(RenderSystems::PrepareResources),
                ),
            )
            .add_systems(
                Core3d,
                clouds_pass
                    .in_set(Core3dSystems::PostProcess)
                    .before(crate::underwater::underwater_pass)
                    .before(tonemapping),
            );
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PassKey {
    target_format: TextureFormat,
    multisample: bool,
}

fn depth_entry(multisample: bool) -> bevy::render::render_resource::BindGroupLayoutEntryBuilder {
    if multisample {
        texture_depth_2d_multisampled()
    } else {
        texture_depth_2d()
    }
}

#[derive(Resource)]
pub struct MarchPipeline {
    layouts: [BindGroupLayoutDescriptor; 2],
    map_sampler: Sampler,
    history_sampler: Sampler,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Resource)]
pub struct CompositePipeline {
    layouts: [BindGroupLayoutDescriptor; 2],
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

fn march_layout(multisample: bool) -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "clouds march bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                depth_entry(multisample),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_3d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<CloudsView>(true),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                sampler(SamplerBindingType::Filtering),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_2d(TextureSampleType::Float { filterable: true }),
            ),
        ),
    )
}

fn composite_layout(multisample: bool) -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "clouds composite bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                depth_entry(multisample),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
            ),
        ),
    )
}

fn init_pipelines(
    mut commands: Commands,
    device: Res<RenderDevice>,
    assets: Res<AssetServer>,
    fullscreen: Res<FullscreenShader>,
) {
    commands.insert_resource(MarchPipeline {
        layouts: [march_layout(false), march_layout(true)],
        map_sampler: device.create_sampler(&SamplerDescriptor {
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        history_sampler: device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        shader: assets.load(SHADER),
        fullscreen: fullscreen.clone(),
    });
    commands.insert_resource(CompositePipeline {
        layouts: [composite_layout(false), composite_layout(true)],
        shader: assets.load(COMPOSITE),
        fullscreen: fullscreen.clone(),
    });
}

fn shader_defs(key: PassKey) -> Vec<bevy::shader::ShaderDefVal> {
    if key.multisample {
        vec!["MULTISAMPLED".into()]
    } else {
        vec![]
    }
}

impl SpecializedRenderPipeline for MarchPipeline {
    type Key = PassKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let target = |format| {
            Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        };
        RenderPipelineDescriptor {
            label: Some("clouds march pipeline".into()),
            layout: vec![self.layouts[usize::from(key.multisample)].clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs: shader_defs(key),
                targets: vec![target(COLOUR_FORMAT), target(DEPTH_FORMAT)],
                ..default()
            }),
            ..default()
        }
    }
}

impl SpecializedRenderPipeline for CompositePipeline {
    type Key = PassKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("clouds composite pipeline".into()),
            layout: vec![self.layouts[usize::from(key.multisample)].clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs: shader_defs(key),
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
pub struct CloudsPipelineIds {
    march: CachedRenderPipelineId,
    composite: CachedRenderPipelineId,
}

fn prepare_pipelines(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    march: Option<Res<MarchPipeline>>,
    composite: Option<Res<CompositePipeline>>,
    mut marches: ResMut<SpecializedRenderPipelines<MarchPipeline>>,
    mut composites: ResMut<SpecializedRenderPipelines<CompositePipeline>>,
    views: Query<(Entity, &ExtractedView, &Msaa), With<CloudsView>>,
) {
    let (Some(march), Some(composite)) = (march, composite) else {
        return;
    };
    for (entity, view, msaa) in &views {
        let key = PassKey {
            target_format: view.target_format,
            multisample: *msaa != Msaa::Off,
        };
        commands.entity(entity).insert(CloudsPipelineIds {
            march: marches.specialize(&cache, &march, key),
            composite: composites.specialize(&cache, &composite, key),
        });
    }
}

/// The clouds' image and depths of a view, this frame, and last frame's (the history).
#[derive(Component)]
pub struct CloudsTargets {
    colour: CachedTexture,
    depth: CachedTexture,
    history_colour: CachedTexture,
    history_depth: CachedTexture,
}

fn prepare_targets(
    mut commands: Commands,
    mut cache: ResMut<TextureCache>,
    device: Res<RenderDevice>,
    views: Query<(Entity, &CloudsView, &ExtractedCamera)>,
) {
    for (entity, view, camera) in &views {
        if view.drift.w < 0.5 || camera.physical_viewport_size.is_none() {
            continue;
        }
        let size = Extent3d {
            width: (view.size.z as u32).max(1),
            height: (view.size.w as u32).max(1),
            depth_or_array_layers: 1,
        };
        let descriptor = |label, format| TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        };
        // Two pairs, written in turn (the cache hands the same textures back each frame).
        let a = (
            cache.get(&device, descriptor("clouds_colour_a", COLOUR_FORMAT)),
            cache.get(&device, descriptor("clouds_depth_a", DEPTH_FORMAT)),
        );
        let b = (
            cache.get(&device, descriptor("clouds_colour_b", COLOUR_FORMAT)),
            cache.get(&device, descriptor("clouds_depth_b", DEPTH_FORMAT)),
        );
        let (now, last) = if (view.drift.z as u32).is_multiple_of(2) {
            (a, b)
        } else {
            (b, a)
        };
        commands.entity(entity).insert(CloudsTargets {
            colour: now.0,
            depth: now.1,
            history_colour: last.0,
            history_depth: last.1,
        });
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn clouds_pass(
    view: ViewQuery<(
        &ViewUniformOffset,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &CloudsView,
        &DynamicUniformIndex<CloudsView>,
        &CloudsPipelineIds,
        &CloudsTargets,
        &CloudsImages,
        &Msaa,
    )>,
    cache: Res<PipelineCache>,
    march: Option<Res<MarchPipeline>>,
    composite: Option<Res<CompositePipeline>>,
    view_uniforms: Res<ViewUniforms>,
    uniforms: Res<ComponentUniforms<CloudsView>>,
    images: Res<RenderAssets<GpuImage>>,
    mut ctx: RenderContext,
) {
    let (view_offset, target, depth, clouds, index, ids, targets, textures, msaa) =
        view.into_inner();
    if clouds.drift.w < 0.5 {
        return;
    }
    let (
        Some(march),
        Some(composite),
        Some(march_pipeline),
        Some(composite_pipeline),
        Some(view_binding),
        Some(clouds_binding),
    ) = (
        march,
        composite,
        cache.get_render_pipeline(ids.march),
        cache.get_render_pipeline(ids.composite),
        view_uniforms.uniforms.binding(),
        uniforms.uniforms().binding(),
    )
    else {
        return;
    };
    let (
        Some(weather),
        Some(cloud_map),
        Some(prev_weather),
        Some(prev_clouds),
        Some(shape),
        Some(detail),
    ) = (
        images.get(&textures.weather),
        images.get(&textures.clouds),
        images.get(&textures.prev_weather),
        images.get(&textures.prev_clouds),
        images.get(&textures.shape),
        images.get(&textures.detail),
    )
    else {
        return;
    };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else {
        return;
    };
    let ms = usize::from(*msaa != Msaa::Off);
    let march_group = ctx.render_device().create_bind_group(
        Some("clouds march bind group"),
        &cache.get_bind_group_layout(&march.layouts[ms]),
        &BindGroupEntries::sequential((
            view_binding.clone(),
            depth_view,
            &weather.texture_view,
            &cloud_map.texture_view,
            &march.map_sampler,
            &shape.texture_view,
            &detail.texture_view,
            &shape.sampler,
            clouds_binding,
            &targets.history_colour.default_view,
            &targets.history_depth.default_view,
            &march.history_sampler,
            &prev_weather.texture_view,
            &prev_clouds.texture_view,
        )),
    );
    let post = target.post_process_write();
    let composite_group = ctx.render_device().create_bind_group(
        Some("clouds composite bind group"),
        &cache.get_bind_group_layout(&composite.layouts[ms]),
        &BindGroupEntries::sequential((
            view_binding,
            depth_view,
            post.source,
            &targets.colour.default_view,
            &targets.depth.default_view,
        )),
    );
    // Timed in the F3 panel's GPU time (`crate::perf`).
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    {
        let mut pass = ctx
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some("clouds march pass"),
                color_attachments: &[
                    Some(RenderPassColorAttachment {
                        view: &targets.colour.default_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations::default(),
                    }),
                    Some(RenderPassColorAttachment {
                        view: &targets.depth.default_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations::default(),
                    }),
                ],
                ..default()
            });
        let span = diagnostics.pass_span(&mut pass, "clouds");
        pass.set_pipeline(march_pipeline);
        pass.set_bind_group(0, &march_group, &[view_offset.offset, index.index()]);
        pass.draw(0..3, 0..1);
        span.end(&mut pass);
    }
    let mut pass = ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("clouds composite pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: post.destination,
                depth_slice: None,
                resolve_target: None,
                ops: Operations::default(),
            })],
            ..default()
        });
    let span = diagnostics.pass_span(&mut pass, "clouds composite");
    pass.set_pipeline(composite_pipeline);
    pass.set_bind_group(0, &composite_group, &[view_offset.offset]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_divide_the_world() {
        let c = CloudsConfig {
            atlas_tile_m: 12_400.0,
            detail_tile_m: 310.0,
            ..CloudsConfig::default()
        };
        for tile in [c.atlas_tile(), c.detail_tile()] {
            let n = WORLD_SIZE_F64 / tile;
            assert!((n - n.round()).abs() < 1e-9, "{tile}");
        }
        assert_eq!(CloudsConfig::default().atlas_tile(), 6_250.0);
        assert_eq!(CloudsConfig::default().detail_tile(), 312.5);
        assert_eq!(CloudsConfig::default().layers(), 0.0);
    }

    #[test]
    fn history_follows_the_camera_and_the_wind_across_the_seam() {
        use nascio_core::coords::WorldPos;
        let prev = WorldPos::new(99_990.0, 100.0, 50.0);
        let now = WorldPos::new(10.0, 102.0, 40.0);
        // The camera moved 20 m east across the seam, 2 m up and 10 m north; the clouds' drift
        // grew by 5 m east, across its own wrap.
        let o = history_offset(prev, now, [99_998.0, 0.0], [3.0, 0.0]).unwrap();
        assert!((o - Vec3::new(25.0, 2.0, -10.0)).length() < 1e-3, "{o}");
        assert!(
            history_offset(
                prev,
                WorldPos::new(2_000.0, 100.0, 50.0),
                [0.0; 2],
                [0.0; 2]
            )
            .is_none()
        );
    }

    #[test]
    fn uniform_matches_the_shader() {
        // The fields of `Clouds` in volumetric.wesl, in the order of `CloudsView`.
        let src = include_str!("volumetric.wesl");
        let body = &src[src.find("struct Clouds {").unwrap()..];
        let body = &body[..body.find("\n}").unwrap()];
        let fields: Vec<&str> = body
            .lines()
            .filter_map(|l| l.trim().split_once(':').map(|(n, _)| n))
            .filter(|n| !n.starts_with("//"))
            .collect();
        assert_eq!(
            fields,
            [
                "sun",
                "sun_geo",
                "cam",
                "time",
                "seam",
                "rain",
                "drift",
                "march",
                "slab",
                "shape",
                "light",
                "size",
                "look",
                "ambient_top",
                "ambient_bottom",
                "form",
                "prev_clip",
                "prev_offset"
            ]
        );
    }

    #[test]
    fn config_parses() {
        let c: CloudsConfig = toml::from_str("volumetric = false\nscale = 3").unwrap();
        assert!(!c.volumetric && c.scale == 3 && c.layers() == 1.0);
        assert!(toml::from_str::<CloudsConfig>("nope = 1").is_err());
    }

    #[test]
    fn shader_constants_match() {
        let src = include_str!("volumetric.wesl");
        for line in [
            format!(
                "const BASE_SCALE: f32 = {:.1};",
                crate::weather::CLOUD_BASE_SCALE_M
            ),
            format!(
                "const TOP_SCALE: f32 = {:.1};",
                crate::weather::CLOUD_TOP_SCALE_M
            ),
            format!("const MID_BASE: f32 = {MID_BASE_M:.1};"),
            format!("const MID_TOP: f32 = {MID_TOP_M:.1};"),
        ] {
            assert!(src.contains(&line), "missing {line}");
        }
        let layers = include_str!("clouds.wesl");
        assert!(layers.contains("const CLOUD_HIGH_M: f32 = 8000.0;"));
        assert!(src.contains("const HIGH_M: f32 = 8000.0;"));
        assert!(layers.contains("const CLOUD_DIP_LOW: f32 = 2.5;"));
        assert!(src.contains("const DIP: f32 = 2.5;"));
        // The composite stops its depths where the march does.
        let comp = include_str!("volumetric_composite.wesl");
        for c in ["const SKY_DEPTH: f32 = 50000.0;", "const BIG: f32 = 1e9;"] {
            assert!(src.contains(c) && comp.contains(c), "{c}");
        }
    }
}
