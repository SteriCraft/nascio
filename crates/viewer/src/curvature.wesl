// Display curvature and per-pixel sun (render only).
//
// Vertex: every vertex is lowered by k·d², with k = 1 / (2 R_vis) and d the horizontal distance
// to the camera, whose render-space position comes from the uniform (the shadow pass has the
// light as its view). Normals stay the flat-world normals: lighting happens in the flat world,
// where the sun direction depends on the position (§2.4).
//
// Near foliage (material kind 3) is cut out where its texture's alpha is below the material's
// cutoff, here and in the prepass (`curvature_prepass.wesl`), so its shadows are cut out too.
//
// Fragment: the sun (`sun.wesl`) is computed per pixel from the fragment's world position
// (latitude from z, hour angle from x, δ_eff and the seam band from the seam distance), so the
// terminator, the seam twilight band and distant sunsets show on the horizon. Direct light
// fades in from 0° to +10° of e_vis, sky light from −6° to +10° (§2.5). Shadows come from Bevy's cascades of the
// camera's sun (the sun barely moves over the shadow range). The cloud layers of the weather
// (`clouds.wesl`) cast their shadows where the ray to the sun crosses them, grey the sky light
// under their cover, and are drawn between the camera and the relief. Seasonal snow is a thin
// layer on upward faces only (no sides, no undersides: author's decision); the snow cover of the 160 m climate cell is
// corrected by the lapse rate between the fragment's height and the cell's mean height, so
// the snow line follows the fine relief. Haze and the far edge of the relief use the same air
// as the sky dome (`atmosphere.wesl`), so they match it at every height (pre-M6).

import bevy_pbr::render::{
    mesh_functions,
    forward_io::{Vertex, VertexOutput, FragmentOutput, decompress_vertex},
    mesh_view_bindings::{view, lights},
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    view_transformations::{position_world_to_clip, position_world_to_view},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, main_pass_post_lighting_processing},
    shadows,
};
import nascio_viewer::atmosphere::{Air, air_colour, air_haze, air_seam_without_band, atmosphere};
import nascio_viewer::clouds::{cloud_cover, cloud_shadow, clouds_over, rain_over};
import nascio_viewer::sun::{LocalSun, local_sun};
@if(PACKED_VERTEX) import nascio_viewer::packed::unpack;

struct Curved {
    // x: k = 1 / (2 R_vis), 0 when flat; y, z, w: camera position in render space.
    drop: vec4<f32>,
    // x, z: camera world position (m, wrapped); z: hour angle at the camera (rad);
    // w: declination δ(N) (rad).
    sun: vec4<f32>,
    // s_fade, s_dark, s_light, s_clear (m).
    seam: vec4<f32>,
    // x: shadows (0/1); y: direct light scale; z: sky light scale; w: night floor.
    light: vec4<f32>,
    // x: camera world height (m); y: lapse rate (°C/m); z: snow cover per °C; w: unused.
    snow: vec4<f32>,
    // xyz: towards the visible sun at the camera; w: e_vis at the camera (rad).
    air: vec4<f32>,
    // x: cloud cover at the camera; y, z: horizontal distances where the relief starts and
    // ends fading into the sky (m); w: unused.
    haze: vec4<f32>,
    // xy: drift of the clouds' detail (m, `clouds.wesl`); z: 1 when the thin layers are drawn
    // here (not the volumetric clouds, `volumetric.rs`); w: side of the clouds' shadow map's
    // ring (m, 0: none, `volumetric::CloudShadow`).
    clouds: vec4<f32>,
    // The rain (`precip::rain_gpu`): [0] x extinction at the camera (1/m); y light lost at the
    // camera; z extinction coefficient for the weather map; w wet ground strength; [1] x
    // height under which it rains (m); y light lost under the heaviest rain; z map alpha of
    // that rain.
    rain: array<vec4<f32>, 2>,
    // The sea (`sea::SeaState::gpu`): [0] x: waves on; y, z: Jacobians of full and no foam;
    // w: slope variance of the ripples shorter than the waves; [1] x: whitecap cover.
    sea: array<vec4<f32>, 2>,
    // Per wave: [2i] wave vector (rad/m), amplitude (m), phase at the camera (rad);
    // [2i + 1] x: Gerstner steepness.
    waves: array<vec4<f32>, 64>,
    // The shore window (`shore::Shore::gpu`): [0] x, y: camera x and z modulo SHORE_RING; z, w:
    // offset from the camera to the window's centre (m); [1] x: window there; y: debug view
    // (0 off, 1 distance, 2 depth, 3 direction); z: half side of the trusted square (m); w: reach
    // of the distances (m); [2] the peak wave reaching the coasts: ω (rad/s), deep-water
    // wavenumber (rad/m), significant height (m), ω t (rad, wrapped every CREST_LOOP periods);
    // [3] xy: towards where the wind
    // blows; z: breaker ratio (height / depth).
    shore: array<vec4<f32>, 4>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<storage, read> curved: Curved;
// r: climate cloud cover (unused: the clouds come from the weather map), g: snow cover,
// b: temperature ((T + 50 °C) / 100), a: mean height of
// the climate cell (/ 3 500 m), over the whole world (repeat sampler).
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var climate_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var climate_smp: sampler;
// Colour of the world's surface (repeat sampler), for the ground beyond the relief.
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var ground_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var ground_smp: sampler;
// Block textures, one layer per image (`crate::textures`): repeat sampler, crisp up close,
// mipmapped far away.
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var block_tex: texture_2d_array<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var block_smp: sampler;
// Around the camera, per block column (`crate::shore`): r: signed distance to the shore (m,
// > 0 over water), g: water depth smoothed (m, 255 deep; −1: column not held), b: water level
// near the shore modulo LEVEL_LOOP (m; 1000: none), a: travel time of the coastal crests from
// the shore (s, 9999 beyond the reach).
// Texel `(x, z) mod SHORE_RING`, repeat sampler, linear.
@group(constants::MATERIAL_BIND_GROUP) @binding(107) var shore_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(108) var shore_smp: sampler;
// Fetch (`crate::fetch`), km: over the shore window (texel as `shore_tex`), and over the world
// on the climate grid (repeat samplers, linear).
@group(constants::MATERIAL_BIND_GROUP) @binding(109) var fetch_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(110) var fetch_smp: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(111) var fetch_world_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(112) var fetch_world_smp: sampler;
// Colour texture of a horizon level (ultra quality, `horizon::color_texture`), at UV_1 where
// the material channel `y` is -2 (`horizon::HORIZON_TEXTURE`); a white texel elsewhere.
@group(constants::MATERIAL_BIND_GROUP) @binding(113) var horizon_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(114) var horizon_smp: sampler;
// The weather map (`weather::WeatherMap`, repeat sampler): the cloud layers and their shadows.
@group(constants::MATERIAL_BIND_GROUP) @binding(115) var weather_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(116) var weather_smp: sampler;
// The wet ground (`weather::WeatherMap::wet`, repeat sampler): r wetness left by the recent
// rain, g snow share of the precipitation now.
@group(constants::MATERIAL_BIND_GROUP) @binding(117) var wet_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(118) var wet_smp: sampler;
// The volumetric clouds' shadow map (`volumetric::CloudShadow`, repeat sampler, a ring of side
// `curved.clouds.w` m): r, the share of the sun's light reaching height 0 there.
@group(constants::MATERIAL_BIND_GROUP) @binding(119) var cloud_shadow_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(120) var cloud_shadow_smp: sampler;

const WORLD: f32 = 100000.0;
const LIGHT_FADE: f32 = 0.17453292; // 10°
const SKY_LOW: f32 = -0.10471976; // −6°
const CLIMATE_HEIGHT: f32 = 3500.0;
// Kinds of the material channel: `nascio_voxel::mesh::MATERIAL_*` (checked by a test).
const MATERIAL_GROUND: f32 = 0.0;
const MATERIAL_WATER: f32 = 1.0;
const MATERIAL_FOLIAGE: f32 = 2.0;
const MATERIAL_FOLIAGE_CUT: f32 = 3.0;
// Alpha below which foliage is cut out: `curvature::FOLIAGE_CUTOFF` (checked by a test).
const FOLIAGE_CUTOFF: f32 = 0.5;
// Number of waves of the sea: `sea::WAVES` (checked by a test).
const WAVES: u32 = 32u;
const PI: f32 = 3.14159265;
const TAU: f32 = 6.2831853;
const FOAM_ALBEDO: vec3<f32> = vec3<f32>(0.8, 0.82, 0.85);
// The water level is sent modulo this: `shore::LEVEL_LOOP` (checked by a test).
const LEVEL_LOOP: f32 = 64.0;
// Side of the shore window: `shore::RING` (checked by a test).
const SHORE_RING: f32 = 2000.0;

struct ShoreAt {
    // Signed distance to the shore, m (> 0 over water).
    d: f32,
    // Water depth, blocks.
    depth: f32,
    // 1 where the field is known (columns held, inside the trusted window), fading to 0.
    known: f32,
    // Travel time of the coastal crests from the shore, s.
    time: f32,
    // Water level near the shore modulo LEVEL_LOOP, m (> LEVEL_LOOP: none).
    level: f32,
}

// The shore field at `rel` (m from the camera).
fn shore_at(rel: vec2<f32>) -> ShoreAt {
    let uv = (curved.shore[0].xy + rel) / SHORE_RING;
    let t = textureSampleLevel(shore_tex, shore_smp, uv, 0.0);
    let off = abs(rel - curved.shore[0].zw);
    let trusted = curved.shore[1].z;
    let inside = 1.0 - smoothstep(trusted - 32.0, trusted, max(off.x, off.y));
    let held = clamp(t.g + 1.0, 0.0, 1.0);
    return ShoreAt(t.r, max(t.g, 0.0), held * inside * curved.shore[1].x, t.a, t.b);
}

// `ω t` of the coastal waves wraps every this many periods: `shore::CREST_LOOP` (checked by a
// test); the foam's noise wraps with it.
const CREST_LOOP: f32 = 64.0;
// Foam noise: cells of 8 m (12 500 across the world) and eight cells per crest.
const FOAM_CELL: f32 = 8.0;
const FOAM_CELLS: i32 = 12500;
const FOAM_PER_CREST: f32 = 8.0;

// A number in [0, 1) for a lattice point, the lattice wrapping with `period`.
fn foam_hash(i: vec3<i32>, period: vec3<i32>) -> f32 {
    let p = vec3<u32>(((i % period) + period) % period);
    var h = (p.x * 73856093u) ^ (p.y * 19349663u) ^ (p.z * 83492791u);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return f32(h) * (1.0 / 4294967296.0);
}

// Smooth value noise in [0, 1), periodic over `period` cells on each axis.
fn foam_noise(p: vec3<f32>, period: vec3<i32>) -> f32 {
    let i = vec3<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    var v = 0.0;
    for (var c = 0u; c < 8u; c++) {
        let o = vec3<i32>(i32(c & 1u), i32((c >> 1u) & 1u), i32((c >> 2u) & 1u));
        let w = mix(1.0 - u, u, vec3<f32>(o));
        v += w.x * w.y * w.z * foam_hash(i + o, period);
    }
    return v;
}

// Foam of the broken coastal waves: a front on each crest, a trail behind it (seaward) that
// thins out, in patches that travel with the wave. Its noise is tied to the wave, not to the
// ground: across, the point of the shore the wave goes to; along, the count of crests.
fn surf_foam(rel: vec2<f32>, coast: Coast, cfade: f32) -> f32 {
    if coast.breaking * coast.w <= 0.0 {
        return 0.0;
    }
    // Crests passed: 0 on a crest, growing seaward (the crest is where sin(ph) = 1).
    let cyc = (0.25 * TAU - coast.ph) / TAU;
    let u = fract(cyc);
    // Longer trails where the wave has fully broken.
    let trail = mix(0.12, 0.45, coast.breaking);
    let profile = max(exp(-u / trail), smoothstep(0.96, 1.0, u));
    let q = vec2<f32>(curved.sun.x, curved.sun.y) + rel + coast.dir * max(coast.d, 0.0);
    let z = cyc * FOAM_PER_CREST;
    let period = vec3<i32>(FOAM_CELLS, FOAM_CELLS, i32(CREST_LOOP * FOAM_PER_CREST));
    let n = 0.65 * foam_noise(vec3<f32>(q / FOAM_CELL, z), period)
        + 0.35 * foam_noise(vec3<f32>(3.0 * q / FOAM_CELL, 3.0 * z), 3 * period);
    // Torn by the noise, thinner where the noise is low (no flat white sheet).
    let near = smoothstep(0.0, 0.2, profile - 0.8 * (1.0 - n)) * mix(0.7, 1.0, n);
    // Too far for the patches: their mean cover.
    let far = 0.6 * trail;
    return coast.breaking * coast.w * mix(far, near, cfade);
}

const GRAVITY: f32 = 9.81;

// The fetch at `rel` (m from the camera), m: the window's near the camera, the world's beyond.
fn fetch_at(rel: vec2<f32>) -> f32 {
    let near = textureSampleLevel(fetch_tex, fetch_smp, (curved.shore[0].xy + rel) / SHORE_RING, 0.0).r;
    let w = vec2<f32>(curved.sun.x, curved.sun.y) + rel;
    let far = textureSampleLevel(fetch_world_tex, fetch_world_smp, w / WORLD, 0.0).r;
    let off = abs(rel - curved.shore[0].zw);
    let trusted = curved.shore[1].z;
    let inside = (1.0 - smoothstep(trusted - 32.0, trusted, max(off.x, off.y))) * curved.shore[1].x;
    return 1000.0 * mix(far, near, inside);
}

// What a fetch leaves of the wind sea (JONSWAP, Hasselmann et al. 1973): its peak frequency
// (rad/s, never below the fully developed one), its height over the fully developed one, and
// the amplitude of its short waves over the fully developed ones (a young sea is steeper:
// α = 0.076 X^−0.22 against 0.0081).
struct Limit {
    peak: f32,
    ratio: f32,
    boost: f32,
}

fn fetch_limit(fetch: f32) -> Limit {
    let full = max(curved.shore[2].x, 1e-3);
    // The wind of the fully developed peak, ω_p = 0.855 g / U.
    let u = 0.855 * GRAVITY / full;
    let x = max(GRAVITY * fetch / (u * u), 1.0);
    var l: Limit;
    l.peak = max(full, 22.0 * GRAVITY / u * pow(x, -0.33));
    l.ratio = min(1.0, 1.6e-3 * sqrt(x) / 0.21);
    l.boost = sqrt(clamp(9.4 * pow(x, -0.22), 1.0, 2.5));
    return l;
}

// The swash on a beach face (`beach_swash`), each 0 to 1.
struct Swash {
    // Wet sand (darker), up to where the waves run.
    wet: f32,
    // The thin sheet of water running up and down.
    film: f32,
    // Its foam: a lace on the front as it runs up, bubbles left as it drains.
    foam: f32,
}

// The water each wave throws up the beach, at a top face of the land `rel` (m from the camera)
// at world height `hf`. The run-up grows with the waves and an onshore wind, horizontally and
// above the still water: faces higher than it stay dry. Each wave runs up fast and drains slowly,
// some farther than others, out of step along the beach.
fn beach_swash(rel: vec2<f32>, hf: f32) -> Swash {
    var w: Swash;
    w.wet = 0.0;
    w.film = 0.0;
    w.foam = 0.0;
    let hs = curved.shore[2].z;
    let s = shore_at(rel);
    if s.known < 0.01 || s.d >= 0.0 || s.d < -20.0 || s.level > LEVEL_LOOP + 0.5 || hs <= 0.0 {
        return w;
    }
    // Height above the water, the level being known modulo LEVEL_LOOP.
    var rise = hf - s.level;
    rise -= LEVEL_LOOP * round(rise / LEVEL_LOOP);
    let e = 2.0;
    let g = vec2<f32>(
        shore_at(rel + vec2<f32>(e, 0.0)).d - shore_at(rel - vec2<f32>(e, 0.0)).d,
        shore_at(rel + vec2<f32>(0.0, e)).d - shore_at(rel - vec2<f32>(0.0, e)).d
    );
    let landward = -g / max(length(g), 1e-4);
    // The waves of the water next to it: as high as its fetch lets them.
    let ratio = fetch_limit(fetch_at(rel - landward * (8.0 - s.d))).ratio;
    let h = hs * ratio * mix(0.35, 1.0, smoothstep(-0.5, 0.8, dot(curved.shore[3].xy, landward)));
    let reach_x = min(1.5 + 3.0 * h, 16.0);
    let reach_y = min(0.3 + 0.5 * h, 2.5);
    // 0 at the water's edge, 1 at the limit of the run-up (inland or upward).
    let up = max(-s.d / reach_x, max(rise, 0.0) / reach_y);
    if up >= 1.0 || rise < -0.5 {
        return w;
    }
    w.wet = 1.0 - smoothstep(0.7, 1.0, up);
    let q = vec2<f32>(curved.sun.x, curved.sun.y) + rel;
    // Out of step along the beach (cells of 25 m: 4 000 across the world).
    let lag = foam_noise(vec3<f32>(q / 25.0, 0.0), vec3<i32>(4000, 4000, 1));
    let cyc = curved.shore[2].w / TAU + 0.8 * lag;
    let u = fract(cyc);
    // Up in a quarter of the period, down in the rest.
    let rush = select(1.0 - smoothstep(0.25, 1.0, u), smoothstep(0.0, 0.25, u), u < 0.25);
    let crest = i32(floor(cyc));
    let strength = 0.55 + 0.45 * foam_hash(vec3<i32>(crest, 0, 0), vec3<i32>(i32(CREST_LOOP), 1, 1));
    let front = rush * strength;
    w.film = 1.0 - smoothstep(front - 0.1, front, up);
    // Lace on the front (stronger running up), fine bubbles in the sheet, thicker near its
    // front (cells of 0.8 m: 125 000 across the world).
    let lace = (1.0 - smoothstep(0.0, 0.07, abs(up - front))) * select(0.6, 1.0, u < 0.25);
    let near_front = 1.0 - smoothstep(0.0, 0.5, front - up);
    let bubbles = smoothstep(0.6, 0.85, foam_noise(
        vec3<f32>(q / 0.8, cyc * 4.0),
        vec3<i32>(125000, 125000, i32(CREST_LOOP) * 4)
    )) * w.film * mix(0.25, 0.7, near_front);
    w.foam = max(lace * step(0.02, front), bubbles);
    return w;
}

// The waves reaching the coast at a point of the water (`coast_at`).
struct Coast {
    // Weight of the coastal waves: 0 offshore, in deep water, on the ridges between two shores
    // or where the shore is unknown.
    w: f32,
    // How far the long offshore waves give way to the coastal ones (0 offshore).
    cover: f32,
    // Smoothed water depth, m (large where unknown).
    h: f32,
    // Where the waves go (towards the shore), unit.
    dir: vec2<f32>,
    // Local wavenumber (rad/m), amplitude (m), phase (rad) and Gerstner steepness.
    k: f32,
    a: f32,
    ph: f32,
    q: f32,
    // 0 to 1: the waves break here (height near the breaker ratio of the depth).
    breaking: f32,
    // Distance to the shore, m.
    d: f32,
}

// Wavenumber over a depth `h` of a wave of deep-water wavenumber `k0` (Eckart's approximation of
// ω² = g k tanh(k h)).
fn shallow_k(k0: f32, h: f32) -> f32 {
    return k0 / sqrt(tanh(k0 * max(h, 0.3)));
}

// The peak wave of the wind sea near the shore: its crests follow the shore (refraction), get
// closer and higher as the water shallows (dispersion, shoaling), and break where their height
// reaches the breaker ratio of the depth.
fn coast_at(rel: vec2<f32>, ratio: f32) -> Coast {
    var c: Coast;
    c.w = 0.0;
    c.cover = 0.0;
    c.h = 1000.0;
    c.dir = vec2<f32>(1.0, 0.0);
    c.k = 1.0;
    c.a = 0.0;
    c.ph = 0.0;
    c.q = 0.0;
    c.breaking = 0.0;
    let s = shore_at(rel);
    c.d = s.d;
    let reach = curved.shore[1].w;
    let omega = curved.shore[2].x;
    let k0 = curved.shore[2].y;
    let hs = curved.shore[2].z;
    if s.known < 0.01 || s.d <= 0.0 || s.time > 9000.0 || hs <= 0.0 {
        c.h = select(1000.0, max(s.depth, 0.0), s.known > 0.01);
        return c;
    }
    c.h = s.depth;
    // The crests are the level sets of the travel time; they move along its gradient. Taps
    // 2 m apart, within the reached cells (the half floats keep 1/32 s at 60 s).
    let e = 2.0;
    let px = shore_at(rel + vec2<f32>(e, 0.0));
    let nx = shore_at(rel - vec2<f32>(e, 0.0));
    let pz = shore_at(rel + vec2<f32>(0.0, e));
    let nz = shore_at(rel - vec2<f32>(0.0, e));
    let gt = vec2<f32>(
        select(px.time, s.time, px.time > 9000.0) - select(nx.time, s.time, nx.time > 9000.0),
        select(pz.time, s.time, pz.time > 9000.0) - select(nz.time, s.time, nz.time > 9000.0)
    );
    c.dir = -gt / max(length(gt), 1e-6);
    // Ridges between two shores: the distance's gradient falls below 1.
    let gl = length(vec2<f32>(px.d - nx.d, pz.d - nz.d)) / (2.0 * e);
    c.k = shallow_k(k0, c.h);
    c.ph = -omega * s.time - curved.shore[2].w;
    // Shoaling: the energy flux is kept, so the height grows as the group speed falls.
    let kh = min(c.k * max(c.h, 0.3), 10.0);
    let n = 0.5 * (1.0 + 2.0 * kh / sinh(2.0 * kh));
    let cg = n * omega / c.k;
    let cg0 = 0.5 * omega / k0;
    // Less with a wind blowing off the land.
    let onshore = dot(curved.shore[3].xy, c.dir);
    var height = hs * ratio * sqrt(cg0 / cg) * mix(0.35, 1.0, smoothstep(-0.5, 0.8, onshore));
    let breaker = curved.shore[3].z * max(c.h, 0.0);
    // From the first spilling crests to full breaking (gradual: no foam band starts on a line).
    c.breaking = smoothstep(0.55, 1.0, height / max(breaker, 1e-3));
    height = min(height, breaker);
    // A height between the mean and the significant one (Hs / √2).
    c.a = 0.35 * height;
    c.q = min(0.6 + 0.4 * c.breaking, 0.95 / max(c.k * c.a, 1e-4));
    c.cover = (1.0 - smoothstep(0.6 * reach, reach, s.d)) * s.known;
    let shallow = 1.0 - smoothstep(1.0, 3.0, k0 * c.h);
    let ridge = smoothstep(0.5, 0.85, gl);
    c.w = c.cover * shallow * ridge;
    return c;
}

// Debug views of the shore field, on top faces.
fn shore_debug(rel: vec2<f32>, footprint: f32, mode: f32) -> vec3<f32> {
    let s = shore_at(rel);
    // Gradients over a block (taps: the branch is not uniform, no derivatives here), so the
    // lines keep their width on screen however slowly the field changes.
    let px = shore_at(rel + vec2<f32>(1.0, 0.0));
    let nx = shore_at(rel - vec2<f32>(1.0, 0.0));
    let pz = shore_at(rel + vec2<f32>(0.0, 1.0));
    let nz = shore_at(rel - vec2<f32>(0.0, 1.0));
    let g = 0.5 * vec2<f32>(px.d - nx.d, pz.d - nz.d);
    let gh = 0.5 * vec2<f32>(px.depth - nx.depth, pz.depth - nz.depth);
    let wd = 1.5 * footprint * max(length(g), 1e-3);
    let wh = 1.5 * footprint * max(length(gh), 1e-3);
    var c: vec3<f32>;
    if mode > 3.5 {
        // Fetch on a log scale, 1 m (yellow) to 1 000 km (dark blue), lines every decade.
        let lf = log2(max(fetch_at(rel), 1.0)) / log2(10.0);
        let t = clamp(lf / 6.0, 0.0, 1.0);
        c = mix(vec3<f32>(1.0, 0.9, 0.3), vec3<f32>(0.05, 0.1, 0.5), t);
        c *= 1.0 - 0.6 * iso(lf, 1.0, 0.05);
        return c;
    } else if mode < 1.5 {
        let t = clamp(abs(s.d) / 64.0, 0.0, 1.0);
        c = select(mix(vec3<f32>(1.0, 0.85, 0.3), vec3<f32>(0.35, 0.18, 0.05), t),
                   mix(vec3<f32>(0.3, 0.95, 1.0), vec3<f32>(0.05, 0.1, 0.45), t), s.d > 0.0);
        c *= 1.0 - 0.6 * iso(s.d, 4.0, wd);
        c = mix(c, vec3<f32>(1.0, 0.0, 0.0), iso(s.d, 1000.0, 2.0 * wd));
    } else if mode < 2.5 {
        let t = clamp(s.depth / 32.0, 0.0, 1.0);
        c = select(vec3<f32>(0.5), mix(vec3<f32>(0.4, 1.0, 0.5), vec3<f32>(0.05, 0.05, 0.5), t), s.depth > 0.5);
        c *= 1.0 - 0.6 * iso(s.depth, 2.0, wh);
    } else {
        // The travel time's gradient: where the coastal waves come from.
        let gt = 0.5 * vec2<f32>(px.time - nx.time, pz.time - nz.time);
        let dir = gt / max(length(gt), 1e-6);
        let gs = g;
        // Towards +x red, towards +z blue; darker where the gradient is not 1 (ridges between
        // two shores, the reach, the edges of the window).
        c = vec3<f32>(0.5 + 0.5 * dir.x, 0.5, 0.5 + 0.5 * dir.y)
            * (1.0 - 0.7 * clamp(abs(length(gs) - 1.0), 0.0, 1.0));
        c = mix(c, vec3<f32>(0.0), iso(s.d, 1000.0, 2.0 * wd));
    }
    // Unknown: magenta.
    return mix(vec3<f32>(1.0, 0.0, 1.0), c, s.known);
}

// 1 on the lines `v = k · step` (`step` large: only `v = 0`), `width` m wide in `v`.
fn iso(v: f32, step: f32, width: f32) -> f32 {
    let m = abs(v - step * round(v / step));
    return 1.0 - smoothstep(0.5 * width, width, m);
}


// Snow cover at a fragment of world height `h`: the cell's cover, less snow below the cell's
// mean height, more above it where it is cold enough (no summer snow on warm peaks).
fn snow_cover(climate: vec4<f32>, h: f32) -> f32 {
    let t_cell = climate.b * 100.0 - 50.0;
    let dt = -curved.snow.y * (h - climate.a * CLIMATE_HEIGHT);
    let t_local = t_cell + dt;
    let k = curved.snow.z;
    if dt > 0.0 {
        return clamp(climate.g - k * dt, 0.0, 1.0);
    }
    let cold = 1.0 - smoothstep(0.0, 5.0, t_local);
    return clamp(climate.g - k * dt * cold, 0.0, 1.0);
}

// The sea's surface at `rel` (m from the camera), seen with pixels of `footprint` m.
struct Sea {
    // Normal of the waves (world, y up).
    n: vec3<f32>,
    // Jacobian of the horizontal Gerstner displacement: small where the crests pinch.
    jac: f32,
    // Slope variance of the waves too short for the pixels (they widen the glint).
    lost: f32,
    // Share of the waves' slope variance lost to the pixels (0 near, 1 far).
    lost_share: f32,
    // Breaks the foam into patches (0 to 1).
    breakup: f32,
    // Foam of the breaking coastal waves (0 to 1).
    surf: f32,
}

// Sum of Gerstner waves (normals only: the faces stay flat). Waves shorter than about four
// pixels fade out, their slopes go to the glint's width.
fn sea_surface(rel: vec2<f32>, footprint: f32, coast: Coast, limit: Limit) -> Sea {
    let peak = limit.peak;
    // Waves longer than the fetch-limited peak are not there (the spectrum's low-frequency
    // side, exp(−1.25 (ω_p / ω)⁴), from the fully developed peak to this one).
    let full = curved.shore[2].x;
    let shift = 0.625 * (pow(peak, 4.0) - pow(full, 4.0));
    var n = vec3<f32>(0.0, 1.0, 0.0);
    var jxx = 0.0;
    var jzz = 0.0;
    var jxz = 0.0;
    var lost = 0.0;
    var all = 1e-9;
    var b = 0.0;
    for (var i = 0u; i < WAVES; i++) {
        let w = curved.waves[2u * i];
        // Steeper short waves, with the steepness lowered as much: crests never loop.
        let q = curved.waves[2u * i + 1u].x / limit.boost;
        let kl = max(length(w.xy), 1e-6);
        let d = w.xy / kl;
        // The long waves that feel the bottom give way to the coastal ones near the shore.
        let bottom = mix(1.0, smoothstep(0.4, 1.5, kl * coast.h), coast.cover);
        let w4 = GRAVITY * GRAVITY * kl * kl;
        let slope = kl * w.z * bottom * exp(-shift / w4) * limit.boost;
        // Too short for the pixels: its slopes widen the glint.
        let fade = 1.0 - smoothstep(0.07, 0.18, footprint * kl / TAU);
        lost += 0.5 * slope * slope * (1.0 - fade * fade);
        all += 0.5 * slope * slope;
        // Nothing to draw: a wave the wind leaves flat, or too short for the pixels.
        if slope * fade < 1e-4 {
            continue;
        }
        let ph = dot(w.xy, rel) + w.w;
        let s = sin(ph);
        let c = cos(ph);
        let f = slope * fade;
        n.x -= d.x * f * c;
        n.z -= d.y * f * c;
        n.y -= q * f * s;
        jxx += q * f * d.x * d.x * s;
        jzz += q * f * d.y * d.y * s;
        jxz += q * f * d.x * d.y * s;
        // Twice the phase of the shorter waves: still whole crests across the world.
        if i >= WAVES - 12u {
            b += sin(2.0 * ph + 0.7 * c) * fade;
        }
    }
    // The coastal wave, on top.
    let cfade = 1.0 - smoothstep(0.07, 0.18, footprint * coast.k / TAU);
    let cf = coast.k * coast.a * coast.w * cfade;
    if cf > 1e-4 {
        let s = sin(coast.ph);
        let c = cos(coast.ph);
        let d = coast.dir;
        n.x -= d.x * cf * c;
        n.z -= d.y * cf * c;
        n.y -= coast.q * cf * s;
        jxx += coast.q * cf * d.x * d.x * s;
        jzz += coast.q * cf * d.y * d.y * s;
        jxz += coast.q * cf * d.x * d.y * s;
    }
    var out: Sea;
    out.surf = surf_foam(rel, coast, cfade);
    out.n = normalize(n);
    out.jac = (1.0 - jxx) * (1.0 - jzz) - jxz * jxz;
    out.lost = lost;
    out.lost_share = lost / all;
    out.breakup = smoothstep(-1.2, 1.0, b);
    return out;
}

// Fresnel reflectance of water (Schlick, F0 = 0.02).
fn water_fresnel(c: f32) -> f32 {
    return 0.02 + 0.98 * pow(1.0 - clamp(c, 0.0, 1.0), 5.0);
}

// Sun glint on a sea of slope variance `var` around the normal `n` (Cox and Munk), relative
// to the direct light of a face turned to the sun.
fn sea_glint(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, s2: f32) -> f32 {
    if dot(n, l) <= 0.0 {
        return 0.0;
    }
    let h = normalize(l + v);
    let c = max(dot(h, n), 1e-3);
    let c2 = c * c;
    let p = exp(-(1.0 - c2) / (c2 * s2)) / (PI * s2);
    let cv = max(dot(n, v), 0.05);
    return min(PI * water_fresnel(dot(h, v)) * p / (4.0 * cv * c2 * c2), 60.0);
}

// World position of a local point, lowered by the display curvature.
fn curved_world(world_from_local: mat4x4<f32>, local: vec3<f32>) -> vec4<f32> {
    var world = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(local, 1.0));
    let d = world.xz - curved.drop.yw;
    world.y -= curved.drop.x * dot(d, d);
    return world;
}

// Chunk vertices in the compact format (`nascio_chunk::packed`): every attribute decoded from
// three words (the viewer sets the VERTEX_* flags these meshes would otherwise lack).
@if(PACKED_VERTEX)
struct PackedVertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) packed: vec3<u32>,
}

@if(PACKED_VERTEX)
@vertex
fn vertex(vertex_in: PackedVertex) -> VertexOutput {
    var out: VertexOutput;
    let v = unpack(vertex_in.packed);
    let world_from_local = mesh_functions::get_world_from_local(vertex_in.instance_index);
    out.world_position = curved_world(world_from_local, v.position);
    out.position = position_world_to_clip(out.world_position.xyz);
    out.world_normal = mesh_functions::mesh_normal_local_to_world(v.normal, vertex_in.instance_index);
    out.uv = v.material;
    out.uv_b = v.uv;
    out.color = v.color;
@if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = vertex_in.instance_index;
@if(VISIBILITY_RANGE_DITHER)
    out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(
        vertex_in.instance_index, world_from_local[3]);
    return out;
}
@else
@vertex
fn vertex(vertex_in: Vertex) -> VertexOutput {
    var out: VertexOutput;
    let v = decompress_vertex(vertex_in, vertex_in.instance_index);
    let world_from_local = mesh_functions::get_world_from_local(vertex_in.instance_index);
    out.world_position = curved_world(world_from_local, v.position);
    out.position = position_world_to_clip(out.world_position.xyz);

@if(VERTEX_NORMALS)
    out.world_normal = mesh_functions::mesh_normal_local_to_world(v.normal, vertex_in.instance_index);

@if(VERTEX_UVS_A)
    out.uv = v.uv;
@if(VERTEX_UVS_B)
    out.uv_b = v.uv_b;
@if(VERTEX_COLORS)
    out.color = v.color;
@if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = vertex_in.instance_index;
@if(VISIBILITY_RANGE_DITHER)
    out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(
        vertex_in.instance_index, world_from_local[3]);

    return out;
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    // Size of a pixel on the surface, m (uniform control flow: before any branch).
    let footprint = max(length(dpdx(in.world_position.xz)), length(dpdy(in.world_position.xz)));
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    // Material channel (UV0, `nascio_voxel::mesh::MeshData::material`): kind and texture layer
    // (`y`, -1: none). Meshes without it are ground.
    var material = vec2<f32>(MATERIAL_GROUND, -1.0);
@if(VERTEX_UVS_A)
    material = in.uv;
    let is_water = abs(material.x - MATERIAL_WATER) < 0.5;
    // Foliage: a little less snow on its tops.
    let is_cut = abs(material.x - MATERIAL_FOLIAGE_CUT) < 0.5;
    let is_foliage = abs(material.x - MATERIAL_FOLIAGE) < 0.5 || is_cut;
    pbr_input.material.base_color = alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color
    );
    var albedo = pbr_input.material.base_color.rgb;
    var alpha = pbr_input.material.base_color.a;
    // Textured faces: the vertex colour (tint and occlusion) times the texture of their layer,
    // repeated once per block (UV_1 in blocks). Sampled everywhere (uniform control flow for
    // the mip derivatives), used where the layer is >= 0.
    var tex_uv = vec2<f32>(0.0, 0.0);
@if(VERTEX_UVS_B)
    tex_uv = in.uv_b;
    let layer = i32(max(material.y, 0.0) + 0.5);
    let texel = textureSample(block_tex, block_smp, tex_uv, layer);
    albedo *= select(vec3<f32>(1.0), texel.rgb, material.y >= 0.0);
    // Horizon levels of the ultra quality: the colour of their texture (the vertex colour
    // keeps the skirts' shade).
    let horizon_texel = textureSample(horizon_tex, horizon_smp, tex_uv);
    albedo *= select(vec3<f32>(1.0), horizon_texel.rgb, material.y < -1.5);
    // Near foliage is cut out by its texture's alpha (alpha-mask material; the prepass does
    // the same for the shadows). Other faces, far foliage included, stay opaque.
    if is_cut && material.y >= 0.0 && texel.a < FOLIAGE_CUTOFF {
        discard;
    }
    let n = pbr_input.N;

    // World position of the fragment (camera-relative offsets are exact across the seam).
    let rel = in.world_position.xz - curved.drop.yw;
    let wx = curved.sun.x + rel.x;
    let wz = curved.sun.y + rel.y;
    var sun = local_sun(rel.x, wz, curved.sun.z, curved.sun.w, curved.seam);
    // The seam band fades out with the distance, before the edge of the relief: the far ground
    // has none (see `air_seam_without_band`).
    let band_off = smoothstep(0.5 * curved.haze.y, curved.haze.y, length(rel));
    if band_off > 0.0 && sun.s < curved.seam.z {
        let free = local_sun(rel.x, wz, curved.sun.z, curved.sun.w, air_seam_without_band(curved.seam));
        sun.e_vis = mix(sun.e_vis, free.e_vis, band_off);
        sun.dir = normalize(mix(sun.dir, free.dir, band_off));
    }

    let climate = textureSample(climate_tex, climate_smp, vec2<f32>(wx, wz) / WORLD);
    // Low cover over the fragment (c_min of the seam included in the map; forced by
    // `--clouds`), for the sky light.
    let wmap = textureSampleLevel(weather_tex, weather_smp, vec2<f32>(wx, wz) / WORLD, 0.0);
    let cloud = cloud_cover(wmap);
    // Under the rain the light dims (the rain of the point, from the map).
    let rain_dark = curved.rain[1].y * smoothstep(0.0, max(curved.rain[1].z, 1e-3), wmap.a);
    // Wet ground: the rain of the last hours (none on the water, nor under snow).
    let wet_map = textureSampleLevel(wet_tex, wet_smp, vec2<f32>(wx, wz) / WORLD, 0.0);
    var wet = 0.0;

    // Seasonal snow: a thin layer on the upward faces of land blocks (not on water), never on
    // their sides or undersides (author's decision). Foliage keeps a hint of green on top.
    // World height of the fragment (the display drop undone), for the snow and the haze.
    let hf = in.world_position.y + curved.drop.x * dot(rel, rel) - curved.drop.z + curved.snow.x;
    if !is_water {
        let facing = smoothstep(0.5, 0.9, n.y) * select(1.0, 0.9, is_foliage);
        let snow = smoothstep(0.15, 0.6, snow_cover(climate, hf)) * facing;
        albedo = mix(albedo, vec3<f32>(0.86, 0.89, 0.93), snow);
        // Wet faces are darker (the sides less, foliage less); the tops shine below.
        wet = wet_map.r * curved.rain[0].w * (1.0 - snow);
        let side = mix(0.5, 1.0, smoothstep(0.3, 0.9, n.y));
        albedo *= 1.0 - wet * side * select(0.4, 0.2, is_foliage);
    }
    // The swash on the beach: wet sand darker, under a sheet of water and its foam.
    var swash = Swash(0.0, 0.0, 0.0);
    if !is_water && !is_foliage && n.y > 0.5 && curved.sea[0].x > 0.5 {
        swash = beach_swash(rel, hf);
        albedo *= mix(1.0, 0.6, swash.wet);
    }

    var shade = cloud_shadow(vec2<f32>(wx, wz), hf, sun.dir, footprint, weather_tex, weather_smp, curved.clouds.xy);
    let ring = curved.clouds.w;
    if ring > 0.0 {
        // The volumetric clouds' map, where the ray to the camera's sun (the map's) crosses
        // height 0; the thin layers' shadows beyond its ring.
        let sd = curved.air.xyz;
        let q = vec2<f32>(wx, wz) - sd.xz / max(sd.y, 0.05) * hf;
        var off = q - curved.sun.xy;
        off -= WORLD * round(off / WORLD);
        let r = max(abs(off.x), abs(off.y)) / (0.5 * ring);
        let inside = 1.0 - smoothstep(0.8, 0.95, r);
        if inside > 0.0 {
            // Four taps on a rotated grid, ±0.6 texel: a penumbra of about two texels, no
            // bilinear stairs.
            let uv = q / ring;
            let t = 0.6 / vec2<f32>(textureDimensions(cloud_shadow_tex));
            let v = 0.25 * (textureSampleLevel(cloud_shadow_tex, cloud_shadow_smp, uv + vec2<f32>(t.x, 0.5 * t.y), 0.0).r
                + textureSampleLevel(cloud_shadow_tex, cloud_shadow_smp, uv + vec2<f32>(-t.x, -0.5 * t.y), 0.0).r
                + textureSampleLevel(cloud_shadow_tex, cloud_shadow_smp, uv + vec2<f32>(-0.5 * t.x, t.y), 0.0).r
                + textureSampleLevel(cloud_shadow_tex, cloud_shadow_smp, uv + vec2<f32>(0.5 * t.x, -t.y), 0.0).r);
            shade = mix(shade, v, inside);
        }
    }
    let direct = smoothstep(0.0, LIGHT_FADE, sun.e_vis) * curved.light.y * shade * (1.0 - 0.5 * rain_dark);
    let sky = smoothstep(SKY_LOW, LIGHT_FADE, sun.e_vis);
    let warm = smoothstep(0.0, 0.35, sun.e_vis);
    let sun_color = mix(vec3<f32>(1.0, 0.6, 0.35), vec3<f32>(1.0, 0.96, 0.9), warm);
    let sky_color = mix(vec3<f32>(0.42, 0.47, 0.56), vec3<f32>(0.5, 0.52, 0.55), cloud);
    let night = vec3<f32>(0.035, 0.045, 0.08) * curved.light.w;
    var ambient = night + sky_color * sky * curved.light.z * (1.0 - rain_dark);

    var shadow = 1.0;
    if curved.light.x > 0.5 && lights.n_directional_lights > 0u {
        let light = lights.directional_lights[0];
        if (light.flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
            let view_z = position_world_to_view(in.world_position.xyz).z;
            shadow = shadows::fetch_directional_shadow(0u, in.world_position, pbr_input.world_normal, view_z, in.position.xy);
        }
    }
    let air = Air(curved.air.xyz, curved.air.w, curved.haze.x, curved.snow.x, curved.drop.x, curved.sun.x, curved.sun.y, curved.sun.z, curved.sun.w, curved.seam, vec4<f32>(curved.rain[0].xyz, curved.rain[1].x));
    let lambert = max(dot(n, sun.dir), 0.0);
    var color = albedo * (ambient + sun_color * direct * lambert * shadow);

    if wet > 0.0 && !is_foliage && n.y > 0.9 {
        // A soaked flat top mirrors a little of the sky: only once the water stays on it
        // (damp soil is matt), and weakly (rough soil, `[render.precipitation] wet_gloss`).
        let v = pbr_input.V;
        let up_n = vec3<f32>(0.0, 1.0, 0.0);
        var r = reflect(-v, up_n);
        r.y = abs(r.y);
        let f = water_fresnel(dot(up_n, v));
        let film = smoothstep(0.5, 1.0, wet / max(curved.rain[0].w, 1e-3));
        color = mix(color, air_colour(air, r, r.y) * (1.0 - rain_dark), f * film * curved.rain[1].w);
    }
    if swash.film > 0.0 || swash.foam > 0.0 {
        // A sheet of water on the sand: the sky it mirrors, then its foam.
        let v = pbr_input.V;
        let up_n = vec3<f32>(0.0, 1.0, 0.0);
        var r = reflect(-v, up_n);
        r.y = abs(r.y);
        let f = water_fresnel(dot(up_n, v));
        let sheet = color * (1.0 - f) * 0.9 + air_colour(air, r, r.y) * f;
        color = mix(color, sheet, swash.film);
        let foam_lit = FOAM_ALBEDO * (ambient + sun_color * direct * max(sun.dir.y, 0.0) * shadow);
        color = mix(color, foam_lit, swash.foam);
    }
    if is_water && n.y > 0.5 && curved.sea[0].x > 0.5 {
        // Water seen from above: the waves of the wind (`sea.rs`). The body of the water
        // keeps its colour, the sky it mirrors and the sun's glint come on top, then the foam
        // where the crests pinch.
        let v = pbr_input.V;
        let limit = fetch_limit(fetch_at(rel));
        let sea = sea_surface(rel, footprint, coast_at(rel, limit.ratio), limit);
        let wn = sea.n;
        let body = albedo * (ambient + sun_color * direct * max(dot(wn, sun.dir), 0.0) * shadow);
        var r = reflect(-v, wn);
        r.y = abs(r.y);
        let f = water_fresnel(dot(wn, v));
        let glint = sea_glint(wn, v, sun.dir, curved.sea[0].w + sea.lost);
        color = body * (1.0 - f) + air_colour(air, r, r.y) * f
            + sun_color * direct * shadow * glint;
        alpha = mix(alpha, 1.0, f);
        // Foam: on the pinched crests near, the mean whitecap cover far away.
        // (No foam: both thresholds are -1, and smoothstep with equal edges is undefined.)
        let has_foam = curved.sea[1].x > 0.0;
        let crest = select(0.0, smoothstep(curved.sea[0].z, curved.sea[0].y, sea.jac) * sea.breakup, has_foam);
        let foam = max(mix(crest, 0.7 * curved.sea[1].x, sea.lost_share), sea.surf);
        let foam_lit = FOAM_ALBEDO * (ambient + sun_color * direct * max(sun.dir.y, 0.0) * shadow);
        color = mix(color, foam_lit, foam);
        alpha = mix(alpha, 1.0, foam);
    } else if is_water {
        // Sides of water blocks, or waves off: sun glint and a little sky reflection.
        let r = reflect(-sun.dir, n);
        let glint = pow(max(dot(r, pbr_input.V), 0.0), 80.0) * direct * shadow;
        let fresnel = pow(1.0 - max(dot(n, pbr_input.V), 0.0), 4.0);
        color += sun_color * glint * 2.0 + sky_color * sky * fresnel * 0.3;
    }

    // Haze, then the far edge of the relief fades into the far ground of the sky dome (the
    // same air: no seam between the relief and the curvature of the planet). Where the dome
    // shows the sky behind (a mountain above the horizon), the relief stays opaque, hazed by
    // its distance: fading it there would let the sky show through the mountains.
    let to_frag = in.world_position.xyz - curved.drop.yzw;
    let len = length(to_frag);
    let d = to_frag / max(len, 1e-3);
    color = air_haze(air, d, len, hf, vec4<f32>(sun.dir, sun.e_vis), color);
    let edge = smoothstep(curved.haze.y, curved.haze.z, length(rel));
    if edge > 0.0 {
        let t = d.y / max(length(d.xz), 1e-5);
        let dip = sqrt(4.0 * max(air.k, 0.0) * max(air.h, 0.0));
        let ground_behind = 1.0 - smoothstep(-dip - 0.002, -dip + 0.002, t);
        if ground_behind > 0.0 {
            color = mix(color, atmosphere(air, d, ground_tex, ground_smp, weather_tex, weather_smp), edge * ground_behind);
        }
    }
    // The cloud layers between the camera and the relief.
    let pix = 2.0 / (view.clip_from_view[1][1] * view.viewport.w);
    if curved.clouds.z > 0.5 {
        color = clouds_over(air, d, length(rel), pix, color, weather_tex, weather_smp, curved.clouds.xy).rgb;
    }
    // The rain in front of all.
    color = rain_over(air, d, length(rel), color, weather_tex, weather_smp).rgb;

    if curved.shore[1].y > 0.5 && n.y > 0.5 {
        color = shore_debug(rel, max(footprint, 0.05), curved.shore[1].y);
        alpha = 1.0;
    }

    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr_input, vec4<f32>(color, alpha));
    return out;
}
