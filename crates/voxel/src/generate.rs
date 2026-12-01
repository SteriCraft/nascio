//! Pure, deterministic chunk generation (spec §5).
//!
//! Generation is column-based: the heights of a chunk column (plus a border) are computed once
//! in a [`ColumnSet`], and any chunk of that column — with its one-block border — is filled from
//! it. The same function fills the border, so neighbouring chunks always agree, across the seam
//! included.

use nascio_core::consts::{CHUNK_SIZE, CHUNKS_PER_AXIS};
use nascio_core::coords::ChunkPos;
use nascio_core::fmath::DetMath;

use crate::block::{AIR, BlockId, Matter};
use crate::chunk::{Chunk, ChunkDeltas, NP, PaddedChunk};
use crate::geology::{ColumnGeo, wrap};
use crate::terrain::{RockColumn, Terrain};
use crate::vegetation::{Part, rotate};
use nascio_chunk::lod::{CellTally, CoarseChunk, TallyColumn, cell_ranges};
use nascio_world::deposits::Body;

/// Columns stored around a chunk column: local `-2..=33` (one more than the padded border, for
/// the slope).
const NH: usize = NP + 2;

/// Surface data of one chunk column and its border.
#[derive(Clone, Debug)]
pub struct ColumnSet {
    pub cx: i32,
    pub cz: i32,
    /// Top solid block of each column, local `-1..=32`, `x` fastest.
    tops: Vec<i32>,
    /// Surface slope (m/m) of each column, local `-1..=32`.
    slopes: Vec<f32>,
    /// Water fills `top < y < water_top` (sea: 0; lakes: their surface), local `-1..=32`.
    water_tops: Vec<i32>,
    /// First magma block (the Moho) of each column, local `-1..=32`.
    mohos: Vec<i32>,
    /// Geology of each column, local `-1..=32`.
    geos: Vec<ColumnGeo>,
    /// Ore bodies that may reach the column.
    bodies: Vec<Body>,
    /// Plant blocks `(y, part, block)` above the ground of each column, local `-1..=32`.
    plants: Vec<Vec<(i32, Part, BlockId)>>,
    /// Highest plant block (`i32::MIN`: none).
    plant_top: i32,
}

impl ColumnSet {
    /// Computes the columns of chunk column `(cx, cz)` (wrapped).
    pub fn new(terrain: &Terrain, cx: i32, cz: i32) -> Self {
        let cx = cx.rem_euclid(CHUNKS_PER_AXIS);
        let cz = cz.rem_euclid(CHUNKS_PER_AXIS);
        let (ox, oz) = (cx * CHUNK_SIZE, cz * CHUNK_SIZE);
        let mut heights = vec![0.0f64; NH * NH];
        for lz in 0..NH {
            for lx in 0..NH {
                // Block columns are sampled at their centre.
                let x = f64::from(ox + lx as i32 - 2) + 0.5;
                let z = f64::from(oz + lz as i32 - 2) + 0.5;
                heights[lx + NH * lz] = terrain.height(x, z);
            }
        }
        let mut tops = vec![0; NP * NP];
        let mut slopes = vec![0.0; NP * NP];
        let mut water_tops = vec![0; NP * NP];
        let mut mohos = vec![0; NP * NP];
        let mut geos = vec![ColumnGeo::default(); NP * NP];
        for lz in 0..NP {
            for lx in 0..NP {
                let h = |dx: usize, dz: usize| heights[(lx + dx) + NH * (lz + dz)];
                tops[lx + NP * lz] = h(1, 1).floor() as i32;
                let gx = (h(2, 1) - h(0, 1)) * 0.5;
                let gz = (h(1, 2) - h(1, 0)) * 0.5;
                slopes[lx + NP * lz] = gx.det_hypot(gz) as f32;
                let x = f64::from(ox + lx as i32 - 1) + 0.5;
                let z = f64::from(oz + lz as i32 - 1) + 0.5;
                water_tops[lx + NP * lz] = terrain.water_top(x, z);
                mohos[lx + NP * lz] = terrain.moho_y(x, z, tops[lx + NP * lz]);
                geos[lx + NP * lz] = terrain.column_geo(x, z);
            }
        }
        let bodies = terrain.geology().bodies_near(
            f64::from(ox - 2),
            f64::from(oz - 2),
            f64::from(CHUNK_SIZE + 4),
        );
        // Plants of the column and its border, overhanging ones included. Where two overlap, the
        // trunk wins over the leaves.
        let mut plants = vec![Vec::new(); NP * NP];
        let mut plant_top = i32::MIN;
        let r = terrain.plant_reach();
        let found = terrain.plants_in(
            ox - 1 - r,
            oz - 1 - r,
            ox + CHUNK_SIZE + r,
            oz + CHUNK_SIZE + r,
        );
        for p in found {
            let (species, model) = terrain.plant_model(&p);
            for &(dx, dy, dz, part) in model {
                let (dx, dz) = rotate(dx, dz, p.rot, species.trunk_width);
                let (lx, lz) = (p.x + dx - ox, p.z + dz - oz);
                if !(-1..=CHUNK_SIZE).contains(&lx) || !(-1..=CHUNK_SIZE).contains(&lz) {
                    continue;
                }
                let k = Self::k(lx, lz);
                let y = p.base + dy;
                if y <= tops[k] {
                    continue;
                }
                let cell: &mut Vec<(i32, Part, BlockId)> = &mut plants[k];
                let block = species.block(part);
                match cell.iter_mut().find(|e| e.0 == y) {
                    Some(e) if part > e.1 => *e = (y, part, block),
                    Some(_) => {}
                    None => cell.push((y, part, block)),
                }
                plant_top = plant_top.max(y);
            }
        }
        // A trunk standing in the water by a river's shore replaces the water of its column.
        for (k, cell) in plants.iter().enumerate() {
            if water_tops[k] > tops[k] + 1
                && cell.iter().any(|e| e.0 == tops[k] + 1 && e.1 == Part::Log)
            {
                water_tops[k] = tops[k] + 1;
            }
        }
        Self {
            plants,
            plant_top,
            cx,
            cz,
            tops,
            slopes,
            water_tops,
            mohos,
            geos,
            bodies,
        }
    }

    /// First magma block of local column `(x, z)`.
    #[inline]
    pub fn moho(&self, x: i32, z: i32) -> i32 {
        self.mohos[Self::k(x, z)]
    }

    /// Chunk layers of the whole crust: from one chunk of magma below the deepest Moho up to
    /// the highest surface or water surface (without Moho data: `underground` chunks).
    pub fn crust_chunk_range(&self, underground: i32) -> std::ops::RangeInclusive<i32> {
        let lowest = *self.mohos.iter().min().expect("non-empty");
        if lowest == i32::MIN {
            return self.chunk_range(underground);
        }
        (lowest.div_euclid(CHUNK_SIZE) - 1)..=*self.chunk_range(0).end()
    }

    #[inline]
    fn k(x: i32, z: i32) -> usize {
        (x + 1) as usize + NP * (z + 1) as usize
    }

    /// Top solid block of local column `(x, z)`, each in `-1..=32`.
    #[inline]
    pub fn top(&self, x: i32, z: i32) -> i32 {
        self.tops[Self::k(x, z)]
    }

    /// Water depth (blocks, at most 255) of the 32² local columns, `x + 32 z`, for meshing.
    pub fn water_depths(&self) -> [u8; 1024] {
        std::array::from_fn(|k| {
            let (x, z) = ((k % 32) as i32, (k / 32) as i32);
            (self.water_top(x, z) - 1 - self.top(x, z)).clamp(0, 255) as u8
        })
    }

    /// Water fills local column `(x, z)` for `top < y < water_top`.
    #[inline]
    pub fn water_top(&self, x: i32, z: i32) -> i32 {
        self.water_tops[Self::k(x, z)]
    }

    /// Lowest and highest water top over the column and its border.
    pub fn water_range(&self) -> (i32, i32) {
        let lo = *self.water_tops.iter().min().expect("non-empty");
        let hi = *self.water_tops.iter().max().expect("non-empty");
        (lo, hi)
    }

    #[inline]
    pub fn slope(&self, x: i32, z: i32) -> f64 {
        f64::from(self.slopes[Self::k(x, z)])
    }

    /// Lowest and highest top over the column and its border.
    pub fn top_range(&self) -> (i32, i32) {
        let lo = *self.tops.iter().min().expect("non-empty");
        let hi = *self.tops.iter().max().expect("non-empty");
        (lo, hi)
    }

    /// Chunk layers `cy` worth generating: from `underground` chunks below the lowest surface
    /// up to the highest surface or water surface.
    pub fn chunk_range(&self, underground: i32) -> std::ops::RangeInclusive<i32> {
        let (lo, hi) = self.top_range();
        let bottom = lo.div_euclid(CHUNK_SIZE) - underground;
        // `hi + 1`: the snow cover sits above the top block.
        let top = (hi + 1)
            .max(self.water_range().1 - 1)
            .max(self.plant_top)
            .div_euclid(CHUNK_SIZE);
        bottom..=top
    }

    /// Whether chunk `cy` (with its border) can have a visible face. A chunk that is all
    /// solid, all water or all air cannot: it needs no filling for meshing.
    pub fn may_have_faces(&self, cy: i32) -> bool {
        let (lo_top, hi_top) = self.top_range();
        let (lo, hi) = (cy * CHUNK_SIZE - 1, cy * CHUNK_SIZE + CHUNK_SIZE);
        let (lo_water, hi_water) = self.water_range();
        let all_solid = hi <= lo_top;
        let all_fluid_or_air =
            lo > (hi_top + 1).max(self.plant_top) && (hi < lo_water || lo >= hi_water);
        !(all_solid || all_fluid_or_air)
    }

    /// Geology of local column `(x, z)`.
    #[inline]
    pub fn geo(&self, x: i32, z: i32) -> &ColumnGeo {
        &self.geos[Self::k(x, z)]
    }

    /// Ore bodies that may reach this column.
    pub fn bodies(&self) -> &[Body] {
        &self.bodies
    }

    /// Block at local column `(x, z)` (in `-1..=32`) and world height `y`.
    #[inline]
    pub fn block(&self, terrain: &Terrain, x: i32, y: i32, z: i32) -> BlockId {
        self.block_with(terrain, x, y, z, &mut None)
    }

    /// [`Self::block`], reusing `rock`, the rock data of column `(x, z)` (computed on first
    /// need; `None` when not yet computed).
    #[inline]
    fn block_with(
        &self,
        terrain: &Terrain,
        x: i32,
        y: i32,
        z: i32,
        rock: &mut Option<RockColumn>,
    ) -> BlockId {
        let top = self.top(x, z);
        let ids = &terrain.blocks().ids;
        if y > top {
            return self.above_ground(terrain, x, y, z);
        }
        let moho = self.moho(x, z);
        if y < moho {
            return ids.magma;
        }
        let (wx, wz) = (
            wrap(self.cx * CHUNK_SIZE + x),
            wrap(self.cz * CHUNK_SIZE + z),
        );
        let geo = self.geo(x, z);
        let rc =
            rock.get_or_insert_with(|| terrain.rock_column(geo, wx, wz, top, self.slope(x, z)));
        let (b, class) = terrain.rock_at(rc, geo, top, moho, top - y);
        if !self.bodies.is_empty()
            && let Some(ore) = terrain
                .geology()
                .ore(&self.bodies, class, b, wx, y, wz, top)
        {
            return ore;
        }
        b
    }

    /// Block at local column `(x, z)` and world height `y` above its top: water, plant, snow
    /// cover or air.
    #[inline]
    fn above_ground(&self, terrain: &Terrain, x: i32, y: i32, z: i32) -> BlockId {
        let top = self.top(x, z);
        let water_top = self.water_top(x, z);
        if y < water_top {
            return terrain.water_block(self.geo(x, z), y, water_top);
        }
        if y <= self.plant_top
            && let Some(&(_, _, b)) = self.plants[Self::k(x, z)].iter().find(|e| e.0 == y)
        {
            return b;
        }
        if y == top + 1
            && let Some(l) = terrain.snow_layer(self.geo(x, z), top, self.slope(x, z))
        {
            return l;
        }
        AIR
    }

    /// Chunk `cy` resampled in cells of `cell` blocks, without filling it: exactly
    /// `CoarseChunk::from_padded(&self.padded_chunk(terrain, cy), ..)`. Each block column is
    /// read as runs (the ground, solid; its water and ice; its plants and snow cover), and
    /// only the highest solid block of each column of a cell is evaluated.
    pub fn coarse_chunk(&self, terrain: &Terrain, cy: i32, cell: u8) -> CoarseChunk {
        self.coarse_chunks(terrain, [cy], cell)
            .pop()
            .expect("one chunk")
    }

    /// [`Self::coarse_chunk`] for each chunk layer of `cys`, sharing the columns' data.
    pub fn coarse_chunks(
        &self,
        terrain: &Terrain,
        cys: impl IntoIterator<Item = i32>,
        cell: u8,
    ) -> Vec<CoarseChunk> {
        let ranges = cell_ranges(cell);
        let mut runs: Vec<Option<Runs>> = vec![None; NP * NP];
        let mut tally = CellTally::default();
        let mut out = Vec::new();
        for cy in cys {
            let oy = cy * CHUNK_SIZE;
            let mut cells = Vec::with_capacity(CoarseChunk::volume(cell));
            for &(y0, y1) in &ranges {
                let above = CellTally::above(y0, y1, CHUNK_SIZE);
                let height = (y1 - y0 + 1) as usize;
                for &(z0, z1) in &ranges {
                    for &(x0, x1) in &ranges {
                        tally.clear();
                        for z in z0..=z1 {
                            for x in x0..=x1 {
                                let r = runs[Self::k(x, z)]
                                    .get_or_insert_with(|| self.runs(terrain, x, z));
                                let c = self.tally_column(
                                    terrain,
                                    r,
                                    x,
                                    z,
                                    [oy + y0, oy + y1, oy + above],
                                );
                                tally.column(height, &c);
                            }
                        }
                        cells.push(tally.block((x1 - x0 + 1) as usize * (z1 - z0 + 1) as usize));
                    }
                }
            }
            out.push(CoarseChunk::from_cells(cell, cells).expect("valid cell and volume"));
        }
        out
    }

    /// The runs above the ground of local column `(x, z)`.
    fn runs(&self, terrain: &Terrain, x: i32, z: i32) -> Runs {
        let (top, water_top) = (self.top(x, z), self.water_top(x, z));
        let mut above = Vec::new();
        if water_top - 1 > top {
            // Water, then its ice.
            let ice = terrain.water_ice(self.geo(x, z), water_top);
            let from = ice.map_or(water_top, |(f, _)| f.max(top + 1));
            above.push((top + 1, from - 1, terrain.blocks().ids.water));
            if let Some((_, b)) = ice {
                above.push((from, water_top - 1, b));
            }
        }
        // Above the water: the plants, and the snow cover where no plant stands on the ground.
        let mut singles: Vec<(i32, BlockId)> = self.plants[Self::k(x, z)]
            .iter()
            .filter(|e| e.0 >= water_top)
            .map(|e| (e.0, e.2))
            .collect();
        let snow_y = top + 1;
        if snow_y >= water_top
            && singles.iter().all(|e| e.0 != snow_y)
            && let Some(l) = terrain.snow_layer(self.geo(x, z), top, self.slope(x, z))
        {
            singles.push((snow_y, l));
        }
        singles.sort_unstable_by_key(|e| e.0);
        above.extend(singles.into_iter().map(|(y, b)| (y, y, b)));
        above.retain(|r| r.0 <= r.1);
        Runs { above, rock: None }
    }

    /// The [`TallyColumn`] of local column `(x, z)` (its runs `r`) for a cell from `lo` to
    /// `hi` whose tops are looked for up to `above` (world heights).
    fn tally_column(
        &self,
        terrain: &Terrain,
        r: &mut Runs,
        x: i32,
        z: i32,
        [lo, hi, above]: [i32; 3],
    ) -> TallyColumn {
        let blocks = terrain.blocks();
        let top = self.top(x, z);
        let overlap =
            |a: i32, b: i32, lo: i32, hi: i32| (b.min(hi) - a.max(lo) + 1).max(0) as usize;
        let mut c = TallyColumn::default();
        // Bottom up: the lowest fluid is the first met, the highest solid the last.
        for &(a, b, id) in &r.above {
            if a > above {
                break;
            }
            match blocks.matter(id) {
                Matter::Solid => {
                    c.solid += overlap(a, b, lo, hi);
                    if b >= lo {
                        c.top = Some((id, b.min(above)));
                    }
                }
                Matter::Fluid => {
                    let n = overlap(a, b, lo, hi);
                    c.water += n;
                    if n > 0 && c.wet.is_none() {
                        c.wet = Some(id);
                    }
                }
                Matter::Empty | Matter::Layer => {}
            }
        }
        // The ground: all solid.
        if top >= lo {
            c.solid += overlap(lo, top, lo, hi);
            if c.top.is_none() {
                let y = top.min(above);
                c.top = Some((self.block_with(terrain, x, y, z, &mut r.rock), y));
            }
        }
        c
    }

    /// Chunk `cy` of this column with its one-block border.
    pub fn padded_chunk(&self, terrain: &Terrain, cy: i32) -> PaddedChunk {
        let mut blocks = Box::new([AIR; NP * NP * NP]);
        let oy = cy * CHUNK_SIZE;
        for lz in -1..=CHUNK_SIZE {
            for lx in -1..=CHUNK_SIZE {
                let mut rock = None;
                for ly in -1..=CHUNK_SIZE {
                    blocks[PaddedChunk::index(lx, ly, lz)] =
                        self.block_with(terrain, lx, oy + ly, lz, &mut rock);
                }
            }
        }
        PaddedChunk { blocks }
    }
}

/// A block column above its ground, for [`ColumnSet::coarse_chunk`]: runs `(from, to, block)`
/// from the bottom up (water, ice, then each plant block and the snow cover), and the rock
/// data of the column once computed.
#[derive(Clone, Debug)]
struct Runs {
    above: Vec<(i32, i32, BlockId)>,
    rock: Option<RockColumn>,
}

/// Bounded cache of [`ColumnSet`]s (a column with its plants and ore bodies weighs some
/// 100 KB): at most `capacity` columns, the least recently used one dropped first.
#[derive(Debug)]
pub struct ColumnCache {
    capacity: usize,
    tick: u64,
    columns: std::collections::BTreeMap<(i32, i32), (u64, std::sync::Arc<ColumnSet>)>,
}

impl ColumnCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            tick: 0,
            columns: std::collections::BTreeMap::new(),
        }
    }

    /// Column `(cx, cz)` (wrapped), computed if missing.
    pub fn get(&mut self, terrain: &Terrain, cx: i32, cz: i32) -> std::sync::Arc<ColumnSet> {
        let key = (
            cx.rem_euclid(CHUNKS_PER_AXIS),
            cz.rem_euclid(CHUNKS_PER_AXIS),
        );
        self.tick += 1;
        if let Some(e) = self.columns.get_mut(&key) {
            e.0 = self.tick;
            return e.1.clone();
        }
        if self.columns.len() >= self.capacity
            && let Some(old) = self.columns.iter().min_by_key(|e| e.1.0).map(|e| *e.0)
        {
            self.columns.remove(&old);
        }
        let col = std::sync::Arc::new(ColumnSet::new(terrain, key.0, key.1));
        self.columns.insert(key, (self.tick, col.clone()));
        col
    }

    pub fn len(&self) -> usize {
        self.columns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }
}

/// Generated content of a chunk: pure and deterministic.
pub fn generate_chunk(terrain: &Terrain, pos: ChunkPos) -> Chunk {
    ColumnSet::new(terrain, pos.cx, pos.cz)
        .padded_chunk(terrain, pos.cy)
        .inner()
}

/// `generate(pos) ⊕ delta(pos)`: the chunk as players see it.
pub fn chunk_at(terrain: &Terrain, deltas: &impl ChunkDeltas, pos: ChunkPos) -> Chunk {
    let mut c = generate_chunk(terrain, pos);
    deltas.apply(pos, &mut c);
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::NoDeltas;
    use crate::terrain::tests::test_terrain;
    use nascio_core::coords::LocalPos;

    #[test]
    fn column_cache_is_bounded_and_wraps() {
        let t = test_terrain();
        let mut c = ColumnCache::new(3);
        let a = c.get(&t, -1, 5);
        assert!(std::sync::Arc::ptr_eq(
            &a,
            &c.get(&t, CHUNKS_PER_AXIS - 1, 5)
        ));
        for k in 0..5 {
            c.get(&t, k, 0);
            assert!(c.len() <= 3);
        }
        // The oldest column was dropped; a recent one is still shared.
        let b = c.get(&t, 4, 0);
        assert!(std::sync::Arc::ptr_eq(&b, &c.get(&t, 4, 0)));
        assert!(!std::sync::Arc::ptr_eq(&a, &c.get(&t, -1, 5)));
    }

    #[test]
    fn deterministic() {
        let t = test_terrain();
        let col = ColumnSet::new(&t, 17, 3_000);
        for cy in col.chunk_range(2) {
            let p = ChunkPos::new(17, cy, 3_000);
            assert!(generate_chunk(&t, p) == generate_chunk(&t, p));
        }
    }

    /// The border of a chunk equals the matching blocks of its neighbour, across both seams.
    #[test]
    fn borders_agree_across_seams() {
        let t = test_terrain();
        let last = CHUNKS_PER_AXIS - 1;
        for (a, b, axis_x) in [
            ((last, 40), (0, 40), true),
            ((40, last), (40, 0), false),
            ((100, 100), (101, 100), true),
        ] {
            let ca = ColumnSet::new(&t, a.0, a.1);
            let cb = ColumnSet::new(&t, b.0, b.1);
            for cy in ca.chunk_range(1) {
                let pa = ca.padded_chunk(&t, cy);
                let pb = cb.padded_chunk(&t, cy);
                for u in 0..CHUNK_SIZE {
                    for y in 0..CHUNK_SIZE {
                        let (in_b, border_a) = if axis_x {
                            (pb.get(0, y, u), pa.get(CHUNK_SIZE, y, u))
                        } else {
                            (pb.get(u, y, 0), pa.get(u, y, CHUNK_SIZE))
                        };
                        assert_eq!(in_b, border_a, "{a:?}->{b:?} cy {cy} u {u} y {y}");
                    }
                }
            }
        }
    }

    /// The direct production of coarse chunks gives exactly the resampled filled chunks:
    /// land, sea, plants, across the seams, for every cell size.
    #[test]
    fn coarse_chunks_without_filling_match_the_filled_ones() {
        let t = test_terrain();
        let last = CHUNKS_PER_AXIS - 1;
        let mut sites: Vec<(i32, i32)> = vec![(0, 0), (last, 40), (40, last), (last, last)];
        sites.extend(
            (0..CHUNKS_PER_AXIS)
                .step_by(211)
                .map(|k| (k, (k * 7 + 300) % CHUNKS_PER_AXIS)),
        );
        let mut mixed = 0;
        for (cx, cz) in sites {
            let col = ColumnSet::new(&t, cx, cz);
            let range = col.chunk_range(1);
            for cy in *range.start() - 1..=*range.end() + 1 {
                let p = col.padded_chunk(&t, cy);
                for cell in nascio_chunk::lod::COARSE_CELLS {
                    let want = CoarseChunk::from_padded(&p, t.blocks(), cell);
                    assert_eq!(
                        col.coarse_chunk(&t, cy, cell),
                        want,
                        "({cx}, {cz}) chunk {cy}, cells of {cell}"
                    );
                    mixed += usize::from(want.as_uniform().is_none());
                }
            }
        }
        assert!(mixed > 40, "{mixed} mixed chunks");
    }

    #[test]
    fn trivial_chunks_have_no_faces() {
        let t = test_terrain();
        for cx in (0..CHUNKS_PER_AXIS).step_by(131) {
            let col = ColumnSet::new(&t, cx, 2_000);
            for cy in col.chunk_range(3) {
                if !col.may_have_faces(cy) {
                    assert!(
                        crate::mesh::mesh_chunk(
                            &col.padded_chunk(&t, cy),
                            t.blocks(),
                            &crate::ChunkTint::NONE
                        )
                        .is_empty()
                    );
                }
            }
        }
    }

    /// Chunks go down to the Moho: rock above it, magma below, with no visible face in
    /// between (both opaque), and the same Moho on both sides of the seams.
    #[test]
    fn crust_down_to_the_moho_then_magma() {
        let t = test_terrain();
        let ids = t.blocks().ids;
        let last = CHUNKS_PER_AXIS - 1;
        for (cx, cz) in [(0, 0), (last, 900), (1_500, last), (2_000, 1_200)] {
            let col = ColumnSet::new(&t, cx, cz);
            let range = col.crust_chunk_range(2);
            let (mut stone, mut magma) = (false, false);
            for cy in range.clone() {
                let c = generate_chunk(&t, ChunkPos::new(cx, cy, cz));
                for y in 0..32u8 {
                    let wy = cy * CHUNK_SIZE + i32::from(y);
                    let b = c.get(LocalPos { x: 7, y, z: 7 });
                    if wy < col.moho(7, 7) {
                        assert_eq!(b, ids.magma, "({cx},{cz}) y {wy}");
                        magma = true;
                    } else if wy <= col.top(7, 7) - 10 {
                        assert!(
                            t.blocks().is_solid(b) && b != ids.magma,
                            "({cx},{cz}) y {wy}"
                        );
                        stone = true;
                    }
                }
                if !col.may_have_faces(cy) {
                    assert!(
                        crate::mesh::mesh_chunk(
                            &col.padded_chunk(&t, cy),
                            t.blocks(),
                            &crate::ChunkTint::NONE
                        )
                        .is_empty()
                    );
                }
            }
            assert!(stone && magma, "({cx},{cz}) range {range:?}");
            assert!(col.moho(7, 7) <= col.top(7, 7) - t.config().min_crust_m);
            assert!(col.moho(7, 7) < -600);
        }
        // Continuity of the Moho across the x seam.
        let a = ColumnSet::new(&t, last, 300);
        let b = ColumnSet::new(&t, 0, 300);
        assert_eq!(a.moho(CHUNK_SIZE, 5), b.moho(0, 5));
    }

    #[test]
    fn plants_stand_on_the_ground() {
        let t = test_terrain();
        // Every species of the game has its blocks in a new world's registry.
        assert_eq!(
            t.species().len(),
            crate::vegetation::default_species().len()
        );
        let mut n = 0;
        let mut kinds = std::collections::BTreeSet::new();
        for cz in (0..CHUNKS_PER_AXIS).step_by(97) {
            for cx in (0..CHUNKS_PER_AXIS).step_by(89) {
                let (ox, oz) = (cx * CHUNK_SIZE, cz * CHUNK_SIZE);
                let col = ColumnSet::new(&t, cx, cz);
                let plants = t.plants_in(ox, oz, ox + 31, oz + 31);
                assert_eq!(plants, t.plants_in(ox, oz, ox + 31, oz + 31));
                for p in plants {
                    let (lx, lz) = (p.x - ox, p.z - oz);
                    assert_eq!(p.base, col.top(lx, lz) + 1);
                    assert!(col.water_top(lx, lz) <= p.base);
                    let m = &t.species()[usize::from(p.species)];
                    let log = m.block(crate::vegetation::Part::Log);
                    // A thinner trunk than the species' may turn to any corner of its square,
                    // where it starts on that column's ground (the terrain wins over the wood).
                    let w = m.trunk_width;
                    if lx + w > CHUNK_SIZE || lz + w > CHUNK_SIZE {
                        continue; // the square crosses into the next chunk
                    }
                    let foot = (0..w * w).any(|k| {
                        let (x, z) = (lx + k % w, lz + k / w);
                        col.block(&t, x, col.top(x, z).max(p.base - 1) + 1, z) == log
                    });
                    assert!(foot, "{p:?}: no log at the foot");
                    let (lo, hi) = (m.height(0.0), m.height(0.999_999));
                    assert!((lo..=hi).contains(&p.height), "{p:?} not in {lo}..={hi}");
                    kinds.insert(p.species);
                    n += 1;
                }
            }
        }
        assert!(
            n > 20 && kinds.len() >= 2,
            "{n} plants of {} species",
            kinds.len()
        );
    }

    #[test]
    fn simple_column() {
        let t = test_terrain();
        let ids = t.blocks().ids;
        let mut seen = vec![false; t.blocks().len()];
        for cx in (0..CHUNKS_PER_AXIS).step_by(97) {
            let col = ColumnSet::new(&t, cx, 1_000);
            for cy in col.chunk_range(1) {
                let c = generate_chunk(&t, ChunkPos::new(cx, cy, 1_000));
                for y in 0..32u8 {
                    let p = LocalPos { x: 5, y, z: 9 };
                    let wy = cy * CHUNK_SIZE + i32::from(y);
                    let top = col.top(5, 9);
                    let b = c.get(p);
                    seen[usize::from(b)] = true;
                    let plant = t.species().iter().any(|m| {
                        m.block(crate::vegetation::Part::Log) == b || m.crown_block() == b
                    });
                    if wy > top && !plant {
                        assert_eq!(
                            b,
                            if wy < col.water_top(5, 9) {
                                ids.water
                            } else {
                                AIR
                            }
                        );
                    } else if wy < top - 10 {
                        assert!(t.blocks().is_solid(b));
                    }
                }
            }
        }
        assert!(seen[usize::from(ids.grass)], "grass");
        // Beaches and shallow sea floors are sand (deep sea floors are bare sediment).
        let c = t.config();
        let beach = (0..CHUNKS_PER_AXIS)
            .flat_map(|cx| (0..CHUNK_SIZE).map(move |lx| (cx, lx)))
            .find_map(|(cx, lx)| {
                let col = ColumnSet::new(&t, cx, 1_000);
                let top = col.top(lx, 9);
                (top > c.shelf_sand_m && top <= c.beach_high_m).then_some((cx, lx, top))
            })
            .expect("a beach on the test row");
        let (cx, lx, top) = beach;
        let p =
            nascio_core::coords::BlockPos::new(cx * CHUNK_SIZE + lx, top, 1_000 * CHUNK_SIZE + 9);
        assert_eq!(generate_chunk(&t, p.chunk()).get(p.local()), ids.sand);
        assert!(seen[usize::from(ids.water)]);
        let p = ChunkPos::new(5, 0, 5);
        assert!(chunk_at(&t, &NoDeltas, p) == generate_chunk(&t, p));
    }
}
