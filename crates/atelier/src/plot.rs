//! The plot: a flat box of blocks outside the world (closed edges, no torus: block coordinates
//! are plain `0..size` integers), held densely, with the chunks to remesh.

use std::collections::BTreeSet;

use nascio_chunk::block::{AIR, BlockId};
use nascio_chunk::chunk::PaddedChunk;
use nascio_world::structure::Structure;

/// Side of a chunk, blocks.
pub const CHUNK: i32 = nascio_core::consts::CHUNK_SIZE;

/// One block change: position, block before, block after.
pub type Change = ([i32; 3], BlockId, BlockId);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plot {
    /// Size in blocks.
    size: [i32; 3],
    blocks: Vec<BlockId>,
    dirty: BTreeSet<[i32; 3]>,
}

impl Plot {
    /// An empty plot of `chunks` chunks per axis.
    pub fn new(chunks: [i32; 3]) -> Self {
        let size = chunks.map(|c| c * CHUNK);
        let n = (size[0] * size[1] * size[2]) as usize;
        let mut p = Self {
            size,
            blocks: vec![AIR; n],
            dirty: BTreeSet::new(),
        };
        p.mark_all();
        p
    }

    /// A plot from its blocks (`x` fastest, then `z`, then `y`).
    pub fn from_blocks(size: [i32; 3], blocks: Vec<BlockId>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            size.iter().all(|s| *s > 0 && s % CHUNK == 0),
            "plot size {size:?}: whole chunks"
        );
        anyhow::ensure!(
            blocks.len() == (size[0] * size[1] * size[2]) as usize,
            "plot: {} blocks for {size:?}",
            blocks.len()
        );
        let mut p = Self {
            size,
            blocks,
            dirty: BTreeSet::new(),
        };
        p.mark_all();
        Ok(p)
    }

    pub fn size(&self) -> [i32; 3] {
        self.size
    }

    pub fn chunks(&self) -> [i32; 3] {
        self.size.map(|s| s / CHUNK)
    }

    pub fn blocks(&self) -> &[BlockId] {
        &self.blocks
    }

    pub fn inside(&self, p: [i32; 3]) -> bool {
        (0..3).all(|k| (0..self.size[k]).contains(&p[k]))
    }

    fn index(&self, p: [i32; 3]) -> usize {
        (p[0] + self.size[0] * (p[2] + self.size[2] * p[1])) as usize
    }

    /// Block at `p` (air outside the plot).
    pub fn get(&self, p: [i32; 3]) -> BlockId {
        if self.inside(p) {
            self.blocks[self.index(p)]
        } else {
            AIR
        }
    }

    /// Sets a block; returns the change (`None` outside the plot or when nothing changes).
    pub fn set(&mut self, p: [i32; 3], id: BlockId) -> Option<Change> {
        if !self.inside(p) {
            return None;
        }
        let i = self.index(p);
        let old = self.blocks[i];
        if old == id {
            return None;
        }
        self.blocks[i] = id;
        // The chunk and the neighbours whose border shows this block.
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let q = [p[0] + dx, p[1] + dy, p[2] + dz];
                    if self.inside(q) {
                        self.dirty.insert(q.map(|c| c.div_euclid(CHUNK)));
                    }
                }
            }
        }
        Some((p, old, id))
    }

    /// Fills the box between two corners (included) with `id`; returns the changes.
    pub fn fill(&mut self, a: [i32; 3], b: [i32; 3], id: BlockId) -> Vec<Change> {
        let lo: [i32; 3] = std::array::from_fn(|k| a[k].min(b[k]).max(0));
        let hi: [i32; 3] = std::array::from_fn(|k| a[k].max(b[k]).min(self.size[k] - 1));
        let mut out = Vec::new();
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                for x in lo[0]..=hi[0] {
                    out.extend(self.set([x, y, z], id));
                }
            }
        }
        out
    }

    /// Flat ground: `dirt` below `ground_y - 1`, `grass` at `ground_y - 1`, air above.
    pub fn flat(chunks: [i32; 3], ground_y: i32, grass: BlockId, dirt: BlockId) -> Self {
        let mut p = Self::new(chunks);
        let [sx, sy, sz] = p.size;
        for y in 0..ground_y.min(sy) {
            let id = if y == ground_y - 1 { grass } else { dirt };
            for z in 0..sz {
                for x in 0..sx {
                    let i = p.index([x, y, z]);
                    p.blocks[i] = id;
                }
            }
        }
        p.mark_all();
        p
    }

    /// Copies the blocks of `other` (same size) in the columns of `rect` (`[x0, z0, x1, z1]`,
    /// ends excluded), every height, and marks every chunk; nothing if the sizes differ.
    pub fn copy_rect(&mut self, other: &Plot, rect: [i32; 4]) {
        if self.size != other.size {
            return;
        }
        let [sx, sy, sz] = self.size;
        let (x0, x1) = (rect[0].clamp(0, sx), rect[2].clamp(0, sx));
        let (z0, z1) = (rect[1].clamp(0, sz), rect[3].clamp(0, sz));
        if x0 >= x1 {
            return;
        }
        for y in 0..sy {
            for z in z0..z1 {
                let i = self.index([x0, y, z]);
                let j = i + (x1 - x0) as usize;
                self.blocks[i..j].copy_from_slice(&other.blocks[i..j]);
            }
        }
        self.mark_all();
    }

    /// Marks every chunk to remesh.
    pub fn mark_all(&mut self) {
        let [cx, cy, cz] = self.chunks();
        for y in 0..cy {
            for z in 0..cz {
                for x in 0..cx {
                    self.dirty.insert([x, y, z]);
                }
            }
        }
    }

    /// The chunks to remesh, emptied.
    pub fn take_dirty(&mut self) -> Vec<[i32; 3]> {
        std::mem::take(&mut self.dirty).into_iter().collect()
    }

    /// Chunk `c` with its one-block border (air outside the plot), for meshing.
    pub fn padded(&self, c: [i32; 3]) -> PaddedChunk {
        let mut p = PaddedChunk::filled(AIR);
        let o = c.map(|v| v * CHUNK);
        for y in -1..=CHUNK {
            for z in -1..=CHUNK {
                for x in -1..=CHUNK {
                    let id = self.get([o[0] + x, o[1] + y, o[2] + z]);
                    if id != AIR {
                        p.set(x, y, z, id);
                    }
                }
            }
        }
        p
    }

    /// The blocks of the box between `a` and `b` (included) as a structure anchored at
    /// `anchor` (clamped into the box); air and `skip` blocks are void.
    pub fn capture(
        &self,
        name: &str,
        a: [i32; 3],
        b: [i32; 3],
        anchor: [i32; 3],
        names: &dyn Fn(BlockId) -> String,
        skip: &dyn Fn(BlockId) -> bool,
    ) -> anyhow::Result<Structure> {
        let lo: [i32; 3] = std::array::from_fn(|k| a[k].min(b[k]));
        let hi: [i32; 3] = std::array::from_fn(|k| a[k].max(b[k]));
        let size: [i32; 3] = std::array::from_fn(|k| hi[k] - lo[k] + 1);
        let anchor: [i32; 3] = std::array::from_fn(|k| (anchor[k] - lo[k]).clamp(0, size[k] - 1));
        let mut s = Structure::empty(name, size, anchor)?;
        for y in 0..size[1] {
            for z in 0..size[2] {
                for x in 0..size[0] {
                    let id = self.get([lo[0] + x, lo[1] + y, lo[2] + z]);
                    if id != AIR && !skip(id) {
                        s.set(x, y, z, Some(&names(id)));
                    }
                }
            }
        }
        Ok(s)
    }

    /// Puts a structure's blocks (resolved: offsets from the anchor and ids) with its anchor at
    /// `at`; void cells keep their block. Returns the changes.
    pub fn place(&mut self, blocks: &[(i32, i32, i32, BlockId)], at: [i32; 3]) -> Vec<Change> {
        blocks
            .iter()
            .filter_map(|&(dx, dy, dz, id)| self.set([at[0] + dx, at[1] + dy, at[2] + dz], id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_mark_their_chunks_and_neighbours() {
        let mut p = Plot::flat([2, 2, 2], 10, 3, 4);
        assert_eq!(p.take_dirty().len(), 8);
        assert_eq!(p.get([5, 9, 5]), 3);
        assert_eq!(p.get([5, 0, 5]), 4);
        assert_eq!(p.get([-1, 0, 0]), AIR, "outside: air");
        assert!(p.set([5, 9, 5], 3).is_none(), "same block: no change");
        assert_eq!(p.set([31, 20, 5], 7), Some(([31, 20, 5], AIR, 7)));
        let d = p.take_dirty();
        assert_eq!(d, vec![[0, 0, 0], [1, 0, 0]]);
        let pad = p.padded([1, 0, 0]);
        assert_eq!(pad.get(-1, 20, 5), 7, "border taken from the neighbour");
        assert_eq!(p.fill([0, 30, 0], [100, 40, 1], 9).len(), 64 * 11 * 2);
    }
}
