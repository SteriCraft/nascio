//! Coarse chunk meshes for the far ring (levels of detail): the chunk is resampled in cells of
//! 2 or 4 blocks, each filled with one representative block, and meshed by the ordinary greedy
//! mesher without ambient occlusion (the faces of a cell then merge, and the occlusion no
//! longer shows that far). Positions stay on the block grid, so the compact vertex format, the
//! shaders and the texture scale (one repeat per block) are unchanged.
//!
//! A cell is solid when at least half of its blocks are (foliage counts as solid and full), but
//! a half-solid cell whose other half is water is water (shores stay in place). A solid cell
//! shows its surface: the most frequent of the highest solid blocks of its columns, looked for
//! up to one cell higher (grass, leaves; a lone trunk or rock does not colour a whole cell, and
//! the earth under a thin grass layer dropped with the cell above stays green), the highest on
//! a tie; its climate-tinted grass shows green sides (`mesh::mesh_into`). Otherwise the cell is
//! water when it holds at least a layer of it (shallow rivers), else air. Thin layers (snow
//! cover) count as air: the seasonal snow stays painted by the shader. The one-block border of
//! the padded chunk stands for the neighbouring cells (resampled over that single layer).
//!
//! Skirts hide the cracks between levels: on each side of the chunk, every coarse column whose
//! surface cell reaches the side gets an outward face from its top down to 4 m below.

use crate::block::{AIR, BlockId, Blocks, Matter};
use crate::chunk::{N, PaddedChunk};
use crate::mesh::{ChunkMesh, Face, FoliageMode, SCRATCH, emit, mesh_chunk_with, mesh_into};
use crate::tint::ChunkTint;

/// Depth of the skirts below a column's surface cell, blocks.
pub const SKIRT_DEPTH: i32 = 4;

/// How a chunk is meshed: its foliage, and the size of its cells in blocks (1, 2 or 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshDetail {
    pub foliage: FoliageMode,
    pub cell: u8,
}

impl MeshDetail {
    /// Full detail with the foliage as `foliage` says.
    pub const fn full(foliage: FoliageMode) -> Self {
        Self { foliage, cell: 1 }
    }
}

/// Meshes a chunk at the detail asked: [`mesh_chunk_with`] for cells of one block; coarse
/// cells otherwise (opaque foliage, no occlusion, skirts).
pub fn mesh_chunk_detail(
    p: &PaddedChunk,
    blocks: &Blocks,
    tint: &ChunkTint,
    detail: MeshDetail,
) -> ChunkMesh {
    let cell = usize::from(detail.cell);
    if cell <= 1 {
        return mesh_chunk_with(p, blocks, tint, detail.foliage);
    }
    let c = coarsen(p, blocks, cell);
    let mut out = ChunkMesh::default();
    let first = c.blocks[0];
    if c.blocks.iter().all(|&b| b == first) {
        return out;
    }
    SCRATCH.with(|s| {
        mesh_into(
            &mut out,
            &mut s.borrow_mut(),
            &c,
            blocks,
            tint,
            FoliageMode::Opaque,
            true,
        );
    });
    skirts(&mut out, &c, blocks, tint, cell);
    out.finish();
    out
}

/// Ranges of one axis of the padded chunk: the border below, the cells, the border above.
fn groups(cell: usize) -> Vec<(i32, i32)> {
    let mut g = vec![(-1, -1)];
    g.extend((0..N / cell).map(|k| ((k * cell) as i32, (k * cell + cell - 1) as i32)));
    g.push((N as i32, N as i32));
    g
}

/// The padded chunk resampled in cells of `cell` blocks (each cell filled with its
/// representative block).
pub fn coarsen(p: &PaddedChunk, blocks: &Blocks, cell: usize) -> PaddedChunk {
    debug_assert!(cell.is_power_of_two() && cell <= N);
    let mut out = PaddedChunk::filled(AIR);
    let g = groups(cell);
    for &(y0, y1) in &g {
        for &(z0, z1) in &g {
            for &(x0, x1) in &g {
                let b = representative(p, blocks, [x0, y0, z0], [x1, y1, z1]);
                for y in y0..=y1 {
                    for z in z0..=z1 {
                        for x in x0..=x1 {
                            out.set(x, y, z, b);
                        }
                    }
                }
            }
        }
    }
    out
}

/// The block standing for the box `lo..=hi`.
fn representative(p: &PaddedChunk, blocks: &Blocks, lo: [i32; 3], hi: [i32; 3]) -> BlockId {
    let (mut solid, mut water, mut total) = (0usize, 0usize, 0usize);
    let mut wet = AIR;
    // Highest solid block of each column of the box, with its height: (block, y, count).
    // The columns' tops are looked for up to one cell higher: a thin surface (grass over earth)
    // dropped with a mostly empty cell above still colours the cell below it.
    let above = (hi[1] + (hi[1] - lo[1] + 1)).min(N as i32);
    let mut tops: Vec<(BlockId, i32, usize)> = Vec::with_capacity(16);
    for z in lo[2]..=hi[2] {
        for x in lo[0]..=hi[0] {
            let mut top = None;
            for y in (hi[1] + 1..=above).rev() {
                let b = p.get(x, y, z);
                if blocks.matter(b) == Matter::Solid {
                    top = Some((b, y));
                    break;
                }
            }
            // From the top down: the first solid block met is the column's highest.
            for y in (lo[1]..=hi[1]).rev() {
                let b = p.get(x, y, z);
                total += 1;
                match blocks.matter(b) {
                    Matter::Solid => {
                        solid += 1;
                        top.get_or_insert((b, y));
                    }
                    Matter::Fluid => {
                        water += 1;
                        wet = b;
                    }
                    Matter::Empty | Matter::Layer => {}
                }
            }
            if let Some((b, y)) = top {
                match tops.iter_mut().find(|t| t.0 == b) {
                    Some(t) => {
                        t.1 = t.1.max(y);
                        t.2 += 1;
                    }
                    None => tops.push((b, y, 1)),
                }
            }
        }
    }
    // Half solid: solid, unless the other half is water (the shores keep their place instead of
    // spreading over the shallows).
    if 2 * solid > total || (2 * solid == total && water == 0) {
        // Most frequent surface block, the highest on a tie.
        if let Some(&(b, _, _)) = tops.iter().max_by_key(|t| (t.2, t.1)) {
            return b;
        }
    }
    // Water from one layer's worth: shallow rivers stay drawn in cells of 4.
    let layer = (hi[0] - lo[0] + 1) as usize * (hi[2] - lo[2] + 1) as usize;
    if water >= layer && water > 0 {
        wet
    } else {
        AIR
    }
}

/// Adds the skirts of a coarse chunk (see the module).
fn skirts(out: &mut ChunkMesh, c: &PaddedChunk, blocks: &Blocks, tint: &ChunkTint, cell: usize) {
    let n = N as i32;
    let solid = |x: i32, y: i32, z: i32| blocks.is_solid(c.get(x, y, z));
    // (axis, sign, the side's cells): x = 0 facing −x, x = 32 facing +x, then z.
    for (d, sign) in [(0usize, -1i32), (0, 1), (2, -1), (2, 1)] {
        let edge = if sign < 0 { 0 } else { n - 1 };
        let plane = if sign < 0 { 0.0 } else { N as f32 };
        for along in (0..N).step_by(cell) {
            let at = |y: i32| {
                if d == 0 {
                    (edge, y, along as i32)
                } else {
                    (along as i32, y, edge)
                }
            };
            // Highest solid cell of this column with no solid cell right above it (the
            // border above the chunk stands for the cell above the top one).
            let surface = (0..n).rev().step_by(cell).find(|&y| {
                let (x, _, z) = at(y);
                solid(x, y, z) && !solid(x, y + 1, z)
            });
            let Some(y) = surface else {
                continue;
            };
            let (x, _, z) = at(y);
            let block = c.get(x, y, z);
            let top = y + 1;
            let bottom = (top - SKIRT_DEPTH.max(cell as i32)).max(0);
            let face = Face {
                block,
                water: false,
                depth: 0,
                layer: false,
                foliage: blocks.is_foliage(block),
                step: false,
                ao: [3; 4],
            };
            let (u, v) = ((d + 1) % 3, (d + 2) % 3);
            // Rectangle in (u, v): for x sides u = y, v = z; for z sides u = x, v = y.
            let rect = if d == 0 {
                [bottom as usize, along, (top - bottom) as usize, cell]
            } else {
                [along, bottom as usize, cell, (top - bottom) as usize]
            };
            emit(
                out,
                blocks,
                tint,
                FoliageMode::Opaque,
                face,
                d,
                u,
                v,
                sign,
                plane,
                rect,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::NP;

    fn padded(f: impl Fn(i32, i32, i32) -> BlockId) -> PaddedChunk {
        let mut p = PaddedChunk::filled(AIR);
        for y in -1..=32 {
            for z in -1..=32 {
                for x in -1..=32 {
                    p.set(x, y, z, f(x, y, z));
                }
            }
        }
        p
    }

    #[test]
    fn half_solid_cells_are_solid_and_show_their_top_block() {
        let b = Blocks::builtin();
        let (stone, grass, water) = (
            b.id("granite").unwrap(),
            b.id("grass").unwrap(),
            b.id("water").unwrap(),
        );
        // Ground up to y = 9 (grass on top), water above up to 12.
        let p = padded(|_, y, _| match y {
            ..9 => stone,
            9 => grass,
            10..13 => water,
            _ => AIR,
        });
        let c = coarsen(&p, &b, 2);
        // Cell y 8–9: two solid layers, grass on top.
        assert_eq!(c.get(0, 8, 0), grass);
        assert_eq!(c.get(1, 9, 1), grass);
        // Half sand, half water: water.
        let sand = b.id("sand").unwrap();
        let shore = padded(|_, y, _| match y {
            ..5 => sand,
            5..9 => water,
            _ => AIR,
        });
        assert_eq!(coarsen(&shore, &b, 2).get(0, 4, 0), water);
        // A river one block deep still shows in cells of 4.
        let river = padded(|_, y, _| match y {
            ..8 => stone,
            8 => water,
            _ => AIR,
        });
        assert_eq!(coarsen(&river, &b, 4).get(0, 8, 0), water);
        // Cells y 10–11 water, 12–13 half water: water; 14–15 air.
        assert_eq!(c.get(0, 10, 0), water);
        assert_eq!(c.get(0, 12, 0), water);
        assert_eq!(c.get(0, 14, 0), AIR);
        // A trunk standing on the ground does not colour the cell.
        let log = b.id("spruce_log").unwrap();
        let trunk = padded(|x, y, z| match (x, y, z) {
            (_, ..9, _) => stone,
            (_, 9, _) => grass,
            (0, 10..14, 0) => log,
            _ => AIR,
        });
        assert_eq!(coarsen(&trunk, &b, 4).get(0, 9, 0), grass);
        // A lone block in a cell of 8 is dropped; 4 of 8 stay.
        let lone = padded(|x, y, z| if (x, y, z) == (4, 4, 4) { stone } else { AIR });
        assert_eq!(coarsen(&lone, &b, 2).get(4, 4, 4), AIR);
        let half = padded(|_, y, _| if y == 4 { stone } else { AIR });
        assert_eq!(coarsen(&half, &b, 2).get(4, 5, 4), stone);
        // The border is resampled over its single layer.
        let c = coarsen(&p, &b, 4);
        // (y 8–11: half ground, half water, so water; y 4–7 is then the surface, green.)
        assert_eq!(c.get(-1, 8, 5), water);
        assert_eq!(c.get(-1, 4, 5), grass);
        assert_eq!(c.get(32, 4, 5), grass);
        assert_eq!(c.get(5, -1, 5), stone);
    }

    #[test]
    fn flat_ground_gives_one_top_quad_and_skirts() {
        let b = Blocks::builtin();
        let stone = b.id("granite").unwrap();
        let p = padded(|_, y, _| if y < 10 { stone } else { AIR });
        for cell in [2u8, 4] {
            let detail = MeshDetail {
                foliage: FoliageMode::Opaque,
                cell,
            };
            let m = mesh_chunk_detail(&p, &b, &ChunkTint::NONE, detail);
            let o = m.opaque.unpack();
            let tops = (0..o.quad_count())
                .filter(|&q| o.normals[4 * q] == [0.0, 1.0, 0.0])
                .count();
            // One merged top, at the rounded height (10 is even: unchanged for 2, 12 for 4).
            assert_eq!(tops, 1, "cell {cell}");
            let want = if cell == 2 { 10.0 } else { 12.0 };
            assert!(
                (0..o.positions.len())
                    .filter(|&i| o.normals[i] == [0.0, 1.0, 0.0])
                    .all(|i| o.positions[i][1] == want)
            );
            // Skirts: 32 / cell columns on each of the four sides, from the top 4 m down.
            let sides = o.quad_count() - tops;
            assert_eq!(sides, 4 * 32 / usize::from(cell), "cell {cell}");
            for i in 0..o.positions.len() {
                if o.normals[i][1] == 0.0 {
                    let y = o.positions[i][1];
                    assert!(y == want || y == want - 4.0, "{y}");
                }
            }
        }
    }

    #[test]
    fn full_detail_is_the_ordinary_mesh_and_uniform_chunks_are_empty() {
        let b = Blocks::builtin();
        let stone = b.id("granite").unwrap();
        let p = padded(|x, y, z| {
            if y < 10 || (x, y, z) == (3, 10, 3) {
                stone
            } else {
                AIR
            }
        });
        let full = MeshDetail::full(FoliageMode::CutOut);
        assert_eq!(
            mesh_chunk_detail(&p, &b, &ChunkTint::NONE, full),
            mesh_chunk_with(&p, &b, &ChunkTint::NONE, FoliageMode::CutOut)
        );
        let coarse = MeshDetail {
            foliage: FoliageMode::Opaque,
            cell: 4,
        };
        let rock = PaddedChunk::filled(stone);
        assert!(mesh_chunk_detail(&rock, &b, &ChunkTint::NONE, coarse).is_empty());
        assert_eq!(rock.blocks.len(), NP * NP * NP);
    }

    #[test]
    fn coarse_forests_have_far_fewer_quads() {
        // A rough canopy: leaves over ground, with holes, at random heights.
        let b = Blocks::builtin();
        let (stone, leaves) = (b.id("granite").unwrap(), b.id("spruce_leaves").unwrap());
        let p = padded(|x, y, z| {
            let h = ((x * 7 + z * 13) ^ (x * z)).rem_euclid(5);
            if y < 6 {
                stone
            } else if y < 12 + h && (x * 3 + z * 5 + y).rem_euclid(7) != 0 {
                leaves
            } else {
                AIR
            }
        });
        let full = mesh_chunk_with(&p, &b, &ChunkTint::NONE, FoliageMode::Opaque).quad_count();
        let q = |cell| {
            let d = MeshDetail {
                foliage: FoliageMode::Opaque,
                cell,
            };
            mesh_chunk_detail(&p, &b, &ChunkTint::NONE, d).quad_count()
        };
        let (two, four) = (q(2), q(4));
        assert!(two * 3 < full && four * 3 < two, "{full} {two} {four}");
    }
}
