// Compact chunk vertices (`nascio_chunk::packed`, 3 × u32), decoded for `curvature.wesl` and
// `curvature_prepass.wesl`. The layout is the Rust one, checked by a test in the viewer.

struct Unpacked {
    // Relative to the mesh origin (the chunk's, or a merged mesh's), blocks.
    position: vec3<f32>,
    normal: vec3<f32>,
    // Material channel (UV0 of the float meshes): kind and texture layer (-1: none).
    material: vec2<f32>,
    // Texture coordinates in blocks (UV1 of the float meshes).
    uv: vec2<f32>,
    // Linear RGBA.
    color: vec4<f32>,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn unpack(w: vec3<u32>) -> Unpacked {
    var o: Unpacked;
    let x = f32(w.x & 63u);
    let z = f32((w.x >> 6u) & 63u);
    let y = f32((w.x >> 12u) & 511u) / 8.0;
    // The chunk's place in a merged mesh (0 for a single chunk), in chunks; the texture
    // coordinates below stay those of the position within the chunk.
    let chunk = vec3<f32>(f32((w.z >> 16u) & 7u), f32((w.z >> 22u) & 1023u), f32((w.z >> 19u) & 7u));
    o.position = vec3<f32>(x, y, z) + chunk * 32.0;
    // Normal index 2 · axis + (sign < 0).
    let n = (w.x >> 21u) & 7u;
    let axis = n / 2u;
    let s = select(1.0, -1.0, (n & 1u) == 1u);
    o.normal = vec3<f32>(select(0.0, s, axis == 0u), select(0.0, s, axis == 1u), select(0.0, s, axis == 2u));
    let layer = w.z & 0xFFFFu;
    o.material = vec2<f32>(f32((w.x >> 24u) & 3u), select(f32(layer), -1.0, layer == 0xFFFFu));
    // Texture coordinates (`packed::face_uv`): tops and bottoms (x, z); sides: `u` to the
    // right of a viewer facing the face, `v` down the block.
    if axis == 1u {
        o.uv = vec2<f32>(x, z);
    } else if axis == 0u {
        o.uv = vec2<f32>(select(z, -z, s > 0.0), -y);
    } else {
        o.uv = vec2<f32>(select(-x, x, s > 0.0), -y);
    }
    // sRGB bytes of the colour divided by 2^(e/2).
    let scale = exp2(f32((w.x >> 26u) & 15u) * 0.5);
    let c = unpack4x8unorm(w.y);
    o.color = vec4<f32>(
        srgb_to_linear(c.r) * scale,
        srgb_to_linear(c.g) * scale,
        srgb_to_linear(c.b) * scale,
        c.a,
    );
    return o;
}
