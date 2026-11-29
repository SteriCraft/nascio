//! Compressed chunk columns, built once and shared by every client.
//!
//! A column is `generate ⊕ delta` for every chunk of its range (the generator's range plus
//! the modified chunks), encoded with the protocol's codec v2 and compressed. Building runs
//! on blocking threads, bounded by a semaphore; concurrent requests for the same column wait
//! for the same build. An edit drops the column from the cache.
//!
//! A far column ([`FarColumn`]) is the same column in cells of 4 or 8 blocks, built from the
//! same chunks (edits included) with their one-block border, and only the chunks that may
//! show a face: the client meshes it without its neighbours. The chunks no edit reaches are
//! resampled straight from the generator's columns ([`ColumnSet::coarse_chunk`]), without
//! filling them. It has its own cache, keyed by
//! the column and the cell size. Its border reads the neighbouring columns: an edit drops the
//! far columns of the edited column and of its eight neighbours.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use nascio_chunk::lod::{COARSE_CELLS, CoarseChunk, CoarseTint};
use nascio_core::consts::CHUNKS_PER_AXIS;
use nascio_core::coords::ChunkPos;
use nascio_protocol::chunk::Column;
use nascio_protocol::far::FarColumn;
use nascio_voxel::chunk::ChunkDeltas;
use nascio_voxel::{ColumnSet, DeltaStore, Terrain};
use tokio::sync::{OnceCell, Semaphore};

/// A compressed column and its version ([`ColumnCache::version`] when it was read).
#[derive(Clone, Debug)]
pub struct Built {
    pub version: u64,
    pub bytes: Arc<[u8]>,
}

type Cell = Arc<OnceCell<Built>>;

/// Statistics of one cache.
#[derive(Debug, Default)]
pub struct CacheStats {
    /// Columns built, and their compressed bytes.
    pub built: AtomicU64,
    pub built_bytes: AtomicU64,
    /// Requests, and those served by a column already built.
    pub requests: AtomicU64,
    pub hits: AtomicU64,
    /// Thread time spent building, µs.
    pub build_us: AtomicU64,
}

/// Cells of a bounded cache: at most `cap` entries (plus an eighth before a trim), the least
/// recently used dropped first.
struct Lru<K> {
    /// Key, cell, last use.
    map: Mutex<BTreeMap<K, (Cell, u64)>>,
    clock: AtomicU64,
    cap: usize,
}

impl<K: Ord + Copy> Lru<K> {
    fn new(cap: usize) -> Self {
        Self {
            map: Mutex::new(BTreeMap::new()),
            clock: AtomicU64::new(0),
            cap: cap.max(16),
        }
    }

    /// The cell of `k`, made if needed.
    fn cell(&self, k: K) -> Cell {
        let now = self.clock.fetch_add(1, Ordering::Relaxed);
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let cell = {
            let e = map.entry(k).or_insert_with(|| (Cell::default(), now));
            e.1 = now;
            e.0.clone()
        };
        if map.len() > self.cap + self.cap / 8 {
            // Drop the least recently used eighth.
            let mut uses: Vec<(u64, K)> = map.iter().map(|(k, e)| (e.1, *k)).collect();
            uses.sort_unstable();
            for (_, k) in uses.into_iter().take(map.len() - self.cap) {
                map.remove(&k);
            }
        }
        cell
    }

    fn remove(&self, keys: impl IntoIterator<Item = K>) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        for k in keys {
            map.remove(&k);
        }
    }
}

pub struct ColumnCache {
    terrain: Arc<Terrain>,
    deltas: Arc<DeltaStore>,
    full: Lru<(i32, i32)>,
    /// Column and cell size.
    far: Lru<(i32, i32, u8)>,
    builders: Arc<Semaphore>,
    /// Full columns (statistics).
    pub stats: CacheStats,
    /// Far columns (statistics).
    pub far_stats: CacheStats,
}

/// Wraps column coordinates on the torus.
pub fn wrap_column(cx: i32, cz: i32) -> (i32, i32) {
    (
        cx.rem_euclid(CHUNKS_PER_AXIS),
        cz.rem_euclid(CHUNKS_PER_AXIS),
    )
}

impl ColumnCache {
    /// A cache of `cap` full columns and `far_cap` far columns, built on `threads` threads.
    pub fn new(
        terrain: Arc<Terrain>,
        deltas: Arc<DeltaStore>,
        cap: usize,
        far_cap: usize,
        threads: usize,
    ) -> Self {
        Self {
            terrain,
            deltas,
            full: Lru::new(cap),
            far: Lru::new(far_cap),
            builders: Arc::new(Semaphore::new(threads.max(1))),
            stats: CacheStats::default(),
            far_stats: CacheStats::default(),
        }
    }

    /// The compressed column `(cx, cz)`, built if needed.
    pub async fn get(self: &Arc<Self>, cx: i32, cz: i32) -> anyhow::Result<Arc<[u8]>> {
        Ok(self.get_built(cx, cz).await?.bytes)
    }

    /// [`get`](Self::get) with the column's version.
    pub async fn get_built(self: &Arc<Self>, cx: i32, cz: i32) -> anyhow::Result<Built> {
        let k = wrap_column(cx, cz);
        let me = self.clone();
        self.serve(self.full.cell(k), &self.stats, move || {
            let c = me.column(k.0, k.1);
            Ok((c.version, c.compress()?))
        })
        .await
    }

    /// The compressed far column `(cx, cz)` in cells of `cell` blocks (one of
    /// [`COARSE_CELLS`]), built if needed.
    pub async fn get_far(
        self: &Arc<Self>,
        cx: i32,
        cz: i32,
        cell: u8,
    ) -> anyhow::Result<Arc<[u8]>> {
        Ok(self.get_far_built(cx, cz, cell).await?.bytes)
    }

    /// [`get_far`](Self::get_far) with the column's version.
    pub async fn get_far_built(
        self: &Arc<Self>,
        cx: i32,
        cz: i32,
        cell: u8,
    ) -> anyhow::Result<Built> {
        anyhow::ensure!(COARSE_CELLS.contains(&cell), "cell of {cell}");
        let (cx, cz) = wrap_column(cx, cz);
        let me = self.clone();
        self.serve(self.far.cell((cx, cz, cell)), &self.far_stats, move || {
            let c = me.far_column(cx, cz, cell);
            Ok((c.version, c.compress()?))
        })
        .await
    }

    /// The bytes of `cell`, built by `build` on a blocking thread if it is empty.
    async fn serve(
        &self,
        cell: Cell,
        stats: &CacheStats,
        build: impl FnOnce() -> anyhow::Result<(u64, Vec<u8>)> + Send + 'static,
    ) -> anyhow::Result<Built> {
        stats.requests.fetch_add(1, Ordering::Relaxed);
        if cell.initialized() {
            stats.hits.fetch_add(1, Ordering::Relaxed);
        }
        let built = cell
            .get_or_try_init(|| async {
                let _permit = self.builders.acquire().await?;
                let start = std::time::Instant::now();
                let (version, bytes) = tokio::task::spawn_blocking(build)
                    .await
                    .context("column builder")??;
                stats.built.fetch_add(1, Ordering::Relaxed);
                stats
                    .built_bytes
                    .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                stats
                    .build_us
                    .fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
                Ok::<_, anyhow::Error>(Built {
                    version,
                    bytes: Arc::from(bytes),
                })
            })
            .await?;
        Ok(built.clone())
    }

    /// Drops a column (it was edited), and the far columns whose border reads it.
    pub fn invalidate(&self, cx: i32, cz: i32) {
        self.full.remove([wrap_column(cx, cz)]);
        self.far.remove((-1..=1).flat_map(|dz| {
            (-1..=1).flat_map(move |dx| {
                let (x, z) = wrap_column(cx + dx, cz + dz);
                COARSE_CELLS.map(|cell| (x, z, cell))
            })
        }));
    }

    /// Builds a column: generation, deltas, codec v2, zstd.
    pub fn build(&self, cx: i32, cz: i32) -> anyhow::Result<Vec<u8>> {
        self.column(cx, cz).compress()
    }

    /// Version of column `(cx, cz)`, full or far: the highest [`DeltaStore::column_lsn`] of
    /// its 3 × 3 columns, whose edits may change its chunk range or its border. Read before
    /// the chunks: an edit missing from them is numbered above. Clients cache columns by it.
    pub fn version(&self, cx: i32, cz: i32) -> u64 {
        (-1..=1)
            .flat_map(|dz| (-1..=1).map(move |dx| (dx, dz)))
            .map(|(dx, dz)| {
                let (x, z) = wrap_column(cx + dx, cz + dz);
                self.deltas.column_lsn(x, z)
            })
            .max()
            .unwrap_or(0)
    }

    /// Column `(cx, cz)` as sent, before encoding: generation and deltas.
    pub fn column(&self, cx: i32, cz: i32) -> Column {
        let version = self.version(cx, cz);
        let col = ColumnSet::new(&self.terrain, cx, cz);
        let range = col.chunk_range(self.terrain.config().underground_chunks);
        let touched = self.deltas.touched_ys(cx, cz);
        let lo = (*range.start()).min(touched.first().copied().unwrap_or(i32::MAX));
        let hi = (*range.end()).max(touched.last().copied().unwrap_or(i32::MIN));
        let chunks = (lo..=hi)
            .map(|cy| {
                let mut c = col.padded_chunk(&self.terrain, cy).inner();
                self.deltas.apply(ChunkPos::new(cx, cy, cz), &mut c);
                c.compact();
                c
            })
            .collect();
        Column {
            cx,
            cz,
            cy_min: lo,
            version,
            chunks,
            tint: {
                let mut t = self.terrain.chunk_tint(cx, cz);
                t.water_depth = col.water_depths();
                t
            },
        }
    }

    /// The far column `(cx, cz)` in cells of `cell` blocks: the chunks that may show a face
    /// (the generator's, and every chunk an edit touched in the column or its neighbours),
    /// with their border and the edits, resampled.
    pub fn far_column(&self, cx: i32, cz: i32, cell: u8) -> FarColumn {
        let (cx, cz) = wrap_column(cx, cz);
        let version = self.version(cx, cz);
        let col = ColumnSet::new(&self.terrain, cx, cz);
        let range = col.chunk_range(self.terrain.config().underground_chunks);
        let touched = self.deltas.touched_ys(cx, cz);
        let shown: std::collections::BTreeSet<i32> = range
            .filter(|&cy| col.may_have_faces(cy))
            .chain(touched.iter().copied())
            .collect();
        let blocks = self.terrain.blocks();
        // The chunks no edit reaches (their border included) are resampled without filling.
        let (edited, plain): (Vec<i32>, Vec<i32>) =
            shown.into_iter().partition(|cy| touched.contains(cy));
        let mut chunks: Vec<(i32, CoarseChunk)> = plain
            .iter()
            .copied()
            .zip(col.coarse_chunks(&self.terrain, plain.iter().copied(), cell))
            .collect();
        chunks.extend(edited.into_iter().map(|cy| {
            let mut p = col.padded_chunk(&self.terrain, cy);
            self.deltas.apply_padded(ChunkPos::new(cx, cy, cz), &mut p);
            (cy, CoarseChunk::from_padded(&p, blocks, cell))
        }));
        chunks.sort_unstable_by_key(|c| c.0);
        let mut tint = self.terrain.chunk_tint(cx, cz);
        tint.water_depth = col.water_depths();
        FarColumn {
            cx,
            cz,
            cell,
            version,
            chunks,
            tint: CoarseTint::new(&tint, cell),
        }
    }

    /// Builds a far column: [`Self::far_column`], compressed.
    pub fn build_far(&self, cx: i32, cz: i32, cell: u8) -> anyhow::Result<Vec<u8>> {
        self.far_column(cx, cz, cell).compress()
    }
}
