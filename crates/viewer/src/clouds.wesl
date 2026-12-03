// Cloud layers of the weather (spec §4.7, rendering step a): two thin shells, low clouds at
// CLOUD_LOW_M and cirrus at CLOUD_HIGH_M, lowered by k·d² like every mesh. Their cover comes
// from the weather map (`weather::WeatherMap`: r low cover with c_min of the seam, g mid,
// b high, a precipitation over 20 mm/day), a periodic texture over the whole world, read at
// the point seen; a periodic value noise (cells dividing 100 km) gives them their detail,
// drifting with the wind. The sky dome, the stars and the relief see the same layers, and
// the relief gets their shadows.
//
// The rain under the low layer shortens the view (`rain_over`): its extinction is summed
// along the ray, from the rain at the camera near it and from the weather map farther, so
// distant showers show as grey curtains.
//
// One module imported by sky.wesl, stars.wesl and curvature.wesl (audit R2).

import nascio_viewer::atmosphere::{Air, air_haze, air_sun_at};

const CLOUD_WORLD: f32 = 100000.0;
// Heights of the two layers, m (world).
const CLOUD_LOW_M: f32 = 2000.0;
const CLOUD_HIGH_M: f32 = 8000.0;
// The layers fade out towards this horizontal distance, m (inside the sky dome).
const CLOUD_FAR_M: f32 = 45000.0;
// Share of the direct light a full low (high) layer stops.
const CLOUD_LOW_SHADOW: f32 = 0.85;
const CLOUD_HIGH_SHADOW: f32 = 0.3;
// Half width of the clouds' edges, and of their shadows' (penumbra), in noise units.
const CLOUD_EDGE: f32 = 0.09;
const CLOUD_PENUMBRA: f32 = 0.2;
const CLOUD_DEG: f32 = 0.017453292;
// How much longer the layers keep the sun than the ground, degrees of elevation.
const CLOUD_DIP_LOW: f32 = 2.5;
const CLOUD_DIP_HIGH: f32 = 5.0;
// Precipitation of a full alpha in the weather map, mm/day: `weather::MAP_PRECIP_MM_DAY`
// (checked by a test).
const CLOUD_MAP_PRECIP: f32 = 20.0;
// Exponent of the rain rate (mm/h) in its extinction: `precip::RAIN_FOG_EXP` (checked by a test).
const RAIN_FOG_EXP: f32 = 0.63;

fn cloud_hash(x: i32, y: i32, salt: u32) -> f32 {
    var h = (u32(x) * 0x8da6b343u) ^ (u32(y) * 0xd8163841u) ^ (salt * 0xcb1ab31fu);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return f32(h >> 8u) / 16777216.0;
}

// Value noise in [0, 1] with cells of `cell` m (each dividing 100 km), periodic on the torus:
// the nodes are hashed modulo the number of cells.
fn cloud_noise(p: vec2<f32>, cell: vec2<f32>, salt: u32) -> f32 {
    let n = vec2<i32>(round(vec2<f32>(CLOUD_WORLD) / cell));
    let q = p / cell;
    let i = floor(q);
    let f = q - i;
    let u = f * f * (3.0 - 2.0 * f);
    let i0 = vec2<i32>(i);
    let a = ((i0 % n) + n) % n;
    let b = (((i0 + vec2<i32>(1)) % n) + n) % n;
    let lo = mix(cloud_hash(a.x, a.y, salt), cloud_hash(b.x, a.y, salt), u.x);
    let hi = mix(cloud_hash(a.x, b.y, salt), cloud_hash(b.x, b.y, salt), u.x);
    return mix(lo, hi, u.y);
}

// The weather map at world position `p` (m).
fn cloud_map(tex: texture_2d<f32>, smp: sampler, p: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(tex, smp, p / CLOUD_WORLD, 0.0);
}

// Low cover of a map texel: the low clouds and most of the mid ones.
fn cloud_cover(w: vec4<f32>) -> f32 {
    return max(w.r, 0.85 * w.g);
}

// Share of an octave of cells `cell` m kept for a pixel covering `fp` m: an octave finer than
// about two pixels would alias (MSAA does not help: it only smooths the triangles' edges,
// and these edges are drawn by the shader).
fn cloud_keep(fp: f32, cell: f32) -> f32 {
    return 1.0 - smoothstep(0.25, 0.6, fp / cell);
}

// Half width of an edge drawn on a noise of slope `slope` (per metre) for a pixel of `fp` m:
// at least `edge`, and at least about a pixel.
fn cloud_edge(edge: f32, slope: f32, fp: f32) -> f32 {
    return max(edge, slope * fp);
}

// Low layer at `p` for a pixel covering `fp` m there (the octaves finer than the pixel fade
// out, the edges widen to a pixel at least), with edges `edge` wide in noise units: opacity
// and thickness (0 thin and white, 1 a dark rainy base).
fn cloud_low(w: vec4<f32>, p: vec2<f32>, drift: vec2<f32>, fp: f32, edge: f32) -> vec2<f32> {
    let cover = cloud_cover(w);
    let dens = cloud_low_field(w, p, drift, fp, edge);
    let alpha = dens * mix(0.75, 0.97, cover);
    let thick = clamp(dens * cover + w.a, 0.0, 1.0);
    return vec2<f32>(alpha, thick);
}

// Where the low clouds are, seen from above, 0 to 1: the noise cut by the cover, a full deck
// at high cover and where it rains. Shared by the thin layer (`cloud_low`), its shadows and
// the volumetric clouds (`volumetric.wesl`), so they all put the clouds at the same places.
fn cloud_low_field(w: vec4<f32>, p: vec2<f32>, drift: vec2<f32>, fp: f32, edge: f32) -> f32 {
    let cover = cloud_cover(w);
    let q = p + drift;
    let coarse = cloud_keep(fp, 2500.0);
    let mid = cloud_keep(fp, 1000.0);
    let fine = cloud_keep(fp, 400.0);
    // An octave wider than the pixel is skipped (its mean, 0.5).
    var n = 0.5;
    if coarse > 0.0 {
        n = 0.5 * mix(0.5, cloud_noise(q, vec2<f32>(2500.0), 1u), coarse) + 0.25;
        if mid > 0.0 {
            n += 0.3 * (mix(0.5, cloud_noise(q, vec2<f32>(1000.0), 2u), mid) - 0.5);
            if fine > 0.0 {
                n += 0.2 * (mix(0.5, cloud_noise(q, vec2<f32>(400.0), 3u), fine) - 0.5);
            }
        }
    }
    // Mean slope of the octaves kept (value noise: about 0.6 per cell).
    let slope = 0.6 * (0.5 * coarse / 2500.0 + 0.3 * mid / 1000.0 + 0.2 * fine / 400.0);
    let e = cloud_edge(edge, slope, fp);
    let thr = mix(0.78, 0.22, cover);
    var dens = smoothstep(thr - e, thr + e, n);
    // A full deck, and an unbroken one where it rains.
    dens = max(dens, max(smoothstep(0.85, 0.97, cover), smoothstep(0.1, 0.5, w.a)));
    return dens * smoothstep(0.02, 0.12, cover);
}

// Cirrus at `p` for a pixel covering `fp` m: streaks along the parallels (the jet), thin.
fn cloud_high(w: vec4<f32>, p: vec2<f32>, drift: vec2<f32>, fp: f32) -> f32 {
    let cover = w.b;
    let q = p + 2.0 * drift;
    // The streaks are narrow across (z): their cells across decide.
    let coarse = cloud_keep(fp, 1250.0);
    let fine = cloud_keep(fp, 400.0);
    let n = 0.65 * mix(0.5, cloud_noise(q, vec2<f32>(5000.0, 1250.0), 4u), coarse)
        + 0.35 * mix(0.5, cloud_noise(q, vec2<f32>(2000.0, 400.0), 5u), fine);
    let slope = 0.6 * (0.65 * coarse / 1250.0 + 0.35 * fine / 400.0);
    let e = cloud_edge(0.1, slope, fp);
    let thr = mix(0.8, 0.3, cover);
    return smoothstep(thr - e, thr + e, n) * smoothstep(0.02, 0.15, cover) * 0.55;
}

// Size on a layer of a pixel of `pix` rad seen `x` m away (horizontally) along a ray of slope
// `t`, m: the distance over the sine of the grazing angle between the ray and the lowered
// shell (slope −2kx there), the long side of the pixel's footprint.
fn cloud_footprint(pix: f32, x: f32, t: f32, k: f32) -> f32 {
    let len = x * sqrt(1.0 + t * t);
    let grazing = abs(t + 2.0 * k * x) / sqrt(1.0 + t * t);
    return min(pix * len / max(grazing, 0.01), 50000.0);
}

// Horizontal distance at which a ray of slope `t` from height `h` meets the shell of world
// height `layer` (lowered by k·x²: k x² + t x + h − layer = 0), or −1. From below, the far
// root of the shell; from above, the near one (none past its limb).
fn cloud_hit(h: f32, k: f32, t: f32, layer: f32) -> f32 {
    let c = h - layer;
    if c < 0.0 {
        let den = t + sqrt(max(t * t - 4.0 * k * c, 0.0));
        if den <= 1e-9 {
            return -1.0;
        }
        return -2.0 * c / den;
    }
    let disc = t * t - 4.0 * k * c;
    if t >= 0.0 || disc < 0.0 {
        return -1.0;
    }
    return 2.0 * c / (-t + sqrt(disc));
}

// Colour of a cloud lit by the sun of its place (`sun`: direction, elevation in `.w`):
// white tops and thin clouds, grey to dark bases when thick or rainy, warm at sunset,
// nearly black at night. Up there the sun sets later than on the ground (`CLOUD_DIP_*`), and
// a low sun lights the bases from the side: they glow after the ground has gone dark.
fn cloud_colour(sun: vec4<f32>, thick: f32, rain: f32, above: bool, high: bool) -> vec3<f32> {
    let e = sun.w + select(CLOUD_DIP_LOW, CLOUD_DIP_HIGH, high) * CLOUD_DEG;
    let sky = smoothstep(-6.0 * CLOUD_DEG, 10.0 * CLOUD_DEG, e);
    let lit = smoothstep(-2.0 * CLOUD_DEG, 6.0 * CLOUD_DEG, e);
    let warm = smoothstep(1.0 * CLOUD_DEG, 18.0 * CLOUD_DEG, e);
    let tint = mix(vec3<f32>(1.0, 0.42, 0.22), vec3<f32>(1.0, 0.98, 0.95), warm);
    var shade = mix(1.25, 0.48, thick) * (1.0 - 0.5 * rain);
    shade = mix(shade, 1.0, 0.6 * (1.0 - warm) * lit);
    if above || high {
        shade = 1.2;
    }
    let night = vec3<f32>(0.006, 0.007, 0.012);
    return night + (vec3<f32>(0.55, 0.58, 0.64) * 0.5 * sky + tint * 0.85 * lit) * shade;
}

// Opacity of both layers along `d` from the camera (`h`, `k`, world `cam`), up to the
// horizontal distance `limit`: what lets the stars through is 1 − this.
// `pix`: angular size of a pixel (rad).
fn clouds_alpha(h: f32, k: f32, cam: vec2<f32>, d: vec3<f32>, limit: f32, pix: f32, tex: texture_2d<f32>, smp: sampler, drift: vec2<f32>) -> f32 {
    let horiz = max(length(d.xz), 1e-5);
    let dir = d.xz / horiz;
    let t = d.y / horiz;
    var trans = 1.0;
    let xl = cloud_hit(h, k, t, CLOUD_LOW_M);
    if xl >= 0.0 && xl < min(limit, CLOUD_FAR_M) {
        let p = cam + dir * xl;
        let a = cloud_low(cloud_map(tex, smp, p), p, drift, cloud_footprint(pix, xl, t, k), CLOUD_EDGE).x;
        trans *= 1.0 - a * (1.0 - smoothstep(0.75 * CLOUD_FAR_M, CLOUD_FAR_M, xl));
    }
    let xh = cloud_hit(h, k, t, CLOUD_HIGH_M);
    if xh >= 0.0 && xh < min(limit, CLOUD_FAR_M) {
        let p = cam + dir * xh;
        let a = cloud_high(cloud_map(tex, smp, p), p, drift, cloud_footprint(pix, xh, t, k));
        trans *= 1.0 - a * (1.0 - smoothstep(0.75 * CLOUD_FAR_M, CLOUD_FAR_M, xh));
    }
    return 1.0 - trans;
}

// One layer of world height `layer` composited over `back` along `d`, if met before `limit`:
// colour, and the share of `back` left.
fn cloud_layer_over(a: Air, d: vec3<f32>, limit: f32, pix: f32, back: vec3<f32>, layer: f32, tex: texture_2d<f32>, smp: sampler, drift: vec2<f32>) -> vec4<f32> {
    let horiz = max(length(d.xz), 1e-5);
    let t = d.y / horiz;
    let x = cloud_hit(a.h, a.k, t, layer);
    if x < 0.0 || x >= min(limit, CLOUD_FAR_M) {
        return vec4<f32>(back, 1.0);
    }
    let p = vec2<f32>(a.wx, a.wz) + d.xz / horiz * x;
    let w = cloud_map(tex, smp, p);
    let high = layer > CLOUD_LOW_M;
    let fp = cloud_footprint(pix, x, t, a.k);
    var alpha: f32;
    var thick = 0.0;
    if high {
        alpha = cloud_high(w, p, drift, fp);
    } else {
        let c = cloud_low(w, p, drift, fp, CLOUD_EDGE);
        alpha = c.x;
        thick = c.y;
    }
    alpha *= 1.0 - smoothstep(0.75 * CLOUD_FAR_M, CLOUD_FAR_M, x);
    if alpha <= 0.0 {
        return vec4<f32>(back, 1.0);
    }
    let sun = air_sun_at(a, d, x);
    let col = cloud_colour(sun, thick, w.a, a.h > layer, high);
    let hazed = air_haze(a, d, x * sqrt(1.0 + t * t), layer, sun, col);
    return vec4<f32>(mix(back, hazed, alpha), 1.0 - alpha);
}

// Both layers composited over `back` (the sky, the far ground or the relief seen along `d`,
// at the horizontal distance `limit`), the far one first: colour, and the share of `back`
// left (what still shows the sun, the Moon and the aurorae). `pix`: angular size of a pixel
// (rad), for the filtering of the detail.
fn clouds_over(a: Air, d: vec3<f32>, limit: f32, pix: f32, back: vec3<f32>, tex: texture_2d<f32>, smp: sampler, drift: vec2<f32>) -> vec4<f32> {
    // Below the low layer, the cirrus are the far one; above it, the low clouds.
    var far = CLOUD_HIGH_M;
    var near = CLOUD_LOW_M;
    if a.h > CLOUD_LOW_M {
        far = CLOUD_LOW_M;
        near = CLOUD_HIGH_M;
    }
    let f = cloud_layer_over(a, d, limit, pix, back, far, tex, smp, drift);
    let n = cloud_layer_over(a, d, limit, pix, f.rgb, near, tex, smp, drift);
    return vec4<f32>(n.rgb, f.a * n.a);
}

// Share of the direct light reaching world point `p` at height `hf` under the sun `sun_dir`:
// the layers above it, where the ray to the sun crosses them. `fp`: size of the pixel on the
// ground (m), the size of its shadow ray's footprint on the layers.
fn cloud_shadow(p: vec2<f32>, hf: f32, sun_dir: vec3<f32>, fp: f32, tex: texture_2d<f32>, smp: sampler, drift: vec2<f32>) -> f32 {
    let slope = sun_dir.xz / max(sun_dir.y, 0.05);
    var light = 1.0;
    if hf < CLOUD_LOW_M {
        let q = p + slope * (CLOUD_LOW_M - hf);
        light *= 1.0 - CLOUD_LOW_SHADOW * cloud_low(cloud_map(tex, smp, q), q, drift, fp, CLOUD_PENUMBRA).x;
    }
    if hf < CLOUD_HIGH_M {
        let q = p + slope * (CLOUD_HIGH_M - hf);
        light *= 1.0 - CLOUD_HIGH_SHADOW * cloud_high(cloud_map(tex, smp, q), q, drift, fp);
    }
    return light;
}

// The rain along `d` from the camera, up to the horizontal distance `limit`, over `back`:
// colour, and the share of `back` left. The rain falls under the height `a.rain.w`; its
// extinction is the camera's near it (`a.rain.x`) and the weather map's farther (`a.rain.z`
// times the rate to the power RAIN_FOG_EXP), summed over segments that lengthen with the
// distance (the last one, 21 km, is `precip::RAIN_REACH_M`). The rain is lit by the grey light of the sky, dimmed under the rain.
fn rain_over(a: Air, d: vec3<f32>, limit: f32, back: vec3<f32>, tex: texture_2d<f32>, smp: sampler) -> vec4<f32> {
    // No rain near the camera (`precip::rain_gpu`): nothing to do.
    if a.rain.z <= 0.0 {
        return vec4<f32>(back, 1.0);
    }
    let horiz = max(length(d.xz), 1e-5);
    let dir = d.xz / horiz;
    let t = d.y / horiz;
    let stretch = sqrt(1.0 + t * t);
    let cam = vec2<f32>(a.wx, a.wz);
    var edges = array<f32, 10>(0.0, 300.0, 800.0, 1600.0, 2800.0, 4600.0, 7200.0, 11000.0, 16000.0, 21000.0);
    var tau = 0.0;
    for (var i = 1; i < 10; i++) {
        // Past the point seen, above the rain on the way up, or opaque already: done.
        let x0 = edges[i - 1];
        if x0 >= limit || (t > 0.0 && a.h + t * x0 > a.rain.w) || tau > 7.0 {
            break;
        }
        let x1 = min(edges[i], limit);
        let xm = 0.5 * (x0 + x1);
        // World height of the ray there (the display lowers the ground by k x²).
        let h = a.h + t * xm + a.k * xm * xm;
        // Thinning out over the last 600 m under the top (less under low bases).
        let thin = min(600.0, 0.5 * a.rain.w);
        let inside = 1.0 - smoothstep(a.rain.w - thin, a.rain.w, h);
        let rate = cloud_map(tex, smp, cam + dir * xm).a * CLOUD_MAP_PRECIP / 24.0;
        let far = a.rain.z * pow(max(rate, 1e-6), RAIN_FOG_EXP);
        let sigma = mix(a.rain.x, far, smoothstep(300.0, 1500.0, xm));
        tau += sigma * inside * (x1 - x0) * stretch;
    }
    let trans = exp(-tau);
    let sky = smoothstep(-6.0 * CLOUD_DEG, 10.0 * CLOUD_DEG, a.e);
    let col = vec3<f32>(0.46, 0.48, 0.52) * (0.012 + 0.988 * sky) * (1.0 - a.rain.y);
    return vec4<f32>(mix(col, back, trans), trans);
}
