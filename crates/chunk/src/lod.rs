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
//!
//! The far ring travels in this form ([`CoarseChunk`], [`CoarseTint`]): the representative
//! block of every cell and of the border's cells, and the water depth of every cell. The
//! client expands it and meshes it with the same code, so a chunk meshed from what the server
//! sent is exactly the chunk meshed from its blocks. A coarse cell's water depth is the
//! deepest of its columns (0 on land).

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
    if detail.cell <= 1 {
        return mesh_chunk_with(p, blocks, tint, detail.foliage);
    }
    CoarseChunk::from_padded(p, blocks, detail.cell)
        .mesh(blocks, &CoarseTint::new(tint, detail.cell).tint())
}

/// Cell sizes of a coarse chunk, blocks.
pub const COARSE_CELLS: [u8; 4] = [2, 4, 8, 16];

/// A chunk resampled in cells of `cell` blocks: the representative block of each cell and of
/// each cell of the one-block border, `side³` values (`side = 32 / cell + 2`), `x` fastest
/// then `z` then `y`, the border first and last along each axis. Uniform when every value,
/// border included, is the same (its mesh is then empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoarseChunk {
    cell: u8,
    cells: CoarseCells,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CoarseCells {
    Uniform(BlockId),
    Cells(Box<[BlockId]>),
}

impl CoarseChunk {
    /// Values per side for cells of `cell` blocks, border included.
    pub const fn side(cell: u8) -> usize {
        N / cell as usize + 2
    }

    /// Values of a chunk with cells of `cell` blocks, border included.
    pub const fn volume(cell: u8) -> usize {
        let s = Self::side(cell);
        s * s * s
    }

    /// The padded chunk resampled (see the module).
    pub fn from_padded(p: &PaddedChunk, blocks: &Blocks, cell: u8) -> Self {
        debug_assert!(COARSE_CELLS.contains(&cell));
        let g = groups(usize::from(cell));
        let mut cells = Vec::with_capacity(Self::volume(cell));
        for &(y0, y1) in &g {
            for &(z0, z1) in &g {
                for &(x0, x1) in &g {
                    cells.push(representative(p, blocks, [x0, y0, z0], [x1, y1, z1]));
                }
            }
        }
        Self::from_cells(cell, cells).expect("valid cell and volume")
    }

    /// A chunk whose values are all `id`.
    pub fn uniform(cell: u8, id: BlockId) -> Self {
        Self {
            cell,
            cells: CoarseCells::Uniform(id),
        }
    }

    /// A chunk from its [`Self::volume`] values; `None` for a cell size outside
    /// [`COARSE_CELLS`] or a wrong count.
    pub fn from_cells(cell: u8, cells: Vec<BlockId>) -> Option<Self> {
        if !COARSE_CELLS.contains(&cell) || cells.len() != Self::volume(cell) {
            return None;
        }
        let first = cells[0];
        let cells = if cells.iter().all(|&b| b == first) {
            CoarseCells::Uniform(first)
        } else {
            CoarseCells::Cells(cells.into_boxed_slice())
        };
        Some(Self { cell, cells })
    }

    /// Size of the cells, blocks.
    pub fn cell(&self) -> u8 {
        self.cell
    }

    /// The single value of a uniform chunk.
    pub fn as_uniform(&self) -> Option<BlockId> {
        match self.cells {
            CoarseCells::Uniform(id) => Some(id),
            CoarseCells::Cells(_) => None,
        }
    }

    /// The values of a chunk that is not uniform.
    pub fn cells(&self) -> Option<&[BlockId]> {
        match &self.cells {
            CoarseCells::Uniform(_) => None,
            CoarseCells::Cells(c) => Some(c),
        }
    }

    /// Bytes on the heap.
    pub fn heap_bytes(&self) -> usize {
        self.cells().map_or(0, std::mem::size_of_val)
    }

    /// The value covering local block `(x, y, z)` of the padded chunk (each in `-1..=32`):
    /// [`Self::expand`]`.get(x, y, z)` without expanding.
    pub fn get(&self, x: i32, y: i32, z: i32) -> BlockId {
        let cells = match &self.cells {
            CoarseCells::Uniform(id) => return *id,
            CoarseCells::Cells(c) => c,
        };
        let s = Self::side(self.cell);
        let c = i32::from(self.cell);
        let i = |v: i32| match v {
            ..0 => 0,
            v if v >= N as i32 => s - 1,
            v => 1 + (v / c) as usize,
        };
        cells[i(x) + s * (i(z) + s * i(y))]
    }

    /// The padded chunk with every cell filled with its value ([`coarsen`]'s result).
    pub fn expand(&self) -> PaddedChunk {
        let cells = match &self.cells {
            CoarseCells::Uniform(id) => return PaddedChunk::filled(*id),
            CoarseCells::Cells(c) => c,
        };
        let mut out = PaddedChunk::filled(AIR);
        let g = groups(usize::from(self.cell));
        let mut k = 0;
        for &(y0, y1) in &g {
            for &(z0, z1) in &g {
                for &(x0, x1) in &g {
                    let b = cells[k];
                    k += 1;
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

    /// Its mesh: opaque foliage, no occlusion, skirts; `tint` as [`CoarseTint::tint`] gives it.
    pub fn mesh(&self, blocks: &Blocks, tint: &ChunkTint) -> ChunkMesh {
        let mut out = ChunkMesh::default();
        if self.as_uniform().is_some() {
            return out;
        }
        let c = self.expand();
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
        skirts(&mut out, &c, blocks, tint, usize::from(self.cell));
        out.finish();
        out
    }
}

/// Render data of a coarse chunk column: the grass tint of its corners, and the water depth
/// of each cell (the deepest of its columns), `x` fastest.
#[derive(Clone, Debug, PartialEq)]
pub struct CoarseTint {
    pub cell: u8,
    pub grass: Option<BlockId>,
    /// Linear RGB at local `(0, 0)`, `(32, 0)`, `(0, 32)`, `(32, 32)`.
    pub corners: [[f32; 3]; 4],
    /// `(32 / cell)²` depths, blocks; 255: deep or unknown.
    pub water_depth: Vec<u8>,
}

impl CoarseTint {
    /// Cells per side.
    pub const fn side(cell: u8) -> usize {
        N / cell as usize
    }

    /// The tint of a column, in cells of `cell` blocks.
    pub fn new(t: &ChunkTint, cell: u8) -> Self {
        let (c, n) = (usize::from(cell), Self::side(cell));
        let water_depth = (0..n * n)
            .map(|k| {
                let (i, j) = (k % n, k / n);
                (0..c * c)
                    .map(|q| t.water_depth[(i * c + q % c) + N * (j * c + q / c)])
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        Self {
            cell,
            grass: t.grass,
            corners: t.corners,
            water_depth,
        }
    }

    /// The column's tint for meshing: every column takes its cell's depth.
    pub fn tint(&self) -> ChunkTint {
        let c = usize::from(self.cell);
        let n = Self::side(self.cell);
        ChunkTint {
            grass: self.grass,
            corners: self.corners,
            water_depth: std::array::from_fn(|k| {
                let (x, z) = (k % N, k / N);
                self.water_depth[x / c + n * (z / c)]
            }),
        }
    }
}

/// Ranges of one axis of the padded chunk: the border below, the cells, the border above.
fn groups(cell: usize) -> Vec<(i32, i32)> {
    let mut g = vec![(-1, -1)];
    g.extend((0..N / cell).map(|k| ((k * cell) as i32, (k * cell + cell - 1) as i32)));
    g.push((N as i32, N as i32));
    g
}

/// Ranges `(lo, hi)` (local, both included) of one axis of a coarse chunk in cells of `cell`
/// blocks, in the order of its values: the border below, the cells, the border above.
pub fn cell_ranges(cell: u8) -> Vec<(i32, i32)> {
    groups(usize::from(cell))
}

/// The padded chunk resampled in cells of `cell` blocks (each cell filled with its
/// representative block).
pub fn coarsen(p: &PaddedChunk, blocks: &Blocks, cell: u8) -> PaddedChunk {
    CoarseChunk::from_padded(p, blocks, cell).expand()
}

/// The block standing for the box `lo..=hi`.
fn representative(p: &PaddedChunk, blocks: &Blocks, lo: [i32; 3], hi: [i32; 3]) -> BlockId {
    let mut t = CellTally::default();
    let above = CellTally::above(lo[1], hi[1], N as i32);
    for z in lo[2]..=hi[2] {
        for x in lo[0]..=hi[0] {
            let mut c = TallyColumn::default();
            for y in (hi[1] + 1..=above).rev() {
                let b = p.get(x, y, z);
                if blocks.matter(b) == Matter::Solid {
                    c.top = Some((b, y));
                    break;
                }
            }
            // From the top down: the first solid block met is the column's highest.
            for y in (lo[1]..=hi[1]).rev() {
                let b = p.get(x, y, z);
                match blocks.matter(b) {
                    Matter::Solid => {
                        c.solid += 1;
                        c.top.get_or_insert((b, y));
                    }
                    Matter::Fluid => {
                        c.water += 1;
                        c.wet = Some(b);
                    }
                    Matter::Empty | Matter::Layer => {}
                }
            }
            t.column((hi[1] - lo[1] + 1) as usize, &c);
        }
    }
    t.block((hi[0] - lo[0] + 1) as usize * (hi[2] - lo[2] + 1) as usize)
}

/// What the representative rule needs of one block column of a cell (`lo..=hi` in height).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TallyColumn {
    /// Solid blocks and fluid blocks in `lo..=hi`.
    pub solid: usize,
    pub water: usize,
    /// The lowest fluid block in `lo..=hi`.
    pub wet: Option<BlockId>,
    /// The highest solid block in `lo..=above` ([`CellTally::above`]), with its height.
    pub top: Option<(BlockId, i32)>,
}

/// The representative block of a cell (see the module), fed one block column at a time, `x`
/// fastest then `z`: [`CoarseChunk::from_padded`] reads the columns from a padded chunk, the
/// server's direct production from the generator's columns, and both give the same blocks.
#[derive(Clone, Debug, Default)]
pub struct CellTally {
    solid: usize,
    water: usize,
    total: usize,
    wet: BlockId,
    /// Highest solid block of each column: (block, highest y, count), in order of appearance.
    tops: Vec<(BlockId, i32, usize)>,
}

impl CellTally {
    /// Up to where the columns' tops are looked for, for a cell `lo..=hi` of a chunk whose
    /// values go up to `limit` (the padded chunk's top layer): one cell higher. A thin surface
    /// (grass over earth) dropped with a mostly empty cell above still colours the cell below.
    pub fn above(lo: i32, hi: i32, limit: i32) -> i32 {
        (hi + (hi - lo + 1)).min(limit)
    }

    /// Adds a column of `height` blocks.
    pub fn column(&mut self, height: usize, c: &TallyColumn) {
        self.total += height;
        self.solid += c.solid;
        self.water += c.water;
        if let Some(w) = c.wet {
            self.wet = w;
        }
        if let Some((b, y)) = c.top {
            match self.tops.iter_mut().find(|t| t.0 == b) {
                Some(t) => {
                    t.1 = t.1.max(y);
                    t.2 += 1;
                }
                None => self.tops.push((b, y, 1)),
            }
        }
    }

    /// The cell's block; `layer` is its number of columns.
    pub fn block(&self, layer: usize) -> BlockId {
        let (solid, water, total) = (self.solid, self.water, self.total);
        // Half solid: solid, unless the other half is water (the shores keep their place
        // instead of spreading over the shallows).
        if 2 * solid > total || (2 * solid == total && water == 0) {
            // Most frequent surface block, the highest on a tie.
            if let Some(&(b, _, _)) = self.tops.iter().max_by_key(|t| (t.2, t.1)) {
                return b;
            }
        }
        // Water from one layer's worth: shallow rivers stay drawn in cells of 4.
        if water >= layer && water > 0 {
            self.wet
        } else {
            AIR
        }
    }

    /// Empties the tally for the next cell.
    pub fn clear(&mut self) {
        (self.solid, self.water, self.total, self.wet) = (0, 0, 0, AIR);
        self.tops.clear();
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

    #[test]
    fn coarse_values_are_read_without_expanding() {
        let b = Blocks::builtin();
        let (stone, grass) = (b.id("granite").unwrap(), b.id("grass").unwrap());
        let p = padded(|x, y, z| match y {
            ..5 => stone,
            5 if x < 16 => grass,
            6 if z > 20 => stone,
            v if v > 30 && x == 32 => grass,
            _ => AIR,
        });
        for cell in COARSE_CELLS {
            let c = CoarseChunk::from_padded(&p, &b, cell);
            let e = c.expand();
            for y in -1..=32 {
                for z in -1..=32 {
                    for x in -1..=32 {
                        assert_eq!(
                            c.get(x, y, z),
                            e.get(x, y, z),
                            "({x}, {y}, {z}) cell {cell}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn coarse_tint_keeps_the_deepest_column_of_each_cell() {
        let mut t = ChunkTint::NONE;
        t.grass = Some(3);
        t.water_depth.fill(0);
        // Cell (1, 0) of 4: one column 7 deep, one 2 deep; cell (0, 1) of 4: land.
        t.water_depth[5 + N * 2] = 7;
        t.water_depth[6] = 2;
        t.water_depth[31 + N * 31] = 255;
        let c = CoarseTint::new(&t, 4);
        assert_eq!(c.water_depth.len(), 64);
        assert_eq!(c.water_depth[1], 7);
        assert_eq!(c.water_depth[8], 0);
        assert_eq!(c.water_depth[63], 255);
        let back = c.tint();
        assert_eq!((back.grass, back.corners), (t.grass, t.corners));
        for x in 4..8 {
            for z in 0..4 {
                assert_eq!(back.water_depth[x + N * z], 7);
            }
        }
        assert_eq!(back.water_depth[N * 4], 0);
        assert_eq!(CoarseTint::new(&t, 8).water_depth.len(), 16);
    }

    #[test]
    fn a_lake_of_uneven_depth_is_one_coarse_surface() {
        let b = Blocks::builtin();
        let (stone, water) = (b.id("granite").unwrap(), b.id("water").unwrap());
        // Water up to y = 11 over a flat bottom; the depths vary from column to column.
        let p = padded(|_, y, _| match y {
            ..4 => stone,
            4..12 => water,
            _ => AIR,
        });
        let mut tint = ChunkTint::NONE;
        for (k, d) in tint.water_depth.iter_mut().enumerate() {
            *d = (k % 7) as u8 + 1;
        }
        let d = MeshDetail {
            foliage: FoliageMode::Opaque,
            cell: 4,
        };
        let m = mesh_chunk_detail(&p, &b, &tint, d);
        let w = m.water.unpack();
        let tops = (0..w.quad_count())
            .filter(|&q| w.normals[4 * q] == [0.0, 1.0, 0.0])
            .count();
        assert_eq!(tops, 1, "one depth per cell: the cells' tops merge");
    }

    #[test]
    fn coarse_chunks_expand_to_their_cells() {
        let b = Blocks::builtin();
        let (stone, grass) = (b.id("granite").unwrap(), b.id("grass").unwrap());
        let p = padded(|x, y, z| match y {
            ..5 => stone,
            5 if x < 16 => grass,
            6 if z > 20 => stone,
            _ => AIR,
        });
        for cell in COARSE_CELLS {
            let c = CoarseChunk::from_padded(&p, &b, cell);
            assert_eq!(c.cell(), cell);
            let cells = c.cells().expect("not uniform");
            assert_eq!(cells.len(), CoarseChunk::volume(cell));
            assert_eq!(c.heap_bytes(), 2 * CoarseChunk::volume(cell));
            let e = c.expand();
            // Every block of a cell holds the cell's value; the first value is the border
            // corner (-1, -1, -1).
            assert_eq!(e.get(-1, -1, -1), cells[0]);
            let s = CoarseChunk::side(cell);
            let at = |x: usize, y: usize, z: usize| cells[x + s * (z + s * y)];
            assert_eq!(e.get(0, 0, 0), at(1, 1, 1));
            let last = 32 - i32::from(cell);
            assert_eq!(e.get(31, 31, 31), at(s - 2, s - 2, s - 2));
            assert_eq!(e.get(last, last, last), at(s - 2, s - 2, s - 2));
            assert_eq!(e.get(32, 32, 32), at(s - 1, s - 1, s - 1));
            assert_eq!(
                CoarseChunk::from_cells(cell, cells.to_vec()).as_ref(),
                Some(&c)
            );
        }
        let rock = CoarseChunk::from_padded(&PaddedChunk::filled(stone), &b, 4);
        assert_eq!(rock.as_uniform(), Some(stone));
        assert_eq!(rock.heap_bytes(), 0);
        assert!(rock.mesh(&b, &ChunkTint::NONE).is_empty());
        assert!(CoarseChunk::from_cells(3, vec![0; 1000]).is_none());
        assert!(CoarseChunk::from_cells(4, vec![0; 999]).is_none());
    }
}
