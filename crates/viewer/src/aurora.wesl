// Aurorae (spec §2.7): curtains on the geographic ring around the seam band, at a few
// kilometres of altitude. The view ray meets the displayed (lowered) shell `y = H − k·d²`, so
// the ring is seen far away, low on the horizon. Night only (e_vis at the curtain); the sky
// dome hides them behind the clouds. Drawn at a quarter of the screen resolution (`aurora_pass.wesl`), then blurred and
// added by the sky dome (`sky.wesl`).

import nascio_viewer::atmosphere::{Air, air_below_limb, air_density};
import nascio_viewer::sun::local_sun;

const WORLD: f32 = 100000.0;
const DEG: f32 = 0.017453292;

// Uniforms of the sky dome, shared by the aurora pass.
struct Sky {
    // xyz: towards the visible sun at the camera; w: e_vis at the camera (rad).
    sun: vec4<f32>,
    // xyz: towards the Moon; w: unused.
    moon: vec4<f32>,
    // xyz: towards the geometric sun (Moon phase); w: cloud cover at the camera.
    sun_geo: vec4<f32>,
    // x, y: camera world x, z (m); z: camera height (m); w: k = 1 / (2 R_vis).
    cam: vec4<f32>,
    // x: hour angle at the camera; y: declination δ(N); z: animation time (s); w: aurora gain.
    time: vec4<f32>,
    // s_fade, s_dark, s_light, s_clear (m).
    seam: vec4<f32>,
    // x: ring peak s_aurora; y: ring outer edge; z: curtain base altitude (m); w: unused.
    aurora: vec4<f32>,
    // xyz: towards the north celestial pole; w: unused.
    pole: vec4<f32>,
    // xy: drift of the clouds' detail (m, `clouds.wesl`); zw: unused.
    clouds: vec4<f32>,
    // The rain, as `Air.rain` (`precip::rain_gpu`).
    rain: vec4<f32>,
}

fn sky_air(sky: Sky) -> Air {
    return Air(sky.sun.xyz, sky.sun.w, sky.sun_geo.w, sky.cam.z, sky.cam.w, sky.cam.x, sky.cam.y, sky.time.x, sky.time.y, sky.seam, sky.rain);
}

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.547);
}

// Value noise, periodic in x with period `px` lattice cells (the torus wraps every 100 km).
fn noise(p: vec2<f32>, px: f32) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let x0 = i.x - floor(i.x / px) * px;
    let x1 = select(x0 + 1.0, 0.0, x0 + 1.0 >= px);
    let a = hash(vec2<f32>(x0, i.y));
    let b = hash(vec2<f32>(x1, i.y));
    let c = hash(vec2<f32>(x0, i.y + 1.0));
    let e = hash(vec2<f32>(x1, i.y + 1.0));
    return mix(mix(a, b, u.x), mix(c, e, u.x), u.y);
}

// Aurora emission along the view direction `d`.
// `jitter` ∈ [0, 1) shifts the altitude shells, turning the banding between them into a noise
// that the sky dome's blur melts.
fn aurora(sky: Sky, d: vec3<f32>, jitter: f32) -> vec3<f32> {
    let k = sky.cam.w;
    let horiz = length(d.xz);
    var sum = vec3<f32>(0.0);
    let layers = 20;
    for (var layer = 0; layer < layers; layer++) {
        let h01 = (f32(layer) + jitter) / f32(layers);
        let alt = sky.aurora.z + h01 * 4000.0;
        let c0 = sky.cam.z - alt;
        if c0 >= 0.0 {
            continue;
        }
        let a = k * horiz * horiz;
        var t: f32;
        if a > 1e-12 {
            t = (-d.y + sqrt(d.y * d.y - 4.0 * a * c0)) / (2.0 * a);
        } else if d.y > 1e-4 {
            t = -c0 / d.y;
        } else {
            continue;
        }
        let dist = t * horiz;
        if dist > 45000.0 {
            continue;
        }
        let rel = d.xz * t;
        let wx = sky.cam.x + rel.x;
        let wz = sky.cam.y + rel.y;
        let zz = wz - floor(wz / WORLD) * WORLD;
        let s = min(zz, WORLD - zz);
        let ring = smoothstep(sky.seam.w, sky.aurora.x, s) * (1.0 - smoothstep(sky.aurora.x, sky.aurora.y, s));
        if ring <= 0.0 {
            continue;
        }
        let night = 1.0 - smoothstep(-12.0 * DEG, -6.0 * DEG, local_sun(rel.x, wz, sky.time.x, sky.time.y, sky.seam).e_vis);
        // Curtains: vertical sheets, so the pattern depends on the horizontal position only
        // (folds along the ring, drifting slowly); bright lower edge, purple tops.
        // Phases from the game time (`aurora_phases`), already reduced modulo the periods.
        let fold = noise(vec2<f32>(wx / 1250.0 + sky.time.z, s / 700.0), 80.0)
            * noise(vec2<f32>(wx / 200.0 - sky.aurora.w, s / 260.0), 500.0);
        let sheet = smoothstep(0.18, 0.5, fold);
        let fade = exp(-dist / 30000.0);
        let profile = (1.0 - h01) * (1.0 - h01) + 0.15;
        let col = mix(vec3<f32>(0.2, 1.0, 0.5), vec3<f32>(0.6, 0.25, 0.85), smoothstep(0.35, 1.0, h01));
        sum += col * ring * night * sheet * fade * profile;
    }
    // Same brightness as with the former 10 shells.
    return sum * sky.time.w * (3.5 / f32(layers));
}

// 4 × 4 Bayer matrix at pixel `p`, in [0, 1): every 4 × 4 block holds the 16 values once,
// so the sky dome's blur of about four texels averages it out (white noise leaves blotches,
// interleaved gradient noise diagonal stripes).
fn bayer4(p: vec2<f32>) -> f32 {
    let x = u32(p.x) & 3u;
    let y = u32(p.y) & 3u;
    let m = array<u32, 16>(0u, 8u, 2u, 10u, 12u, 4u, 14u, 6u, 3u, 11u, 1u, 9u, 15u, 7u, 13u, 5u);
    return (f32(m[y * 4u + x]) + 0.5) / 16.0;
}

// Aurora light seen along `d` from pixel `pixel`: hidden below the limb, lost in a bright sky
// (only twilight and night skies show it).
fn aurora_seen(sky: Sky, d: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {
    let air = sky_air(sky);
    if air_below_limb(air, d) {
        return vec3<f32>(0.0);
    }
    let day_k = smoothstep(-2.0 * DEG, 15.0 * DEG, sky.sun.w);
    return aurora(sky, d, bayer4(pixel)) * (1.0 - 0.95 * day_k * air_density(air.h));
}
