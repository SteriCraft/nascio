// Composite of the volumetric clouds (`volumetric.wesl`) over the image, before the tone
// mapping: scene × transmittance + light of the clouds, read from the clouds' smaller image.
//
// The clouds' image is upsampled with the depth: of its four nearest pixels, those whose ray
// stopped at about the distance of this pixel's scene weigh most, so a mountain against the
// clouds keeps a sharp edge (a cloud pixel that stopped at the mountain does not spill onto the
// sky beside it, nor the reverse).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;

@group(0) @binding(0) var<uniform> view: View;
@if(MULTISAMPLED)
@group(0) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(0) @binding(1) var depth_texture: texture_depth_2d;
@group(0) @binding(2) var scene_tex: texture_2d<f32>;
@group(0) @binding(3) var cloud_tex: texture_2d<f32>;
@group(0) @binding(4) var cloud_depth_tex: texture_2d<f32>;

// As `volumetric.wesl`.
const SKY_DEPTH: f32 = 50000.0;
const BIG: f32 = 1e9;

fn scene_distance(px: vec2<i32>, full: vec2<f32>) -> f32 {
    let depth = textureLoad(depth_texture, px, 0);
    if depth <= 0.0 {
        return BIG;
    }
    let uv = (vec2<f32>(px) + 0.5) / full;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    // In the view space: no loss of precision far from the render origin.
    let p = view.view_from_clip * vec4<f32>(ndc, depth, 1.0);
    let dist = length(p.xyz / p.w);
    return select(dist, BIG, dist > SKY_DEPTH);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(scene_tex));
    let small = vec2<f32>(textureDimensions(cloud_tex));
    let px = vec2<i32>(in.position.xy);
    let scene = textureLoad(scene_tex, px, 0);
    let dist = scene_distance(px, full);
    let lp = in.position.xy * small / full - 0.5;
    let base = floor(lp);
    let f = lp - base;
    let hi = vec2<i32>(small) - 1;
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    var best = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    var best_err = BIG;
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            let q = clamp(vec2<i32>(base) + vec2<i32>(i, j), vec2<i32>(0), hi);
            let c = textureLoad(cloud_tex, q, 0);
            let lim = textureLoad(cloud_depth_tex, q, 0).x;
            let bil = select(1.0 - f.x, f.x, i == 1) * select(1.0 - f.y, f.y, j == 1);
            // Relative difference of the distances (both endless: none).
            let err = abs(min(lim, BIG) - min(dist, BIG)) / max(min(lim, dist), 1.0);
            let w = bil * exp(-8.0 * err) + 1e-5 * bil;
            sum += c * w;
            total += w;
            if err < best_err {
                best_err = err;
                best = c;
            }
        }
    }
    var c = sum / max(total, 1e-6);
    // No neighbour at this distance: the closest one.
    if total < 0.05 {
        c = best;
    }
    return vec4<f32>(scene.rgb * c.a + c.rgb, scene.a);
}
