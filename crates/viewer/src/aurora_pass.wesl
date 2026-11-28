// Aurora pass: the aurorae alone, on a copy of the sky dome seen by the aurora camera (a
// quarter of the screen resolution, linear `Rgba16Float`, no tone mapping). The sky dome
// (`sky.wesl`) reads this image back.

import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::view,
};
import nascio_viewer::aurora::{Sky, aurora_seen};

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> sky: Sky;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let d = normalize(in.world_position.xyz - view.world_position.xyz);
    return vec4<f32>(aurora_seen(sky, d, in.position.xy), 1.0);
}
