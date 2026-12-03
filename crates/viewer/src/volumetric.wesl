// Volumetric clouds (`volumetric.rs`, spec §4.7 rendering step c): a ray march at a fraction of
// the screen's resolution, composited over the image by `volumetric_composite.wesl`.
//
// Each pixel follows its view ray in the displayed space (the ground lowered by k·x², like
// every mesh): at a distance s along the ray, x = s·|d.xz| away horizontally, the world height
// is h + d.y·s + k·x². The ray is marched where it crosses the slab that can hold clouds
// (`march.slab`, from the lowest base to the highest top around the camera, computed on the
// CPU), up to the scene's depth, with large steps through clear air and small ones in the
// clouds (stepping back on the first hit), the steps lengthening with the distance.
//
// Density and light are ported from bevy-volumetric-clouds 0.2.0 (© 2025 evroon, MIT licence,
// notice in `licenses/bevy-volumetric-clouds.txt`, see `ASSETS.md`; after Schneider and Vos, Horizon Zero Dawn, and Hillaire, Frostbite):
// - a 2D atlas (`cloud_noise::atlas`, tiles of `shape.y` m dividing 100 km) gives each place a
//   shape, an erosion threshold and how fast the shape rounds off upwards (domes); a height
//   gradient trims the bottom and the top; a 3D cellular noise (tiles of `shape.z` m) wears the
//   edges; the cover, with a soft edge, decides what is left;
// - the cover is the weather's: where the low clouds are seen from above (`cloud_low_field`,
//   the same as the thin layer and the shadows), more of the shape kept as the cover rises
//   (scattered heaps to a deck); their base and top come from the cloud map; the mid clouds
//   are the same shapes in a thinner slab at MID_BASE to MID_TOP, under the mid cover;
// - light: a short march towards the sun (shadow), a two-lobed Henyey-Greenstein phase, an
//   ambient light from the sky graded from the bases to the tops, each step integrated
//   analytically (energy-conserving).
// The cirrus stay a thin layer (`cloud_high`), composited behind or in front of the volume.
// The sun is that of the clouds' place (`air_sun_at`, later up there than on the ground); the
// air's haze is laid over the clouds at the distance of their front.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;
import nascio_viewer::atmosphere::{Air, air_haze, air_sun_at, air_ground_hit};
import nascio_viewer::clouds::{cloud_low_field, cloud_high, cloud_colour, cloud_hit, cloud_footprint, rain_over};

struct Clouds {
    // xyz: towards the visible sun at the camera; w: e_vis at the camera (rad).
    sun: vec4<f32>,
    // w: cloud cover at the camera.
    sun_geo: vec4<f32>,
    // x, y: camera world x and z (m, wrapped); z: camera height (m); w: k = 1 / (2 R_vis).
    cam: vec4<f32>,
    // x: hour angle at the camera; y: declination (rad); z: how far the new maps have faded
    // in over the previous ones (`prev_*_tex`), 0 to 1; w: bands of the shadow map (one drawn
    // per frame).
    time: vec4<f32>,
    // s_fade, s_dark, s_light, s_clear (m).
    seam: vec4<f32>,
    // The rain, as `Air.rain`.
    rain: vec4<f32>,
    // xy: drift of the clouds (m); z: frame number; w: unused.
    drift: vec4<f32>,
    // x: most steps; y: steps towards the sun; z: reach (horizontal, m); w: reach of the
    // detail noise (m).
    march: vec4<f32>,
    // x: bottom, y: top of the slab that can hold clouds (m); z: smallest step (m); w: growth
    // of the step with the distance.
    slab: vec4<f32>,
    // x: extinction of the low clouds (1/m); y: shape tile (m); z: detail tile (m); w: detail
    // erosion.
    shape: vec4<f32>,
    // x: sunlight; y: skylight; z: extinction of the mid clouds (1/m); w: share of the
    // forward lobe of the phase.
    light: vec4<f32>,
    // xy: size of the full image (pixels); zw: of the clouds' image.
    size: vec4<f32>,
    // x: softness of the cover's edge; y: of the bottom; z: first step towards the sun (m);
    // w: growth of those steps.
    look: vec4<f32>,
    // Ambient light at the tops and at the bases (rgb).
    ambient_top: vec4<f32>,
    ambient_bottom: vec4<f32>,
    // x, y: share of the shape kept under the thinnest and the fullest cover; z: how much the
    // clouds narrow upwards; w: scale of their thickness.
    form: vec4<f32>,
    // The previous frame's clip space from a position relative to the camera shifted by
    // `prev_offset.xyz` (the camera's move and the clouds' drift); `prev_offset.w`: 1 when the
    // history can be used.
    prev_clip: mat4x4<f32>,
    prev_offset: vec4<f32>,
    // The shadow map (`volumetric::CloudShadow`): x side of its ring (m, 0: none); y texels per
    // side; z most steps towards the sun; w share of the light a thick cloud takes away.
    shadow_map: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@if(MULTISAMPLED)
@group(0) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(0) @binding(1) var depth_texture: texture_depth_2d;
// The weather map and the cloud map (`weather::WeatherMap`), repeat sampler.
@group(0) @binding(2) var weather_tex: texture_2d<f32>;
@group(0) @binding(3) var cloud_tex: texture_2d<f32>;
@group(0) @binding(4) var map_smp: sampler;
// The noise (`cloud_noise.rs`): the 2D atlas and the 3D detail, repeat sampler.
@group(0) @binding(5) var shape_tex: texture_2d<f32>;
@group(0) @binding(6) var detail_tex: texture_3d<f32>;
@group(0) @binding(7) var noise_smp: sampler;
@group(0) @binding(8) var<uniform> clouds: Clouds;
// Last frame's clouds' image and depths (the history), bilinear.
@group(0) @binding(9) var history_tex: texture_2d<f32>;
@group(0) @binding(10) var history_depth_tex: texture_2d<f32>;
@group(0) @binding(11) var history_smp: sampler;
// The maps before the last upload, faded out of (`weather::WeatherMap::blend`): a new map
// never makes clouds pop.
@group(0) @binding(12) var prev_weather_tex: texture_2d<f32>;
@group(0) @binding(13) var prev_cloud_tex: texture_2d<f32>;

const WORLD: f32 = 100000.0;
// Heights of a full red and green in the cloud map, m: `weather::CLOUD_BASE_SCALE_M` and
// `weather::CLOUD_TOP_SCALE_M` (checked by a test).
const BASE_SCALE: f32 = 8000.0;
const TOP_SCALE: f32 = 12000.0;
// The mid clouds' slab, m (world).
const MID_BASE: f32 = 4200.0;
const MID_TOP: f32 = 5400.0;
// Height of the cirrus, m: `clouds.wesl`'s CLOUD_HIGH_M (checked by a test).
const HIGH_M: f32 = 8000.0;
// Beyond this distance, the scene's depth is the sky dome: the ray is endless.
const SKY_DEPTH: f32 = 50000.0;
const BIG: f32 = 1e9;
// Share of the reprojected history kept each frame.
const HISTORY_KEEP: f32 = 0.9;
// The clouds fade out from this share of their reach.
const FADE_FROM: f32 = 0.75;
const DEG: f32 = 0.017453292;
// How much longer the clouds keep the sun than the ground, degrees of elevation (as
// `clouds.wesl`'s CLOUD_DIP_LOW).
const DIP: f32 = 2.5;

struct MarchOut {
    // rgb: light of the clouds (premultiplied); a: share of the scene left.
    @location(0) colour: vec4<f32>,
    // x: distance of the scene the ray stopped at (m, BIG for the sky); y: distance of the
    // clouds' front (m).
    @location(1) depth: vec4<f32>,
}

fn air() -> Air {
    let c = clouds;
    return Air(c.sun.xyz, c.sun.w, c.sun_geo.w, c.cam.z, c.cam.w, c.cam.x, c.cam.y, c.time.x, c.time.y, c.seam, c.rain);
}

// Direction of the view ray through `ndc`, from the view space (a point of the near plane
// minus the camera's position loses most of its precision far from the render origin: rays
// off by a pixel, row by row).
fn view_ray(ndc: vec2<f32>) -> vec3<f32> {
    let v = view.view_from_clip * vec4<f32>(ndc, 1.0, 1.0);
    return normalize((view.world_from_view * vec4<f32>(v.xyz / v.w, 0.0)).xyz);
}

// Distance to the scene at a pixel of the full image (BIG for the sky).
fn scene_distance(px: vec2<i32>) -> f32 {
    let depth = textureLoad(depth_texture, px, 0);
    if depth <= 0.0 {
        return BIG;
    }
    let uv = (vec2<f32>(px) + 0.5) / clouds.size.xy;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    // In the view space: no loss of precision far from the render origin.
    let p = view.view_from_clip * vec4<f32>(ndc, depth, 1.0);
    let dist = length(p.xyz / p.w);
    return select(dist, BIG, dist > SKY_DEPTH);
}

// Where along the ray (distances s ≥ 0) the height h + b·s + a·s² stays at or under `level`,
// with c = h − level: an interval (lo, hi), empty when lo > hi.
fn below(a: f32, b: f32, c: f32) -> vec2<f32> {
    if a < 1e-12 {
        if abs(b) < 1e-7 {
            return select(vec2<f32>(1.0, 0.0), vec2<f32>(0.0, BIG), c <= 0.0);
        }
        let r = -c / b;
        if b > 0.0 {
            return vec2<f32>(0.0, r);
        }
        return vec2<f32>(max(r, 0.0), BIG);
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return vec2<f32>(1.0, 0.0);
    }
    let sq = sqrt(disc);
    let q = -0.5 * (b + select(-sq, sq, b >= 0.0));
    var r1 = q / a;
    var r2 = r1;
    if abs(q) > 1e-12 {
        r2 = c / q;
    }
    return vec2<f32>(max(min(r1, r2), 0.0), max(r1, r2));
}

fn remap(v: f32, lo: f32, hi: f32) -> f32 {
    return clamp((v - lo) / max(hi - lo, 1e-5), 0.0, 1.0);
}

// Interleaved gradient noise: a dither of the march's start, per pixel.
fn dither(px: vec2<f32>) -> f32 {
    return fract(52.982919 * fract(dot(px, vec2<f32>(0.06711056, 0.00583715))));
}

// The weather over a column of the world: what the clouds are there.
struct Column {
    // The weather map (r low cover, g mid cover, b high cover, a precipitation).
    w: vec4<f32>,
    // Base and top of the low clouds (m).
    base: f32,
    top: f32,
    // Share of the shape kept (the cover of the volume), low and mid clouds.
    cover: f32,
    // The low cover smoothed over about 2 km (the cloud map's alpha), and whether the deck is
    // closed there (a full cover or rain): the clouds narrow upwards on it.
    soft: f32,
    deck: f32,
    mid_cover: f32,
    // The atlas there: shape, threshold, rounding.
    atlas: vec3<f32>,
}

// The weather map at `uv`, the previous one fading out.
fn weather_at(uv: vec2<f32>) -> vec4<f32> {
    return mix(textureSampleLevel(prev_weather_tex, map_smp, uv, 0.0), textureSampleLevel(weather_tex, map_smp, uv, 0.0), clouds.time.z);
}

// The column at `xz` (world, m); `fp`: size of the sample (m), to filter the 2D field.
fn column(xz: vec2<f32>, fp: f32) -> Column {
    let uv = xz / WORLD;
    let w = weather_at(uv);
    let m = mix(textureSampleLevel(prev_cloud_tex, map_smp, uv, 0.0), textureSampleLevel(cloud_tex, map_smp, uv, 0.0), clouds.time.z);
    var c: Column;
    c.w = w;
    c.base = m.r * BASE_SCALE;
    c.top = c.base + max(m.g * TOP_SCALE - c.base, 100.0) * clouds.form.w;
    let cover = max(w.r, 0.85 * w.g);
    c.cover = 0.0;
    c.soft = m.a;
    c.deck = smoothstep(0.1, 0.5, w.a);
    if cover > 0.02 || c.soft > 0.02 {
        // As the original, the atlas draws the clouds (its cover is 0.5): the weather only
        // says where there can be some (`soft`, in `extinction`), and how much of the shape is
        // kept, from scattered heaps (0.5) to a broken deck (0.85); closed under rain.
        c.cover = mix(mix(clouds.form.x, clouds.form.y, cover), 1.0, c.deck);
    }
    c.mid_cover = select(0.0, mix(0.4, 0.9, w.g), w.g > 0.02);
    let q = (xz + clouds.drift.xy) / clouds.shape.y;
    c.atlas = textureSampleLevel(shape_tex, noise_smp, q, 0.0).rgb;
    return c;
}

// Clear height above (`.x`) and below (`.y`) height `y` in column `c`, up to the nearest base
// or top there (BIG when none), when `y` is outside the clouds' heights; 0 inside them.
fn clear_gap(c: Column, y: f32) -> vec2<f32> {
    let low = c.cover > 0.0;
    let mid = c.mid_cover > 0.0;
    let in_low = low && y > c.base && y < c.top;
    let in_mid = mid && y > MID_BASE && y < MID_TOP;
    if in_low || in_mid {
        return vec2<f32>(0.0);
    }
    var up = BIG;
    var down = BIG;
    if low {
        up = select(up, c.base - y, y <= c.base);
        down = select(down, y - c.top, y >= c.top);
    }
    if mid {
        up = select(up, min(up, MID_BASE - y), y <= MID_BASE);
        down = select(down, min(down, y - MID_TOP), y >= MID_TOP);
    }
    return vec2<f32>(up, down);
}

fn linearstep(s0: f32, s1: f32, v: f32) -> f32 {
    return clamp((v - s0) / (s1 - s0), 0.0, 1.0);
}

// Density 0 to 1 of a layer at height fraction `h` (0 at its base, 1 at its top) under cover
// `cover` (bevy-volumetric-clouds' `get_cloud_map_density`).
fn layer_density(c: Column, p: vec3<f32>, h: f32, cover: f32, detail: bool) -> f32 {
    let a = c.atlas;
    // The shape, rounded off upwards and flattened at the bottom, minus its threshold.
    let n = h * h * a.b + pow(1.0 - h, 16.0);
    let base = (a.r - n - (a.g - 1.0)) / (1.0 - (a.g - 1.0));
    var m = base * (linearstep(0.0, 0.1, h) - linearstep(0.8, 1.2, h));
    let strength = smoothstep(1.0, 0.5, m);
    if detail && strength > 0.0 {
        let q = vec3<f32>(p.x + clouds.drift.x, p.y, p.z + clouds.drift.y) / clouds.shape.z;
        m -= textureSampleLevel(detail_tex, noise_smp, q, 0.0).r * strength * clouds.shape.w;
    }
    m = smoothstep(0.0, clouds.look.x, m + cover - 1.0);
    m *= min(h / clouds.look.y, 1.0);
    return clamp(m, 0.0, 1.0);
}

// Extinction (1/m) at world point `p` (x, height, z) of column `c` (the column of a nearby
// point will do: the march towards the sun reuses its sample's); `detail`: erode with the
// detail noise. `.y`: the height in the low clouds (0 at the base, 1 at the top).
fn extinction(c: Column, p: vec3<f32>, detail: bool) -> vec2<f32> {
    var sigma = 0.0;
    var h = 0.0;
    if c.cover > 0.0 && p.y > c.base && p.y < c.top {
        h = (p.y - c.base) / (c.top - c.base);
        // Where the weather has clouds, narrowing upwards (sloping sides, not walls), except
        // under a closed deck.
        let rise = clouds.form.z * h * (1.0 - c.deck);
        let gate = smoothstep(0.05 + rise, 0.35 + rise, c.soft);
        if gate > 0.0 {
            sigma = layer_density(c, p, h, c.cover * gate, detail) * clouds.shape.x;
        }
    }
    if c.mid_cover > 0.0 && p.y > MID_BASE && p.y < MID_TOP {
        let hm = (p.y - MID_BASE) / (MID_TOP - MID_BASE);
        sigma = max(sigma, layer_density(c, p, hm, c.mid_cover, detail) * clouds.light.z);
        h = max(h, hm);
    }
    return vec2<f32>(sigma, h);
}

// Henyey-Greenstein phase (1 / 4π omitted, as in the original).
fn hg(c: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / pow(max(1.0 + g2 - 2.0 * g * c, 1e-4), 1.5);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> MarchOut {
    var out: MarchOut;
    let a = air();
    // The full image's pixels under this one: the ray stops at the nearest of their scenes.
    let ratio = clouds.size.xy / clouds.size.zw;
    let first = vec2<i32>(floor((in.position.xy - 0.5) * ratio));
    let n = vec2<i32>(ceil(ratio));
    var limit = BIG;
    for (var j = 0; j < n.y; j++) {
        for (var i = 0; i < n.x; i++) {
            let px = min(first + vec2<i32>(i, j), vec2<i32>(clouds.size.xy) - 1);
            limit = min(limit, scene_distance(px));
        }
    }
    let uv = in.position.xy / clouds.size.zw;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let d = view_ray(ndc);
    let horiz = max(length(d.xz), 1e-5);
    let t = d.y / horiz;
    // The composite matches this distance with its pixels' scenes.
    out.depth = vec4<f32>(limit, BIG, 0.0, 0.0);
    // Below the limb, the ray ends on the displayed ground.
    let x_ground = air_ground_hit(a, t);
    if x_ground >= 0.0 {
        limit = min(limit, x_ground * sqrt(1.0 + t * t));
    }

    // The slab that can hold clouds, along the ray: under its top and not under its bottom
    // (two pieces when the ray dips through it and comes out again).
    let qa = a.k * horiz * horiz;
    let reach = min(limit, clouds.march.z / horiz);
    let top = below(qa, d.y, a.h - clouds.slab.y);
    let bottom = below(qa, d.y, a.h - clouds.slab.x);
    var seg = array<vec2<f32>, 2>(top, vec2<f32>(1.0, 0.0));
    if bottom.x <= bottom.y {
        seg[0] = vec2<f32>(top.x, min(top.y, bottom.x));
        seg[1] = vec2<f32>(max(top.x, bottom.y), top.y);
    }

    let cam = vec2<f32>(a.wx, a.wz);
    let pix = 2.0 / (view.clip_from_view[1][1] * clouds.size.w);
    // A dither that changes every frame (golden ratio steps): the history averages the steps'
    // positions away.
    let jitter = fract(dither(in.position.xy) + 0.618034 * clouds.drift.z);
    var trans = 1.0;
    var light = vec3<f32>(0.0);
    var front = 0.0;
    var weight = 0.0;
    var sun = vec4<f32>(0.0);
    var sun_col = vec3<f32>(0.0);
    var sky_k = 0.0;
    var phase = array<f32, 3>(0.0, 0.0, 0.0);
    var lit = false;
    var steps = 0.0;
    for (var k = 0; k < 2; k++) {
        let s0 = seg[k].x;
        let s1 = min(seg[k].y, reach);
        if s0 >= s1 || trans < 0.01 || steps >= clouds.march.x {
            continue;
        }
        var s = s0;
        var dense = false;
        var empty = 0;
        var first_step = true;
        loop {
            if s >= s1 || trans < 0.01 || steps >= clouds.march.x {
                break;
            }
            steps += 1.0;
            let fine = clouds.slab.z + clouds.slab.w * s;
            var ds = select(3.0 * fine, fine, dense);
            if first_step {
                ds *= jitter;
                first_step = false;
            }
            let sm = min(s + 0.5 * ds, s1);
            let x = sm * horiz;
            let pw = vec3<f32>(cam.x + d.x * sm, a.h + d.y * sm + qa * sm * sm, cam.y + d.z * sm);
            let fp = max(pix * sm, fine);
            let col = column(pw.xz, fp);
            var e = extinction(col, pw, sm < clouds.march.w);
            if e.x <= 0.0 {
                empty += 1;
                if dense && empty > 6 {
                    dense = false;
                }
                // Under the bases or over the tops there: on to where the ray reaches them
                // (at most 2 km at once: the heights change from place to place), the next
                // step dithered again (else every ray lands at the same heights: terraces).
                let rise = d.y + 2.0 * qa * sm;
                let g = clear_gap(col, pw.y);
                let gap = select(g.y / max(-rise, 1e-4), g.x / max(rise, 1e-4), rise > 0.0);
                let jump = min(0.9 * gap, 2000.0);
                if jump > ds {
                    s += jump;
                    first_step = true;
                } else {
                    s += ds;
                }
                continue;
            }
            if !dense {
                // First hit in clear air: step back and march finely.
                dense = true;
                empty = 0;
                s = max(s - 2.0 * fine, s0);
                continue;
            }
            empty = 0;
            if !lit {
                lit = true;
                sun = air_sun_at(a, d, x);
                let el = sun.w + DIP * DEG;
                let warm = smoothstep(1.0 * DEG, 18.0 * DEG, el);
                let tint = mix(vec3<f32>(1.0, 0.42, 0.22), vec3<f32>(1.0, 0.98, 0.95), warm);
                sun_col = tint * smoothstep(-2.0 * DEG, 6.0 * DEG, el) * clouds.light.x;
                // The sky's light, nearly none at night.
                sky_k = 0.01 + smoothstep(-6.0 * DEG, 10.0 * DEG, el) * clouds.light.y;
                let c = dot(d, sun.xyz);
                // One phase per octave of the multiple scattering, less and less forward.
                for (var i = 0; i < 3; i++) {
                    let g = pow(0.5, f32(i));
                    phase[i] = mix(hg(c, -0.2 * g), hg(c, 0.8 * g), clouds.light.w);
                }
            }
            // Towards the sun: a few lengthening steps (the original's volumetric shadow).
            var shadow = 1.0;
            if dot(sun_col, sun_col) > 0.0 {
                var ls = clouds.look.z;
                var lt = 0.5 * ls;
                for (var i = 0.0; i < clouds.march.y; i += 1.0) {
                    shadow *= exp(-extinction(col, pw + sun.xyz * lt, false).x * ls);
                    ls *= clouds.look.w;
                    lt += ls;
                }
                // Our decks are thicker than the original's layer (1 150 m): three more samples
                // for the rest of the way up to the top, else the sun shines through them.
                let end = pw + sun.xyz * (lt - 0.5 * ls);
                let rest = clamp((max(col.top, select(0.0, MID_TOP, col.mid_cover > 0.0)) - end.y) / max(sun.y, 0.05), 0.0, 8000.0);
                if rest > 0.0 {
                    for (var i = 0.0; i < 3.0; i += 1.0) {
                        let at = end + sun.xyz * ((i + 0.5) / 3.0 * rest);
                        shadow *= exp(-extinction(col, at, false).x * rest / 3.0);
                    }
                }
            }
            // Multiple scattering (Wrenninge's octaves: energy, extinction and anisotropy
            // halved each): the light through a cloud fades gradually with its thickness.
            let tau = -log(max(shadow, 1e-30));
            let sunlit = phase[0] * shadow + 0.5 * phase[1] * exp(-0.5 * tau)
                + 0.25 * phase[2] * exp(-0.25 * tau);
            // The diffuse light fades through a thick deck, slowly (multiple scattering,
            // g ≈ 0.85: transmission 1 / (1 + 0.75 τ (1 − g))); the original's thin layer
            // needed no such term.
            let diffuse = 1.0 / (1.0 + 0.11 * tau);
            let ambient = mix(clouds.ambient_bottom.rgb, clouds.ambient_top.rgb, e.y) * sky_k
                * diffuse * (1.0 - 0.5 * a.rain.y);
            let source = sun_col * sunlit + ambient;
            let step_t = exp(-e.x * ds);
            // ∫ T σ S over the step, with T falling as exp(−σ s): S (1 − exp(−σ ds)).
            light += trans * source * (1.0 - step_t);
            front += sm * trans * (1.0 - step_t);
            weight += trans * (1.0 - step_t);
            trans *= step_t;
            s += ds;
        }
    }
    let opacity = 1.0 - trans;
    var colour = light;
    if weight > 0.0 {
        front /= weight;
        out.depth.y = front;
        // The air in front of the clouds.
        let hf = a.h + d.y * front + qa * front * front;
        var hazed = air_haze(a, d, front, hf, sun, light / max(opacity, 1e-4));
        // The rain between the camera and the clouds (the scene behind got it already).
        hazed = rain_over(a, d, front * horiz, hazed, weather_tex, map_smp).rgb;
        // The far clouds fade out (their opacity, not their density: an opaque cloud would
        // barely fade). The night side's clouds stay: the sky behind them darkens too
        // (`air_lit_along`).
        let fade = 1.0 - smoothstep(FADE_FROM * clouds.march.z, clouds.march.z, front * horiz);
        colour = hazed * opacity * fade;
        trans = 1.0 - opacity * fade;
    }

    // The cirrus: behind the volume from below, in front of it from above.
    let xh = cloud_hit(a.h, a.k, t, HIGH_M);
    if xh >= 0.0 && xh < min(limit * horiz, clouds.march.z) {
        let p = cam + d.xz / horiz * xh;
        let w = weather_at(p / WORLD);
        var alpha = cloud_high(w, p, clouds.drift.xy, cloud_footprint(pix, xh, t, a.k));
        alpha *= 1.0 - smoothstep(0.75 * clouds.march.z, clouds.march.z, xh);
        if alpha > 0.0 {
            let hs = air_sun_at(a, d, xh);
            let col = cloud_colour(hs, 0.0, w.a, a.h > HIGH_M, true);
            let hc = air_haze(a, d, xh * sqrt(1.0 + t * t), HIGH_M, hs, col) * alpha;
            if a.h > HIGH_M {
                colour = hc + (1.0 - alpha) * colour;
            } else {
                colour = colour + trans * hc;
            }
            trans *= 1.0 - alpha;
        }
    }
    out.colour = vec4<f32>(colour, trans);

    // Temporal reprojection: last frame's clouds where it saw this pixel's clouds (their
    // front, or far along the ray in clear sky), kept for HISTORY_KEEP of the result unless
    // the scene there was at another distance (an edge of the relief moved over it).
    if clouds.prev_offset.w > 0.5 {
        let dist = select(min(out.depth.x, 100000.0), out.depth.y, weight > 0.0);
        let rel = d * dist + clouds.prev_offset.xyz;
        let clip = clouds.prev_clip * vec4<f32>(rel, 1.0);
        if clip.w > 0.0 {
            let ndc = clip.xy / clip.w;
            let huv = vec2<f32>(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);
            if all(huv > vec2<f32>(0.0)) && all(huv < vec2<f32>(1.0)) {
                let hpx = vec2<i32>(huv * clouds.size.zw);
                let hlim = textureLoad(history_depth_tex, hpx, 0).x;
                let lim = out.depth.x;
                let err = abs(min(hlim, BIG) - min(lim, BIG)) / max(min(hlim, lim), 1.0);
                if err < 0.1 {
                    let h = textureSampleLevel(history_tex, history_smp, huv, 0.0);
                    out.colour = mix(out.colour, h, HISTORY_KEEP);
                }
            }
        }
    }
    return out;
}

// The clouds' shadow map (`volumetric::CloudShadow`, entry point of its own pass, drawn one
// band of rows per frame): each texel is a place of the world at height 0, the world texel
// nearest the camera among those congruent to it modulo the ring; it keeps the share of the
// sun's light that reaches it through the clouds. The ray climbs to the sun through the slab
// that can hold clouds, with the same density as the march (no detail noise: its grain is
// finer than a texel), skipping the clear air under the bases, then crosses the cirrus.
@fragment
fn shadow(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let ring = clouds.shadow_map.x;
    let n = clouds.shadow_map.y;
    let texel = ring / n;
    let sun = clouds.sun.xyz;
    if sun.y <= 0.0 {
        return vec4<f32>(1.0);
    }
    // The world texel of this one: congruent to it, within half a ring of the camera's.
    let i = floor(in.position.xy);
    let lo = floor(clouds.cam.xy / texel) - 0.5 * n;
    let m = i - lo;
    let world = lo + m - n * floor(m / n);
    let base = (world + 0.5) * texel;
    // Towards the sun, per metre of height: the horizontal shift (as the relief's lookup) and
    // the length of the ray.
    let sy = max(sun.y, 0.05);
    let slope = sun.xz / sy;
    let per_m = length(vec3<f32>(slope.x, 1.0, slope.y));
    let bottom = clouds.slab.x;
    let top = clouds.slab.y;
    let steps = clouds.shadow_map.z;
    let dh = max((top - bottom) / max(steps, 1.0), 20.0);
    var tau = 0.0;
    var y = bottom + 0.5 * dh;
    var k = 0.0;
    loop {
        if y >= top || k >= 2.0 * steps || tau > 8.0 {
            break;
        }
        k += 1.0;
        let xz = base + slope * y;
        let col = column(xz, texel);
        let g = clear_gap(col, y);
        if g.x > 0.0 {
            // Clear air: on towards the next base there, at most a kilometre up and 500 m
            // across at once (the columns change from place to place: one without clouds
            // says nothing of the next).
            let cap = min(1000.0, 500.0 / max(length(slope), 1e-3));
            y += max(min(0.9 * g.x, cap), 0.5 * dh);
            continue;
        }
        tau += extinction(col, vec3<f32>(xz.x, y, xz.y), false).x * dh * per_m;
        y += dh;
    }
    var light = 1.0 - clouds.shadow_map.w * (1.0 - exp(-tau));
    // The cirrus, as the thin layers' shadows (`clouds.wesl`, CLOUD_HIGH_SHADOW).
    let q = base + slope * HIGH_M;
    light *= 1.0 - 0.3 * cloud_high(weather_at(q / WORLD), q, clouds.drift.xy, texel);
    return vec4<f32>(light, 0.0, 0.0, 1.0);
}
