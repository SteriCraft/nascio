//! Compact chunk vertices: 12 bytes (3 × `u32`) instead of 56, and 16-bit indices when a mesh
//! has at most 65 535 vertices (limit L19: a forest at 1 024 m no longer fits in 4 GB).
//!
//! Layout (`curvature.wesl` and `curvature_prepass.wesl` decode it, checked by a test in the
//! viewer):
//! - word 0: `x` (bits 0–5) and `z` (6–11) in blocks, 0 to 32; `y` in eighths of a block
//!   (12–20), 0 to 256; normal (21–23): `2 · axis + (sign < 0)`; material kind (24–25);
//!   colour exponent `e` (26–29);
//! - word 1: colour, `r g b` as sRGB bytes of the linear colour divided by `2^(e/2)` (textured
//!   faces are tinted up to 20 times brighter than their grey texture), `a` (24–31) the
//!   linear opacity;
//! - word 2: texture layer (bits 0–15), [`NO_LAYER`] without texture; the chunk's place in a
//!   merged mesh ([`merge`]): `dx` (16–18) and `dz` (19–21) in chunk columns, `dy` (22–31) in
//!   chunk layers, all 0 in the mesh of a single chunk. The position is
//!   `(x + 32 dx, y + 32 dy, z + 32 dz)`; the texture coordinates follow the position within
//!   the chunk (a whole number of blocks apart: the same image).
//!
//! The texture coordinates are not stored: they follow from the position and the normal
//! ([`face_uv`]).

use std::sync::OnceLock;

use crate::block::srgb_to_linear;

/// Texture layer of a face without texture.
pub const NO_LAYER: u16 = u16::MAX;
/// Largest colour exponent: colours up to `2^(15/2)` ≈ 181.
const MAX_EXPONENT: u32 = 15;

/// Index buffer of a packed mesh.
#[derive(Clone, Debug, PartialEq)]
pub enum MeshIndices {
    U16(Vec<u16>),
    U32(Vec<u32>),
}

impl Default for MeshIndices {
    fn default() -> Self {
        Self::U32(Vec::new())
    }
}

impl MeshIndices {
    pub fn len(&self) -> usize {
        match self {
            Self::U16(v) => v.len(),
            Self::U32(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Index `i` as `u32`.
    pub fn get(&self, i: usize) -> u32 {
        match self {
            Self::U16(v) => u32::from(v[i]),
            Self::U32(v) => v[i],
        }
    }

    /// Bytes of the buffer.
    pub fn byte_len(&self) -> usize {
        match self {
            Self::U16(v) => v.len() * 2,
            Self::U32(v) => v.len() * 4,
        }
    }
}

/// One decoded vertex (tests, tools).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    /// Position relative to the chunk origin, blocks.
    pub position: [f32; 3],
    /// Normal index, `2 · axis + (sign < 0)`.
    pub normal: u8,
    /// Material kind (`mesh::MATERIAL_*` as an integer).
    pub kind: u8,
    /// Linear RGBA.
    pub color: [f32; 4],
    /// Texture layer, [`NO_LAYER`] without texture.
    pub layer: u16,
}

impl Vertex {
    /// Unit normal.
    pub fn normal_vector(&self) -> [f32; 3] {
        normal_vector(self.normal)
    }

    /// Texture coordinates in blocks ([`face_uv`]; the same image whatever the chunk's
    /// offset in a merged mesh, whole chunks apart).
    pub fn uv(&self) -> [f32; 2] {
        face_uv(self.position, self.normal)
    }
}

/// Unit normal of normal index `n`.
pub fn normal_vector(n: u8) -> [f32; 3] {
    let mut v = [0.0; 3];
    v[usize::from(n / 2)] = if n.is_multiple_of(2) { 1.0 } else { -1.0 };
    v
}

/// Texture coordinates, in blocks, of a point of a face of normal index `n`: the top edge of a
/// block is the top of the image; `u` points to the right of a viewer facing the face.
pub fn face_uv(p: [f32; 3], n: u8) -> [f32; 2] {
    let (d, positive) = (n / 2, n.is_multiple_of(2));
    if d == 1 {
        return [p[0], p[2]];
    }
    let u = match (d, positive) {
        (0, true) => -p[2],
        (0, false) => p[2],
        (_, true) => p[0],
        (_, false) => -p[0],
    };
    [u, -p[1]]
}

/// Packs one vertex. Positions must be on the 1/8-block grid within 0..=32 (debug-checked).
pub fn encode(v: &Vertex) -> [u32; 3] {
    let [x, y, z] = v.position;
    let (xi, yi, zi) = (x.round() as u32, (y * 8.0).round() as u32, z.round() as u32);
    debug_assert!(xi <= 32 && zi <= 32 && yi <= 256, "{:?}", v.position);
    debug_assert!(x == xi as f32 && z == zi as f32 && y * 8.0 == yi as f32);
    let [r, g, b, a] = v.color;
    let m = r.max(g).max(b);
    // Smallest exponent that brings the brightest channel to 1 or below.
    let mut e = 0;
    while e < MAX_EXPONENT && m > SCALES[e as usize] {
        e += 1;
    }
    let s = SCALES[e as usize];
    let table = srgb_table();
    let rgb = [r, g, b].map(|c| u32::from(srgb8_with(table, c / s)));
    let alpha = (a.clamp(0.0, 1.0) * 255.0).round() as u32;
    [
        xi | zi << 6 | yi << 12 | u32::from(v.normal) << 21 | u32::from(v.kind) << 24 | e << 26,
        rgb[0] | rgb[1] << 8 | rgb[2] << 16 | alpha << 24,
        u32::from(v.layer),
    ]
}

/// Largest chunk offset of a merged mesh: columns along x and z, layers along y.
pub const MAX_MERGE_COLUMNS: u32 = 7;
pub const MAX_MERGE_LAYERS: u32 = 1_023;

/// The chunk offset `(dx, dy, dz)` of a vertex ([`merge`]).
pub fn offset(w: [u32; 3]) -> [u32; 3] {
    [w[2] >> 16 & 7, w[2] >> 22 & 1_023, w[2] >> 19 & 7]
}

/// Merges chunk meshes into one: each part with its chunk offset `(dx, dy, dz)` from the
/// merged mesh's origin (in chunks, within [`MAX_MERGE_COLUMNS`] and [`MAX_MERGE_LAYERS`]),
/// written into its vertices; indices shifted, 16-bit when they fit. The parts' order is kept.
pub fn merge<'a>(parts: impl IntoIterator<Item = ([u32; 3], &'a PackedMesh)>) -> PackedMesh {
    let mut vertices: Vec<[u32; 3]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    for ([dx, dy, dz], m) in parts {
        assert!(
            dx <= MAX_MERGE_COLUMNS && dz <= MAX_MERGE_COLUMNS && dy <= MAX_MERGE_LAYERS,
            "chunk offset ({dx}, {dy}, {dz}) out of a merged mesh"
        );
        let base = vertices.len() as u32;
        let tag = dx << 16 | dz << 19 | dy << 22;
        vertices.extend(
            m.vertices
                .iter()
                .map(|w| [w[0], w[1], (w[2] & 0xFFFF) | tag]),
        );
        indices.extend((0..m.indices.len()).map(|i| base + m.indices.get(i)));
    }
    let mut out = PackedMesh {
        vertices,
        indices: MeshIndices::U32(indices),
    };
    out.finish();
    out
}

/// Unpacks one vertex.
pub fn decode(w: [u32; 3]) -> Vertex {
    let [dx, dy, dz] = offset(w).map(|d| (d * 32) as f32);
    let x = (w[0] & 63) as f32 + dx;
    let z = (w[0] >> 6 & 63) as f32 + dz;
    let y = (w[0] >> 12 & 511) as f32 / 8.0 + dy;
    let e = w[0] >> 26 & 15;
    let s = exponent_scale(e);
    let byte = |k: u32| (w[1] >> (8 * k) & 255) as f32 / 255.0;
    Vertex {
        position: [x, y, z],
        normal: (w[0] >> 21 & 7) as u8,
        kind: (w[0] >> 24 & 3) as u8,
        color: [
            srgb_to_linear(byte(0)) * s,
            srgb_to_linear(byte(1)) * s,
            srgb_to_linear(byte(2)) * s,
            byte(3),
        ],
        layer: (w[2] & 0xFFFF) as u16,
    }
}

/// `2^(e/2)` for every colour exponent `e`.
const SCALES: [f32; 16] = {
    let mut s = [1.0f32; 16];
    let mut e = 1;
    while e < 16 {
        s[e] = if e % 2 == 0 {
            s[e - 2] * 2.0
        } else {
            s[e - 1] * std::f32::consts::SQRT_2
        };
        e += 1;
    }
    s
};

fn exponent_scale(e: u32) -> f32 {
    SCALES[e as usize]
}

/// Bins of [`srgb_table`], uniform in `√c`.
const SRGB_BINS: usize = 8192;

/// sRGB byte of each bin centre: one square root and a lookup per channel instead of a `powf`
/// (three per vertex tripled the meshing cost). The bins are narrow enough (less than 0.05 of
/// a byte) that only values within that of a rounding midpoint can differ from the reference.
fn srgb_table() -> &'static [u8; SRGB_BINS] {
    static TABLE: OnceLock<[u8; SRGB_BINS]> = OnceLock::new();
    TABLE.get_or_init(|| {
        std::array::from_fn(|k| {
            let s = (k as f32 + 0.5) / SRGB_BINS as f32;
            crate::horizon::linear_to_srgb8(s * s)
        })
    })
}

fn srgb8_with(table: &[u8; SRGB_BINS], c: f32) -> u8 {
    let k = (c.clamp(0.0, 1.0).sqrt() * SRGB_BINS as f32) as usize;
    table[k.min(SRGB_BINS - 1)]
}

/// Linear colour component to the nearest sRGB byte (as `horizon::linear_to_srgb8`).
#[cfg(test)]
fn srgb8(c: f32) -> u8 {
    srgb8_with(srgb_table(), c)
}

/// A chunk mesh in the compact format.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackedMesh {
    pub vertices: Vec<[u32; 3]>,
    pub indices: MeshIndices,
}

impl PackedMesh {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn quad_count(&self) -> usize {
        self.indices.len() / 6
    }

    /// Bytes on the GPU (vertices and indices).
    pub fn byte_len(&self) -> usize {
        self.vertices.len() * 12 + self.indices.byte_len()
    }

    /// Appends a quad (4 vertices in order, two triangles along the 0–2 diagonal, or 1–3 when
    /// `flip`). Indices stay 32-bit until [`PackedMesh::finish`].
    pub fn push_quad(&mut self, corners: [Vertex; 4], flip: bool) {
        let MeshIndices::U32(indices) = &mut self.indices else {
            unreachable!("push_quad after finish");
        };
        let base = self.vertices.len() as u32;
        self.vertices.extend(corners.iter().map(encode));
        if flip {
            indices.extend_from_slice(&[base + 1, base + 2, base + 3, base + 1, base + 3, base]);
        } else {
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }

    /// Narrows the indices to 16 bits when the vertices allow it.
    pub fn finish(&mut self) {
        if let MeshIndices::U32(v) = &self.indices
            && self.vertices.len() <= usize::from(u16::MAX)
        {
            self.indices = MeshIndices::U16(v.iter().map(|&i| i as u16).collect());
        }
    }

    /// The decoded vertices.
    pub fn decoded(&self) -> Vec<Vertex> {
        self.vertices.iter().map(|&w| decode(w)).collect()
    }
    /// The mesh with float attributes, as the renderer sees it after decoding (tests, tools).
    pub fn unpack(&self) -> crate::mesh::MeshData {
        let mut m = crate::mesh::MeshData::default();
        for v in self.decoded() {
            m.positions.push(v.position);
            m.normals.push(v.normal_vector());
            m.colors.push(v.color);
            let layer = if v.layer == NO_LAYER {
                crate::mesh::NO_TEXTURE
            } else {
                f32::from(v.layer)
            };
            m.material.push([f32::from(v.kind), layer]);
            m.uv.push(v.uv());
        }
        m.indices = (0..self.indices.len())
            .map(|i| self.indices.get(i))
            .collect();
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_meshes_place_each_chunk() {
        let v = |x: f32, y: f32, z: f32| Vertex {
            position: [x, y, z],
            normal: 2,
            kind: 0,
            color: [0.5, 0.25, 0.125, 1.0],
            layer: 7,
        };
        let quad = |x: f32, y: f32, z: f32| {
            [
                v(x, y, z),
                v(x + 1.0, y, z),
                v(x + 1.0, y, z + 1.0),
                v(x, y, z + 1.0),
            ]
        };
        let mut a = PackedMesh::default();
        a.push_quad(quad(0.0, 1.0, 0.0), false);
        a.finish();
        let mut b = PackedMesh::default();
        b.push_quad(quad(31.0, 32.0, 2.0), true);
        b.finish();
        let m = merge([([0, 0, 0], &a), ([4, 1_023, 7], &b)]);
        assert_eq!(m.quad_count(), 2);
        assert!(matches!(m.indices, MeshIndices::U16(_)));
        let d = m.decoded();
        assert_eq!(d[0].position, [0.0, 1.0, 0.0]);
        assert_eq!(
            d[4].position,
            [31.0 + 128.0, 32.0 + 1_023.0 * 32.0, 2.0 + 224.0]
        );
        // Same colour, layer and normal as in the chunk's own mesh; texture coordinates a
        // whole number of blocks apart (the same image).
        for (k, w) in b.decoded().iter().enumerate() {
            let got = d[4 + k];
            assert_eq!(
                (got.color, got.layer, got.normal),
                (w.color, w.layer, w.normal)
            );
            let (u, t) = (got.uv(), w.uv());
            assert!((0..2).all(|i| (u[i] - t[i]).fract() == 0.0), "{u:?} {t:?}");
        }
        assert_eq!(m.indices.get(6), 4 + b.indices.get(0));
        // Past 65 535 vertices, 32-bit indices.
        let mut big = PackedMesh::default();
        for _ in 0..9_000 {
            big.push_quad(quad(0.0, 1.0, 0.0), false);
        }
        big.finish();
        let m = merge([([0, 0, 0], &big), ([1, 0, 0], &big)]);
        assert!(matches!(m.indices, MeshIndices::U32(_)));
        assert_eq!(m.indices.get(9_000 * 6), 36_000);
    }

    #[test]
    fn srgb_bytes_match_the_reference_conversion() {
        // Only values within 0.05 of a byte of a rounding midpoint may round the other way.
        let mut differ = 0;
        for i in 0..=1_000_000 {
            let c = i as f32 / 1_000_000.0;
            let (got, want) = (srgb8(c), crate::horizon::linear_to_srgb8(c));
            if got != want {
                differ += 1;
                let exact = if c <= 0.003_130_8 {
                    12.92 * c
                } else {
                    1.055 * c.powf(1.0 / 2.4) - 0.055
                } * 255.0;
                assert!(got.abs_diff(want) == 1, "{c}: {got} vs {want}");
                assert!(
                    (exact.fract() - 0.5).abs() < 0.05,
                    "{c}: {got} vs {want} ({exact})"
                );
            }
        }
        assert!(differ < 20_000, "{differ}");
        assert_eq!(
            (srgb8(-1.0), srgb8(0.0), srgb8(1.0), srgb8(2.0)),
            (0, 0, 255, 255)
        );
    }

    #[test]
    fn vertices_round_trip() {
        let mut n = 0u32;
        for y8 in [0u32, 1, 9, 255, 256] {
            for normal in 0..6u8 {
                for kind in 0..4u8 {
                    n += 1;
                    let v = Vertex {
                        position: [(n % 33) as f32, y8 as f32 / 8.0, (n * 7 % 33) as f32],
                        normal,
                        kind,
                        color: [0.0, 0.5, 1.0, 0.4],
                        layer: if n.is_multiple_of(3) {
                            NO_LAYER
                        } else {
                            (n * 11) as u16
                        },
                    };
                    let d = decode(encode(&v));
                    assert_eq!(d.position, v.position);
                    assert_eq!((d.normal, d.kind, d.layer), (v.normal, v.kind, v.layer));
                    for k in 0..3 {
                        assert!((d.color[k] - v.color[k]).abs() < 0.01, "{d:?} {v:?}");
                    }
                    assert!((d.color[3] - v.color[3]).abs() < 0.5 / 255.0 + 1e-6);
                }
            }
        }
    }

    #[test]
    fn bright_tints_keep_their_relative_precision() {
        // A tinted grey texture: up to 20 times its tint.
        for c in [0.001f32, 0.02, 0.3, 0.99, 1.0, 1.01, 2.7, 9.5, 20.0, 150.0] {
            let v = Vertex {
                position: [0.0; 3],
                normal: 2,
                kind: 0,
                color: [c, c * 0.5, c * 0.1, 1.0],
                layer: 0,
            };
            let d = decode(encode(&v));
            for k in 0..3 {
                let (got, want) = (d.color[k], v.color[k]);
                // 8-bit sRGB: about 1 % of the brightest channel near the top of the range.
                assert!(
                    (got - want).abs() <= 0.012 * c + 2e-4,
                    "{c}: {got} vs {want}"
                );
            }
            assert_eq!(d.color[3], 1.0);
        }
    }

    #[test]
    fn water_alphas_stay_below_the_water_threshold() {
        // The shader recognises water by an alpha below 0.99.
        let a = decode(encode(&Vertex {
            position: [0.0; 3],
            normal: 2,
            kind: 1,
            color: [0.1, 0.2, 0.3, crate::mesh::WATER_ALPHA_DEEP],
            layer: NO_LAYER,
        }))
        .color[3];
        assert!(a < 0.99 && (a - crate::mesh::WATER_ALPHA_DEEP).abs() < 0.003);
    }

    #[test]
    fn small_meshes_get_16_bit_indices() {
        let v = Vertex {
            position: [0.0; 3],
            normal: 2,
            kind: 0,
            color: [1.0; 4],
            layer: 0,
        };
        let mut m = PackedMesh::default();
        m.push_quad([v; 4], false);
        m.push_quad([v; 4], true);
        m.finish();
        assert_eq!(
            m.indices,
            MeshIndices::U16(vec![0, 1, 2, 0, 2, 3, 5, 6, 7, 5, 7, 4])
        );
        assert_eq!(m.byte_len(), 8 * 12 + 12 * 2);
        let mut big = PackedMesh::default();
        for _ in 0..16_384 {
            big.push_quad([v; 4], false);
        }
        big.finish();
        assert!(matches!(big.indices, MeshIndices::U32(_)));
    }

    #[test]
    fn uv_follows_the_face() {
        // Sides: v is minus the height; tops: (x, z).
        assert_eq!(face_uv([3.0, 5.0, 7.0], 2), [3.0, 7.0]);
        assert_eq!(face_uv([3.0, 5.0, 7.0], 0), [-7.0, -5.0]);
        assert_eq!(face_uv([3.0, 5.0, 7.0], 5), [-3.0, -5.0]);
    }
}
