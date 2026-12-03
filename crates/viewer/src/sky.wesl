// Sky dome (spec §2.5 – §2.8), drawn on a sphere around the camera.
//
// - Colour from the visible sun elevation at the camera: day, twilight glow towards the sun,
//   night.
// - The cloud layers of the weather (`clouds.wesl`) over the sky and the far ground.
// - Sun and Moon discs (the Moon lit from the geometric sun: its phase), behind the clouds.
//   The Moon is textured (NASA SVS CGI Moon Kit): near side towards the observer, lunar north
//   towards the celestial pole.
// - Aurorae (`aurora.wesl`): drawn at a quarter of the resolution by their own camera, read
//   here with a small blur and added. The stars are a separate mesh.

import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::view,
};
// Same tone mapping as the lit materials (the relief fades into this dome).
@if(TONEMAP_IN_SHADER) import bevy_core_pipeline::tonemapping::tone_mapping;
import nascio_viewer::atmosphere::{Air, air_density, air_ground_hit, atmosphere};
import nascio_viewer::aurora::Sky;
import nascio_viewer::clouds::{clouds_over, rain_over};

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> sky: Sky;
// Moon albedo map, equirectangular, longitude 0 in the middle, east to the right.
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var moon_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var moon_smp: sampler;
// Colour of the world's surface (repeat sampler), for the ground beyond the relief.
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var ground_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var ground_smp: sampler;
// Aurora light at a quarter of the screen resolution (linear, bilinear sampler).
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var aurora_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(6) var aurora_smp: sampler;
// The weather map (`weather::WeatherMap`, repeat sampler), for the cloud layers.
@group(constants::MATERIAL_BIND_GROUP) @binding(7) var weather_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(8) var weather_smp: sampler;

const WORLD: f32 = 100000.0;
const TAU: f32 = 6.2831855;
const PI: f32 = 3.1415927;
const DEG: f32 = 0.017453292;

// The aurora image at the screen position `frag` (pixels): 3 × 3 bilinear taps one texel
// apart, weighted 1-2-1 per axis, a blur about four texels wide that melts the noise of the
// curtain shells (`aurora::bayer4`).
fn aurora_light(frag: vec2<f32>) -> vec3<f32> {
    let uv = (frag - view.viewport.xy) / view.viewport.zw;
    let texel = 1.0 / vec2<f32>(textureDimensions(aurora_tex));
    var sum = vec3<f32>(0.0);
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let w = f32((2 - abs(i)) * (2 - abs(j)));
            let o = vec2<f32>(f32(i), f32(j)) * texel;
            sum += w * textureSampleLevel(aurora_tex, aurora_smp, uv + o, 0.0).rgb;
        }
    }
    return sum / 16.0;
}

fn finish(col: vec3<f32>) -> vec4<f32> {
    var out = vec4<f32>(col, 1.0);
@if(TONEMAP_IN_SHADER) {
    out = tone_mapping(out, view.color_grading);
}
    return out;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let d = normalize(in.world_position.xyz - view.world_position.xyz);
    let e = sky.sun.w;
    let air = Air(sky.sun.xyz, e, sky.sun_geo.w, sky.cam.z, sky.cam.w, sky.cam.x, sky.cam.y, sky.time.x, sky.time.y, sky.seam, sky.rain);
    let day_k = smoothstep(-2.0 * DEG, 15.0 * DEG, e);
    var col = atmosphere(air, d, ground_tex, ground_smp, weather_tex, weather_smp);
    let x_ground = air_ground_hit(air, d.y / max(length(d.xz), 1e-5));
    let limit = select(1e12, x_ground, x_ground >= 0.0);
    // Angular size of a pixel, for the filtering of the clouds' detail.
    let pix = 2.0 / (view.clip_from_view[1][1] * view.viewport.w);
    // The thin layers, unless the volumetric clouds (`volumetric.rs`) draw them.
    var clouds = vec4<f32>(col, 1.0);
    if sky.clouds.z > 0.5 {
        clouds = clouds_over(air, d, limit, pix, col, weather_tex, weather_smp, sky.clouds.xy);
    }
    // The rain in front of both.
    let rain = rain_over(air, d, limit, clouds.rgb, weather_tex, weather_smp);
    col = rain.rgb;
    // The planet hides the sun, the Moon and the aurorae below the limb; the clouds and the
    // rain, what they cover.
    if x_ground >= 0.0 {
        return finish(col);
    }
    let clear = clouds.a * rain.a;

    // Sun disc and halo.
    let cs = dot(d, sky.sun.xyz);
    let disc = smoothstep(cos(0.7 * DEG), cos(0.5 * DEG), cs);
    // The wide halo is scattered by the air: it fades with height.
    let halo = pow(max(cs, 0.0), 300.0) * 0.6
        + pow(max(cs, 0.0), 12.0) * 0.08 * day_k * air_density(air.h);
    let sun_col = mix(vec3<f32>(1.0, 0.55, 0.3), vec3<f32>(1.0, 0.97, 0.9), smoothstep(0.0, 12.0 * DEG, e));
    col += sun_col * (disc * 12.0 + halo) * clear * step(-1.0 * DEG, e);

    // Moon disc with its phase.
    let m = sky.moon.xyz;
    let cm = dot(d, m);
    let r_moon = 1.1 * DEG;
    if cm > cos(r_moon) {
        let off = (d - m * cm) / sin(r_moon);
        let nz = sqrt(max(1.0 - dot(off, off), 0.0));
        // The visible hemisphere faces the observer (−m).
        let normal = normalize(off - m * nz);
        let lit = max(dot(normal, sky.sun_geo.xyz), 0.0);
        let edge = smoothstep(cos(r_moon), cos(r_moon * 0.92), cm);
        // Selenographic coordinates: the sub-observer point (−m) is (0, 0), lunar north is
        // the celestial pole projected on the disc, lunar east points to the sky's west.
        var up = sky.pole.xyz - m * dot(sky.pole.xyz, m);
        if dot(up, up) < 1e-6 {
            up = vec3<f32>(0.0, 1.0, 0.0) - m * m.y;
        }
        up = normalize(up);
        let east = cross(m, up);
        let lat = asin(clamp(dot(normal, up), -1.0, 1.0));
        let lon = atan2(dot(normal, east), dot(normal, -m));
        let uv = vec2<f32>(0.5 + lon / TAU, 0.5 - lat / PI);
        let albedo = textureSampleLevel(moon_tex, moon_smp, uv, 0.0).rgb;
        let moon = albedo * 1.4 * (0.03 + 1.2 * lit);
        col = mix(col, col + moon, edge * clear);
    }

    // Aurorae: already masked by the limb and the daylight (`aurora_seen`).
    col += aurora_light(in.position.xy) * clear;
    return finish(col);
}
