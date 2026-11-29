//! Coarse columns of the far ring ([`FarColumn`]): what the server sends beyond the full
//! columns, in cells of 4 or 8 blocks (`nascio_chunk::lod`).
//!
//! A batch, compressed with zstd (level 3) as a whole: `cx`, `cz` (varints), the cell size
//! (one byte), the version (varint); the tint: grass block (varint, 0: none, else id + 1),
//! the four corners' linear RGB (12 `f32`, little-endian), then one water depth byte per cell
//! (`(32 / cell)²`, `x` fastest); the chunk count (varint), then each chunk: its `cy` (the
//! first as a zigzag varint, the next ones as the gap to the previous minus one, varints),
//! then its values as in the chunk codec v2 without the version byte: palette (count, ids),
//! then — unless the palette has one entry — runs `(palette index, length − 1)` over its
//! `(32 / cell + 2)³` values (`CoarseChunk`). A uniform chunk takes 3 to 5 bytes.
//!
//! Only the chunks that may show a face are sent, upwards; the other chunks of the column
//! have no mesh (rock, open water or air). Each chunk carries its own border: the client
//! meshes a far column without its neighbours.
//!
//! The server sends the columns around a player by rings ([`Ring`], in `ServerHello`): full
//! columns near it, then far columns of coarser and coarser cells.

use anyhow::{Context, bail, ensure};
use nascio_chunk::block::BlockId;
use nascio_chunk::lod::{COARSE_CELLS, CoarseChunk, CoarseTint};
use nascio_core::consts::CHUNK_SIZE;
use serde::{Deserialize, Serialize};

use crate::chunk::{MAX_COLUMN_CHUNKS, compress_batch, put_values, read_palette, read_runs};
use crate::varint::{Reader, put, put_i};

/// Cell size of the full columns in a [`Ring`].
pub const FULL: u8 = 1;

/// A ring of the columns sent around a player: the columns up to `until_m` from it (and
/// beyond the previous ring), in cells of `cell` blocks ([`FULL`]: full columns, with their
/// block changes). A column is in a ring when its offset `(dx, dz)` in columns from the
/// player's column has `dx² + dz² ≤ r²`, `r = ⌈until_m / 32⌉`, as for the server's radius.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ring {
    pub until_m: u32,
    pub cell: u8,
}

impl Ring {
    /// Radius in columns.
    pub fn radius(&self) -> i64 {
        i64::from(self.until_m.div_ceil(CHUNK_SIZE as u32))
    }
}

/// Checks a set of rings: at least one, full columns first, then cells of
/// [`COARSE_CELLS`] growing outwards, each ring reaching farther than the previous one.
pub fn check_rings(rings: &[Ring]) -> anyhow::Result<()> {
    ensure!(
        rings.first().is_some_and(|r| r.cell == FULL),
        "the first ring is of full columns (cell 1)"
    );
    for w in rings.windows(2) {
        ensure!(
            COARSE_CELLS.contains(&w[1].cell),
            "cell of {} in a far ring",
            w[1].cell
        );
        ensure!(
            w[1].cell > w[0].cell && w[1].until_m > w[0].until_m,
            "rings grow outwards, in reach and in cell size"
        );
    }
    Ok(())
}

/// The level (cell size) of a column at offset `(dx, dz)` columns: that of the first ring
/// reaching it; `None` beyond the last one.
pub fn level_of(rings: &[Ring], dx: i32, dz: i32) -> Option<u8> {
    let d2 = i64::from(dx) * i64::from(dx) + i64::from(dz) * i64::from(dz);
    rings
        .iter()
        .find(|r| d2 <= r.radius() * r.radius())
        .map(|r| r.cell)
}

/// Whether a column at offset `(dx, dz)` held at level `held` is kept as it is: at its own
/// level, or at a finer one whose ring it left by `margin` columns at most (a player going
/// back and forth across a ring does not get it again each time). A coarser level than its
/// own is not kept: the finer one is sent.
pub fn keeps(rings: &[Ring], held: u8, dx: i32, dz: i32, margin: i64) -> bool {
    let Some(want) = level_of(rings, dx, dz) else {
        return false;
    };
    if held >= want {
        return held == want;
    }
    let d2 = i64::from(dx) * i64::from(dx) + i64::from(dz) * i64::from(dz);
    rings
        .iter()
        .find(|r| r.cell == held)
        .is_some_and(|r| d2 <= (r.radius() + margin).pow(2))
}

/// Most bytes a far batch may expand to (decompression bomb guard). A chunk of cells of 2
/// takes at most about 3 bytes per value (18³ values); far beyond any real column.
pub const MAX_FAR_BYTES: usize = 4 << 20;

/// A coarse column, as sent to the clients.
#[derive(Clone, Debug, PartialEq)]
pub struct FarColumn {
    pub cx: i32,
    pub cz: i32,
    /// Size of the cells, blocks (one of [`COARSE_CELLS`]).
    pub cell: u8,
    /// Number of the last journal record of the column's region when it was read, as for
    /// `Column::version`.
    pub version: u64,
    /// The coarse chunks that may show a face, by `cy` upwards, all of cells of `cell`.
    pub chunks: Vec<(i32, CoarseChunk)>,
    /// Render data, in cells of `cell`.
    pub tint: CoarseTint,
}

impl FarColumn {
    /// Batch: header, tint and chunks, compressed with zstd.
    pub fn compress(&self) -> anyhow::Result<Vec<u8>> {
        compress_batch(&self.raw()?)
    }

    /// The batch before compression (dictionary training, measurements).
    pub fn raw(&self) -> anyhow::Result<Vec<u8>> {
        ensure!(COARSE_CELLS.contains(&self.cell), "cell of {}", self.cell);
        ensure!(
            self.tint.cell == self.cell,
            "tint in cells of {}",
            self.tint.cell
        );
        ensure!(self.chunks.len() <= MAX_COLUMN_CHUNKS, "too many chunks");
        let mut raw = Vec::with_capacity(256);
        put(&mut raw, u64::from(self.cx as u32));
        put(&mut raw, u64::from(self.cz as u32));
        raw.push(self.cell);
        put(&mut raw, self.version);
        put(&mut raw, self.tint.grass.map_or(0, |g| u64::from(g) + 1));
        for c in self.tint.corners.iter().flatten() {
            raw.extend_from_slice(&c.to_le_bytes());
        }
        let n = CoarseTint::side(self.cell);
        ensure!(self.tint.water_depth.len() == n * n, "water depths");
        raw.extend_from_slice(&self.tint.water_depth);
        put(&mut raw, self.chunks.len() as u64);
        let mut last = None;
        for (cy, c) in &self.chunks {
            ensure!(c.cell() == self.cell, "chunk in cells of {}", c.cell());
            match last {
                None => put_i(&mut raw, i64::from(*cy)),
                Some(l) => {
                    ensure!(*cy > l, "chunks out of order");
                    put(&mut raw, (i64::from(*cy) - i64::from(l) - 1) as u64);
                }
            }
            last = Some(*cy);
            match (c.as_uniform(), c.cells()) {
                (Some(id), _) => {
                    put(&mut raw, 1);
                    put(&mut raw, u64::from(id));
                }
                (None, Some(cells)) => put_values(cells, &mut raw),
                (None, None) => unreachable!("a coarse chunk is uniform or has cells"),
            }
        }
        Ok(raw)
    }

    /// Inverse of [`compress`](Self::compress); refuses malformed input, ids above `max_id`
    /// and batches that would expand beyond [`MAX_FAR_BYTES`].
    pub fn decompress(bytes: &[u8], max_id: BlockId) -> anyhow::Result<Self> {
        let raw = zstd::bulk::decompress(bytes, MAX_FAR_BYTES).context("far batch")?;
        let mut r = Reader::new(&raw);
        let cx = r.var_max(u64::from(u32::MAX))? as u32 as i32;
        let cz = r.var_max(u64::from(u32::MAX))? as u32 as i32;
        let cell = r.u8()?;
        ensure!(COARSE_CELLS.contains(&cell), "cell of {cell}");
        let version = r.var()?;
        let grass = match r.var_max(u64::from(max_id) + 1)? {
            0 => None,
            g => Some((g - 1) as BlockId),
        };
        let mut corners = [[0f32; 3]; 4];
        for c in corners.iter_mut().flatten() {
            *c = f32::from_le_bytes(r.take(4)?.try_into()?);
        }
        let side = CoarseTint::side(cell);
        let water_depth = r.take(side * side)?.to_vec();
        let n = r.var_max(MAX_COLUMN_CHUNKS as u64)? as usize;
        let volume = CoarseChunk::volume(cell);
        let mut chunks = Vec::with_capacity(n);
        let mut last: Option<i32> = None;
        for _ in 0..n {
            let cy = match last {
                None => i32::try_from(r.var_i()?)?,
                Some(l) => {
                    let gap = r.var_max(u64::from(u32::MAX))?;
                    i32::try_from(i64::from(l) + 1 + gap as i64).context("chunk cy")?
                }
            };
            last = Some(cy);
            let palette = read_palette(&mut r, max_id, volume)?;
            if palette.len() == 1 {
                chunks.push((cy, CoarseChunk::uniform(cell, palette[0])));
                continue;
            }
            let mut cells = vec![0 as BlockId; volume];
            read_runs(&mut r, &palette, &mut cells)?;
            chunks.push((
                cy,
                CoarseChunk::from_cells(cell, cells).context("coarse chunk")?,
            ));
        }
        if !r.is_empty() {
            bail!("trailing bytes in a far column");
        }
        Ok(Self {
            cx,
            cz,
            cell,
            version,
            chunks,
            tint: CoarseTint {
                cell,
                grass,
                corners,
                water_depth,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rings() -> Vec<Ring> {
        vec![
            Ring {
                until_m: 1_024,
                cell: FULL,
            },
            Ring {
                until_m: 2_048,
                cell: 4,
            },
            Ring {
                until_m: 4_096,
                cell: 8,
            },
        ]
    }

    #[test]
    fn rings_give_each_column_its_level() {
        let r = rings();
        check_rings(&r).unwrap();
        assert_eq!(level_of(&r, 0, 0), Some(FULL));
        assert_eq!(level_of(&r, 32, 0), Some(FULL));
        assert_eq!(level_of(&r, 33, 0), Some(4));
        assert_eq!(level_of(&r, -23, 22), Some(FULL));
        assert_eq!(level_of(&r, -23, 23), Some(4));
        assert_eq!(level_of(&r, 0, -64), Some(4));
        assert_eq!(level_of(&r, 0, -65), Some(8));
        assert_eq!(level_of(&r, 128, 0), Some(8));
        assert_eq!(level_of(&r, 129, 0), None);
        // Hysteresis: a full column is kept two columns past its ring, not a coarse one
        // inside the full ring.
        assert!(keeps(&r, FULL, 34, 0, 2));
        assert!(!keeps(&r, FULL, 35, 0, 2));
        assert!(keeps(&r, 4, 34, 0, 2));
        assert!(!keeps(&r, 4, 30, 0, 2));
        assert!(!keeps(&r, 8, 40, 0, 2));
        assert!(keeps(&r, 4, 66, 0, 2));
        assert!(!keeps(&r, 4, 200, 0, 2));
        for bad in [
            vec![],
            vec![Ring {
                until_m: 512,
                cell: 4,
            }],
            vec![
                r[0],
                Ring {
                    until_m: 512,
                    cell: 4,
                },
            ],
            vec![
                r[0],
                Ring {
                    until_m: 2_048,
                    cell: 3,
                },
            ],
            vec![r[0], r[2], r[1]],
        ] {
            assert!(check_rings(&bad).is_err(), "{bad:?}");
        }
    }
    use nascio_chunk::block::{AIR, Blocks};
    use nascio_chunk::lod::{MeshDetail, mesh_chunk_detail};
    use nascio_chunk::mesh::FoliageMode;
    use nascio_chunk::{ChunkTint, PaddedChunk};
    use nascio_core::consts::CHUNKS_PER_AXIS;
    use proptest::prelude::*;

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

    /// Ground with grass, a sloping shore into a lake of uneven depth, a rough canopy, a
    /// lone trunk and a cliff on the border: every rule of the coarse cells.
    fn landscape(b: &Blocks, shift: i32) -> PaddedChunk {
        let id = |n: &str| b.id(n).unwrap();
        let (stone, grass, water, leaves, log, sand) = (
            id("granite"),
            id("grass"),
            id("water"),
            id("oak_leaves"),
            id("oak_log"),
            id("sand"),
        );
        padded(move |x, y, z| {
            let ground = 8 + (x + shift) / 6 - z / 9;
            if y < ground - 1 {
                stone
            } else if y == ground - 1 {
                if x < 6 { sand } else { grass }
            } else if x < 10 && y < 12 {
                water
            } else if (x, z) == (20, 5) && y < ground + 6 {
                log
            } else if z > 16 && y < ground + 4 + ((x * 7 + z * 3) % 3) && (x + y + z) % 5 != 0 {
                leaves
            } else if x == 32 && y < 30 {
                stone
            } else {
                AIR
            }
        })
    }

    fn tint(b: &Blocks) -> ChunkTint {
        let mut t = ChunkTint::NONE;
        t.grass = b.id("grass");
        t.corners = [
            [0.2, 0.5, 0.1],
            [0.3, 0.6, 0.1],
            [0.1, 0.4, 0.2],
            [0.25, 0.5, 0.15],
        ];
        for (k, d) in t.water_depth.iter_mut().enumerate() {
            let x = k % 32;
            *d = if x < 10 { (10 - x) as u8 } else { 0 };
        }
        t
    }

    #[test]
    fn a_far_column_meshes_exactly_like_its_blocks() {
        let b = Blocks::builtin();
        let t = tint(&b);
        let ps: Vec<PaddedChunk> = (0..3).map(|k| landscape(&b, 7 * k)).collect();
        for cell in [4u8, 8] {
            let col = FarColumn {
                cx: 17,
                cz: 4,
                cell,
                version: 9,
                chunks: ps
                    .iter()
                    .enumerate()
                    .map(|(k, p)| (3 * k as i32 - 1, CoarseChunk::from_padded(p, &b, cell)))
                    .collect(),
                tint: CoarseTint::new(&t, cell),
            };
            let back = FarColumn::decompress(&col.compress().unwrap(), b.len() as BlockId).unwrap();
            assert_eq!(back, col);
            let detail = MeshDetail {
                foliage: FoliageMode::Opaque,
                cell,
            };
            for (p, (_, c)) in ps.iter().zip(&back.chunks) {
                let want = mesh_chunk_detail(p, &b, &t, detail);
                assert!(!want.is_empty(), "cell {cell}: a landscape has faces");
                assert_eq!(c.mesh(&b, &back.tint.tint()), want, "cell {cell}");
            }
        }
    }

    fn far(cell: u8) -> impl Strategy<Value = FarColumn> {
        let volume = CoarseChunk::volume(cell);
        let side = CoarseTint::side(cell);
        let chunk = prop_oneof![
            (0u16..6).prop_map(move |id| CoarseChunk::uniform(cell, id)),
            prop::collection::vec((0u16..6, 1usize..200), 1..30).prop_map(move |runs| {
                let mut v = vec![AIR; volume];
                let mut at = 0;
                for (id, len) in runs.into_iter().cycle() {
                    let end = (at + len).min(volume);
                    v[at..end].fill(id);
                    at = end;
                    if at == volume {
                        break;
                    }
                }
                CoarseChunk::from_cells(cell, v).unwrap()
            }),
        ];
        (
            prop::collection::vec((chunk, 0i32..4), 0..8),
            prop::collection::vec(any::<u8>(), side * side),
            // Around the seam and far below sea level.
            (
                CHUNKS_PER_AXIS - 3..CHUNKS_PER_AXIS,
                0..3,
                -300i32..40,
                any::<u64>(),
            ),
            prop::option::of(0u16..6),
        )
            .prop_map(
                move |(chunks, water_depth, (cx, cz, cy_min, version), grass)| {
                    // Rising `cy`, with gaps of 0 to 3 chunks.
                    let mut cy = cy_min;
                    let chunks = chunks
                        .into_iter()
                        .map(|(c, gap)| {
                            cy += gap;
                            cy += 1;
                            (cy - 1, c)
                        })
                        .collect();
                    FarColumn {
                        cx,
                        cz,
                        cell,
                        version,
                        chunks,
                        tint: CoarseTint {
                            cell,
                            grass,
                            corners: [[0.5, 0.25, 1.0]; 4],
                            water_depth,
                        },
                    }
                },
            )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn far_columns_round_trip(c in prop_oneof![far(4), far(8), far(2), far(16)]) {
            let bytes = c.compress().unwrap();
            prop_assert_eq!(FarColumn::decompress(&bytes, 400).unwrap(), c);
        }
    }

    #[test]
    fn uniform_chunks_take_three_bytes() {
        let raw = |n: usize| {
            let col = FarColumn {
                cx: 0,
                cz: 0,
                cell: 8,
                version: 0,
                chunks: (0..n as i32)
                    .map(|cy| (cy, CoarseChunk::uniform(8, AIR)))
                    .collect(),
                tint: CoarseTint::new(&ChunkTint::NONE, 8),
            };
            zstd::bulk::decompress(&col.compress().unwrap(), MAX_FAR_BYTES)
                .unwrap()
                .len()
        };
        // The first `cy` (0) and each gap (0) take one byte, the palette two.
        assert_eq!(raw(10) - raw(0), 30);
    }

    #[test]
    fn malformed_far_columns_are_refused() {
        let b = Blocks::builtin();
        let col = FarColumn {
            cx: 3,
            cz: 4,
            cell: 4,
            version: 1,
            chunks: vec![(0, CoarseChunk::from_padded(&landscape(&b, 0), &b, 4))],
            tint: CoarseTint::new(&tint(&b), 4),
        };
        let max = b.len() as BlockId;
        let bytes = col.compress().unwrap();
        let raw = zstd::bulk::decompress(&bytes, MAX_FAR_BYTES).unwrap();
        for cut in 0..raw.len() {
            let z = zstd::bulk::compress(&raw[..cut], 3).unwrap();
            assert!(FarColumn::decompress(&z, max).is_err(), "cut {cut}");
        }
        let mut long = raw.clone();
        long.push(0);
        assert!(FarColumn::decompress(&zstd::bulk::compress(&long, 3).unwrap(), max).is_err());
        // An unknown cell size (the byte after cx and cz, one byte each here).
        let mut bad = raw.clone();
        bad[2] = 3;
        assert!(FarColumn::decompress(&zstd::bulk::compress(&bad, 3).unwrap(), max).is_err());
        assert!(
            FarColumn::decompress(&bytes, 2).is_err(),
            "ids above the table"
        );
        assert!(FarColumn::decompress(b"not zstd", max).is_err());
        // Chunks and tint must agree with the column's cell.
        let mut mixed = col.clone();
        mixed.chunks.push((1, CoarseChunk::uniform(8, AIR)));
        assert!(mixed.compress().is_err());
        let mut twice = col.clone();
        twice.chunks.push((0, CoarseChunk::uniform(4, AIR)));
        assert!(twice.compress().is_err(), "the same cy twice");
        let mut tinted = col;
        tinted.tint = CoarseTint::new(&ChunkTint::NONE, 8);
        assert!(tinted.compress().is_err());
    }
}
