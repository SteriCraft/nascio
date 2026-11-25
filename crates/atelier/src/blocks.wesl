// Block material of the structure workshop: vertex colour (tint) times the face's texture
// layer, a fixed light with simple face shading, faces of cut-out materials discarded where
// their texture's alpha is below one half. No curvature, sun, snow, haze nor shadows.

import bevy_pbr::render::forward_io::VertexOutput;

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var block_tex: texture_2d_array<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var block_smp: sampler;
// x: 1 for cut-out faces.
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var<uniform> params: vec4<f32>;

const CUTOFF: f32 = 0.5;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    var color = vec4<f32>(1.0, 1.0, 1.0, 1.0);
@if(VERTEX_COLORS)
    color = in.color;
    // Material channel (UV0): kind, texture layer (-1: none).
    var material = vec2<f32>(0.0, -1.0);
@if(VERTEX_UVS_A)
    material = in.uv;
    var tex_uv = vec2<f32>(0.0, 0.0);
@if(VERTEX_UVS_B)
    tex_uv = in.uv_b;
    let layer = i32(max(material.y, 0.0) + 0.5);
    let texel = textureSample(block_tex, block_smp, tex_uv, layer);
    let textured = material.y >= 0.0;
    if params.x > 0.5 && textured && texel.a < CUTOFF {
        discard;
    }
    let albedo = color.rgb * select(vec3<f32>(1.0), texel.rgb, textured);
    // Fixed light: a sun high in the south-east, sky light from above, faces shaded by axis.
    let n = normalize(in.world_normal);
    let sun = normalize(vec3<f32>(0.45, 0.8, 0.35));
    let light = 0.42 + 0.48 * max(dot(n, sun), 0.0) + 0.1 * max(n.y, 0.0);
    return vec4<f32>(albedo * light, color.a);
}
