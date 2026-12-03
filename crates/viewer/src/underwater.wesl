// The view under water (`underwater.rs`): a full-screen pass over the main pass, before the
// tone mapping, run only while the eyes are in water.
//
// For each pixel, with `dir` the view direction, `dist` the distance to the fragment (endless
// for the sky) and `e` the depth of the eye below the surface (taken flat):
// - the view ray is under water for `L = min(dist, e / dir.y)`: it leaves through the surface
//   when it looks up;
// - the fragment lies `z = e - dir.y · dist` below the surface (0 above it): the daylight that
//   lit it came down that far;
// - its colour is dimmed by `exp(-K z - σ L)`, σ the extinction of a view ray and K the
//   (smaller) attenuation of the daylight going down, per channel (red goes first);
// - the water adds the light it scatters along the ray, lit from above:
//   ∫₀ᴸ σ S exp(-K (e - dir.y t)) exp(-σ t) dt = σ S exp(-K e) (1 - exp(-a L)) / a, with
//   a = σ - K dir.y: bright towards the surface, dark towards the depths, darker with `e`.
// Seen from below, the surface lets the outside through only within Snell's window
// (cos θ > √(1 - 1/n²)); beyond it, it mirrors the water under it.
//
// The surface seen from below is a sum of travelling waves with whole crests across a tile of
// WAVE_TILE metres (it wraps with the torus) and frequencies that loop over ANIM_PERIOD seconds
// (a fraction of deep water's ω = √(g k)), computed once on the CPU. Their normal bends the view ray through
// the surface: the window's edge trembles, the outside is sampled where the bent ray points,
// and the sun glints where the bent ray meets it. Sunlight, refracted into the water, is
// scattered towards the eye along the ray (a short march), brighter towards the sun (forward
// scattering) and where the longer waves focus it: the shafts. The relief casts no shadow in
// them.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;

struct Underwater {
    // rgb: extinction σ (1/m); w: 1 under water.
    extinction: vec4<f32>,
    // rgb: scattered colour S times the light at the surface; w: eye depth e (m).
    scatter: vec4<f32>,
    // x: cos of the edge of Snell's window; y: half width of its blur; z: window on.
    window: vec4<f32>,
    // rgb: attenuation K of the daylight going down (1/m).
    light: vec4<f32>,
    // xyz: towards the sun at the camera (in the air).
    sun: vec4<f32>,
    // rgb: colour of the direct sunlight at the surface.
    sun_color: vec4<f32>,
    // x: time within ANIM_PERIOD (s); y, z: eye x and z within WAVE_TILE (m); w: wave slope.
    anim: vec4<f32>,
    // x: shaft strength (1/m); y: glint strength; z: shaft length (relative).
    fx: vec4<f32>,
    // The surface's waves, longest first (`underwater::waves`): xy wave vector (rad/m), z
    // angular frequency (rad/s). Whole crests across WAVE_TILE, whole turns per ANIM_PERIOD.
    waves: array<vec4<f32>, 20>,
}

@group(0) @binding(0) var<uniform> view: View;
@if(MULTISAMPLED)
@group(0) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(0) @binding(1) var depth_texture: texture_depth_2d;
@group(0) @binding(2) var color_texture: texture_2d<f32>;
@group(0) @binding(3) var color_sampler: sampler;
@group(0) @binding(4) var<uniform> water: Underwater;

// An endless path, m (every channel is gone well before).
const FAR: f32 = 1.0e5;
const TAU: f32 = 6.2831853;
// `underwater::WAVE_TILE_M` and `underwater::ANIM_PERIOD_S` (checked by a test).
const WAVE_TILE: f32 = 200.0;
const ANIM_PERIOD: f32 = 360.0;
// `underwater::WAVES` (checked by a test).
const WAVES: u32 = 20u;
// Waves FOCUS_FIRST .. FOCUS_FIRST + FOCUS_WAVES (3.4 to 1.5 m) focus the light into the
// shafts.
const FOCUS_FIRST: u32 = 3u;
const FOCUS_WAVES: u32 = 5u;
// Steps of the march along the view ray, and its longest reach (m).
const STEPS: u32 = 16u;
const MARCH_MAX: f32 = 40.0;
const WATER_INDEX: f32 = 1.33;

// Phase of wave `i` at `xz` (m, within the tile around the eye).
fn wave_phase(i: u32, xz: vec2<f32>) -> f32 {
    let w = water.waves[i];
    return dot(w.xy, xz) - w.z * water.anim.x;
}

// Upward normal of the surface at `xz` seen `t` metres away: each wave has the same slope,
// waves shorter than a few pixels there fade out (no shimmering far away).
fn surface_normal(xz: vec2<f32>, t: f32) -> vec3<f32> {
    if water.anim.w <= 0.0 {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    // Four pixels at distance t (clip_from_view[1][1] = 1 / tan(fov / 2)).
    let footprint = 8.0 * t / (view.clip_from_view[1][1] * max(view.viewport.w, 1.0));
    var g = vec2<f32>(0.0);
    for (var i = 0u; i < WAVES; i++) {
        let k = water.waves[i].xy;
        let kl = length(k);
        let fade = clamp(TAU / (kl * max(footprint, 1.0e-4)) - 1.0, 0.0, 1.0);
        g += fade * cos(wave_phase(i, xz)) * k / kl;
    }
    g *= water.anim.w;
    return normalize(vec3<f32>(-g.x, 1.0, -g.y));
}

// How much the waves focus the sunlight passing the surface at `xz`: 1 on average, thin
// bright streaks where their crests gather it.
fn focus(xz: vec2<f32>) -> f32 {
    var h = 0.0;
    for (var i = FOCUS_FIRST; i < FOCUS_FIRST + FOCUS_WAVES; i++) {
        h += sin(wave_phase(i, xz));
    }
    // h / √(n/2) is about a unit normal variable; its upper tail makes the streaks.
    let x = max(h * 0.63 - 0.3, 0.0);
    return 4.0 * x * x;
}

// Forward scattering of the water (Henyey–Greenstein, g = 0.6), 1 for an isotropic medium.
fn phase(c: f32) -> f32 {
    let g = 0.6;
    let d = 1.0 + g * g - 2.0 * g * c;
    return (1.0 - g * g) / (d * sqrt(d));
}

// (1 - exp(-a L)) / a per channel, and its limit L (1 - a L / 2) when a L is tiny.
fn path_integral(a: vec3<f32>, l: f32) -> vec3<f32> {
    let al = a * l;
    let exact = (1.0 - exp(-al)) / max(a, vec3<f32>(1.0e-6));
    return select(exact, l * (1.0 - 0.5 * al), al < vec3<f32>(1.0e-3));
}

// Light scattered towards the eye along `l` metres of the ray `dir_y` from depth `e`.
fn scattered(sigma: vec3<f32>, k: vec3<f32>, e: f32, dir_y: f32, l: f32) -> vec3<f32> {
    return water.scatter.rgb * exp(-k * e) * sigma * path_integral(sigma - k * dir_y, l);
}

// Screen position of the direction `d` from the camera.
fn screen_uv(d: vec3<f32>) -> vec2<f32> {
    let clip = view.clip_from_world * vec4<f32>(view.world_position + d * 100.0, 1.0);
    let ndc = clip.xy / max(clip.w, 1.0e-4);
    return clamp(vec2<f32>(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y), vec2<f32>(0.0), vec2<f32>(1.0));
}

// Sunlight scattered towards the eye along the first `l` metres of the ray (shafts).
fn shafts(pixel: vec2<f32>, dir: vec3<f32>, e: f32, l: f32, sigma: vec3<f32>, k: vec3<f32>) -> vec3<f32> {
    // Towards the sun under the water (refracted through a flat surface).
    let s = water.sun.xyz;
    let down = refract(-s, vec3<f32>(0.0, 1.0, 0.0), 1.0 / WATER_INDEX);
    let off = water.fx.x <= 0.0 || dot(water.sun_color.rgb, vec3<f32>(1.0)) <= 0.0;
    if off || s.y <= 0.02 || dot(down, down) < 0.5 {
        return vec3<f32>(0.0);
    }
    let u = -down;
    let reach = min(l, MARCH_MAX);
    // Interleaved gradient noise: the steps start at a different offset in each pixel. They
    // are denser near the eye (t ∝ f²), where the shafts are widest on the screen.
    let jitter = fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < STEPS; i++) {
        let f = (f32(i) + jitter) / f32(STEPS);
        let t = reach * f * f;
        let dt = 2.0 * reach * f / f32(STEPS);
        let z = max(e - dir.y * t, 0.0);
        // Where this sunlight came through the surface.
        let xz = water.anim.yz + dir.xz * t + u.xz * (z / u.y);
        sum += focus(xz) * exp(-k * (z / (u.y * water.fx.z)) - sigma * t) * dt;
    }
    // A paler colour than the water's: the sunlight is white, the water takes its red away.
    let tint = mix(vec3<f32>(1.0), water.scatter.rgb / max(water.scatter.g, 1.0e-4), 0.5);
    let b = water.fx.x * 0.1 * tint;
    return water.sun_color.rgb * b * phase(dot(dir, u)) * sum;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    var color = textureSample(color_texture, color_sampler, in.uv).rgb;
    let depth = textureLoad(depth_texture, vec2<i32>(in.position.xy), 0);
    let ndc = vec2<f32>(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
    // Direction through the near plane (reverse Z: depth 1), distance from the depth (0: sky).
    // From the view space: a point of the near plane minus the camera's position loses most
    // of its precision far from the render origin.
    let near = view.view_from_clip * vec4<f32>(ndc, 1.0, 1.0);
    let dir = normalize((view.world_from_view * vec4<f32>(near.xyz / near.w, 0.0)).xyz);
    var dist = FAR;
    if depth > 0.0 {
        let p = view.view_from_clip * vec4<f32>(ndc, depth, 1.0);
        dist = min(length(p.xyz / p.w), FAR);
    }

    let sigma = water.extinction.rgb;
    let k = water.light.rgb;
    let e = water.scatter.w;
    var to_surface = FAR;
    if dir.y > 1.0e-4 {
        to_surface = min(e / dir.y, FAR);
    }
    let l = min(dist, to_surface);
    let below = max(e - dir.y * dist, 0.0);
    let through = dist > to_surface;

    // Through the surface: the ray bent by the waves' normal, the outside sampled where it
    // points, the sun's glints where it meets the sun.
    var normal = vec3<f32>(0.0, 1.0, 0.0);
    var glint = vec3<f32>(0.0);
    if through {
        normal = surface_normal(water.anim.yz + dir.xz * to_surface, to_surface);
        let bent = refract(dir, -normal, WATER_INDEX);
        let level = refract(dir, vec3<f32>(0.0, -1.0, 0.0), WATER_INDEX);
        if dot(bent, bent) > 0.5 && dot(level, level) > 0.5 {
            let seen = normalize(dir + (bent - level));
            color = textureSample(color_texture, color_sampler, screen_uv(seen)).rgb;
            let c = max(dot(bent, water.sun.xyz), 0.0);
            glint = water.sun_color.rgb * water.fx.y * (pow(c, 3000.0) * 20.0 + 0.5 * pow(c, 300.0));
        }
    }

    let inscatter = scattered(sigma, k, e, dir.y, l)
        + shafts(in.position.xy, dir, e, l, sigma, k);
    var out = (color + glint) * exp(-k * below - sigma * l) + inscatter;

    // Outside Snell's window (measured on the waves' normal): the water mirrored from the
    // surface down (an endless ray from depth 0, going down as steeply as this one goes up).
    if through && water.window.z > 0.5 {
        let edge = water.window.x;
        let c = dot(dir, normal);
        let open = smoothstep(edge - water.window.y, edge + water.window.y, c);
        let mirrored = water.scatter.rgb * sigma / (sigma + k * dir.y);
        let reflected = mirrored * exp(-sigma * to_surface) + inscatter;
        out = mix(reflected, out, open);
    }
    return vec4<f32>(out, 1.0);
}
