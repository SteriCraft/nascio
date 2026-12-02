// Rain and snow around the camera (`precip.rs`, spec §4.7 rendering step b).
//
// Every particle is a quad whose seeds sit in its vertices: the position (place in the box,
// 0 to 1), the colour (x: kind, a flake below the snow share; y: shown below the density;
// z: sway phase) and the corner in the UV (x across, −1 to 1; y along, 0 to 1). The
// particles lie on a lattice fixed in the world that falls and drifts with the wind, and
// repeats every box: the vertex shader wraps each one into the box around the camera (the
// mesh's transform is the camera's place). A drop is the streak it makes during a short
// exposure, a flake a soft round sprite; both widen to a pixel at least far away, fainter as
// much (no flicker), and fade at the edges of the box and very close to the eye.

import bevy_pbr::render::{
    mesh_functions,
    mesh_view_bindings::view,
    view_transformations::position_world_to_clip,
};
@if(TONEMAP_IN_SHADER) import bevy_core_pipeline::tonemapping::tone_mapping;

struct Precip {
    // xyz: shift of the rain's lattice (fraction of the box); w: sway time (s).
    rain_shift: vec4<f32>,
    // xyz: shift of the snow's lattice; w: snow share of the particles.
    snow_shift: vec4<f32>,
    // x: side of the box (m); y: its height (m); z: share of the particles shown; w: angular
    // size of a pixel (rad).
    size: vec4<f32>,
    // xyz: velocity of the drops (m/s); w: streak time (s).
    rain_vel: vec4<f32>,
    // xyz: velocity of the flakes (m/s); w: size of a flake (m).
    snow_vel: vec4<f32>,
    // rgb: light on the particles; w: width of a drop (m).
    light: vec4<f32>,
    // x: opacity of a drop; y: of a flake.
    alpha: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> precip: Precip;

const TAU: f32 = 6.2831853;
// The sway time wraps every SWAY_LOOP s: `precip::SWAY_LOOP_S` (checked by a test).
const SWAY_LOOP: f32 = 1000.0;

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) seed: vec3<f32>,
    @location(2) corner: vec2<f32>,
    @location(5) extra: vec4<f32>,
}

struct Out {
    @builtin(position) position: vec4<f32>,
    // x: across (−1 to 1), y: along (0 to 1).
    @location(0) corner: vec2<f32>,
    // x: opacity; y: 1 for a flake.
    @location(1) look: vec2<f32>,
}

@vertex
fn vertex(v: Vertex) -> Out {
    var out: Out;
    let snow = v.extra.x < precip.snow_shift.w;
    let shown = v.extra.y < precip.size.z;
    out.corner = v.corner;
    if !shown {
        // Degenerate, out of the clip volume.
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        out.look = vec2<f32>(0.0);
        return out;
    }
    let box_size = vec3<f32>(precip.size.x, precip.size.y, precip.size.x);
    let shift = select(precip.rain_shift.xyz, precip.snow_shift.xyz, snow);
    // Offset from the camera, wrapped into the box.
    var local = (fract(v.seed + shift) - vec3<f32>(0.5)) * box_size;
    let world_from_local = mesh_functions::get_world_from_local(v.instance_index);
    let eye = view.world_position.xyz;
    var centre = (world_from_local * vec4<f32>(local, 1.0)).xyz;
    var alpha: f32;
    var half_w: f32;
    var axis: vec3<f32>;
    if snow {
        // Flakes sway a little around their fall (frequencies whole multiples of 1 / loop).
        let f = TAU * (300.0 + floor(v.extra.z * 400.0)) / SWAY_LOOP;
        let ph = TAU * v.extra.z * 7.0;
        let t = precip.rain_shift.w;
        centre += vec3<f32>(0.35 * sin(f * t + ph), 0.0, 0.35 * cos(0.8 * f * t + ph));
        half_w = 0.5 * precip.snow_vel.w;
        alpha = precip.alpha.y;
    } else {
        half_w = 0.5 * precip.light.w;
        alpha = precip.alpha.x;
    }
    let to_eye = eye - centre;
    let dist = max(length(to_eye), 1e-3);
    // At least about a pixel wide, fainter as much.
    let px = 0.6 * dist * precip.size.w;
    let w = max(half_w, px);
    alpha *= half_w / w;
    if snow {
        // A square sprite facing the camera (view axes).
        let right = normalize(view.world_from_view[0].xyz);
        let up = normalize(view.world_from_view[1].xyz);
        axis = up * (2.0 * w);
        centre -= 0.5 * axis;
        centre += right * (w * v.corner.x);
        alpha *= 1.0;
    } else {
        // The streak of the drop during the exposure, across the line of sight.
        axis = precip.rain_vel.xyz * precip.rain_vel.w;
        let len = length(axis);
        let dir = axis / max(len, 1e-5);
        var side = cross(dir, to_eye / dist);
        let sl = length(side);
        side = select(vec3<f32>(1.0, 0.0, 0.0), side / max(sl, 1e-5), sl > 1e-4);
        centre -= 0.5 * axis;
        centre += side * (w * v.corner.x);
        // A streak seen end-on is a short dot: as faint as its length on screen is short.
        alpha *= mix(0.3, 1.0, sl);
    }
    let p = centre + axis * v.corner.y;
    // Fade at the box's edges (where the lattice wraps) and very close to the eye.
    let edge = max(abs(local.x), abs(local.z)) / (0.5 * box_size.x);
    let vert = abs(local.y) / (0.5 * box_size.y);
    alpha *= (1.0 - smoothstep(0.7, 1.0, edge)) * (1.0 - smoothstep(0.7, 1.0, vert));
    alpha *= smoothstep(0.25, 1.0, dist);
    out.position = position_world_to_clip(p);
    out.look = vec2<f32>(alpha, select(0.0, 1.0, snow));
    return out;
}

@fragment
fn fragment(in: Out) -> @location(0) vec4<f32> {
    var a = in.look.x;
    var c = precip.light.rgb;
    if in.look.y > 0.5 {
        // A soft round flake, white.
        let q = vec2<f32>(in.corner.x, 2.0 * in.corner.y - 1.0);
        let r2 = dot(q, q);
        a *= 1.0 - smoothstep(0.3, 1.0, r2);
        c *= 1.7;
    } else {
        // Thin across, fading at both ends.
        a *= (1.0 - abs(in.corner.x)) * sin(3.1415927 * in.corner.y);
        c *= 1.25;
    }
    if a <= 0.002 {
        discard;
    }
    var out = vec4<f32>(c, a);
@if(TONEMAP_IN_SHADER) {
    out = tone_mapping(out, view.color_grading);
}
    return out;
}
