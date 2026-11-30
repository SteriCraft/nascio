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
//! filling them. Its border reads the neighbouring columns: an edit drops the columns of the
//! edited column and of its eight neighbours, full and far.
//!
//! Full and far columns share one memory cache, keyed by the column and the cell size
//! ([`FULL`] for a full column), sized in bytes after the number of players
//! ([`MemoryCap`]), the least recently used dropped first. Behind it, a disk cache
//! ([`ColumnStore`], packs of 25 × 25 columns) keeps every column built with its version: a
//! column whose version did not change is read from there instead of generated again, after
//! a restart too.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use nascio_chunk::lod::{COARSE_CELLS, CoarseChunk, CoarseTint};
use nascio_core::consts::CHUNKS_PER_AXIS;
use nascio_core::coords::ChunkPos;
use nascio_protocol::chunk::Column;
use nascio_protocol::far::{FULL, FarColumn};
use nascio_protocol::store::ColumnStore;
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

/// Column and cell size ([`FULL`] for a full column).
type Key = (i32, i32, u8);

/// Statistics of one kind of column.
#[derive(Debug, Default)]
pub struct CacheStats {
    /// Columns built, and their compressed bytes.
    pub built: AtomicU64,
    pub built_bytes: AtomicU64,
    /// Requests, and those served by a column already in memory.
    pub requests: AtomicU64,
    pub hits: AtomicU64,
    /// Columns read from the disk cache instead of built.
    pub disk_hits: AtomicU64,
    /// Thread time spent building (or reading from the disk), µs.
    pub build_us: AtomicU64,
}

/// Size of the memory cache: `per_player` bytes for each player online, within `min` and
/// `max`.
#[derive(Clone, Copy, Debug)]
pub struct MemoryCap {
    pub min: u64,
    pub per_player: u64,
    pub max: u64,
}

impl MemoryCap {
    pub fn bytes(&self, players: u32) -> u64 {
        (u64::from(players) * self.per_player).clamp(self.min, self.max.max(self.min))
    }
}

#[derive(Default)]
struct Entries {
    /// Cell, last use, bytes (0 until built).
    map: BTreeMap<Key, (Cell, u64, u64)>,
    bytes: u64,
}

/// Cells of a cache bounded in bytes: beyond its cap, the least recently used go until it
/// holds seven eighths of it.
struct Lru {
    entries: Mutex<Entries>,
    clock: AtomicU64,
    cap: AtomicU64,
}

impl Lru {
    fn new(cap: u64) -> Self {
        Self {
            entries: Mutex::new(Entries::default()),
            clock: AtomicU64::new(0),
            cap: AtomicU64::new(cap),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Entries> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The cell of `k`, made if needed.
    fn cell(&self, k: Key) -> Cell {
        let now = self.clock.fetch_add(1, Ordering::Relaxed);
        let mut g = self.lock();
        let e = g.map.entry(k).or_insert_with(|| (Cell::default(), now, 0));
        e.1 = now;
        e.0.clone()
    }

    /// `cell` of `k` holds `n` bytes now (if it is still the cache's).
    fn filled(&self, k: Key, cell: &Cell, n: u64) {
        let mut g = self.lock();
        let Some(e) = g.map.get_mut(&k) else { return };
        if !Arc::ptr_eq(&e.0, cell) || e.2 != 0 {
            return;
        }
        e.2 = n;
        g.bytes += n;
        let cap = self.cap.load(Ordering::Relaxed);
        if g.bytes > cap {
            Self::trim(&mut g, cap / 8 * 7);
        }
    }

    /// Drops the least recently used built cells until `to` bytes at most.
    fn trim(g: &mut Entries, to: u64) {
        let mut uses: Vec<(u64, Key)> = g
            .map
            .iter()
            .filter(|e| e.1.2 > 0)
            .map(|(k, e)| (e.1, *k))
            .collect();
        uses.sort_unstable();
        for (_, k) in uses {
            if g.bytes <= to {
                break;
            }
            if let Some(e) = g.map.remove(&k) {
                g.bytes -= e.2;
            }
        }
    }

    fn set_cap(&self, cap: u64) {
        self.cap.store(cap, Ordering::Relaxed);
        let mut g = self.lock();
        if g.bytes > cap {
            Self::trim(&mut g, cap / 8 * 7);
        }
    }

    fn remove(&self, keys: impl IntoIterator<Item = Key>) {
        let mut g = self.lock();
        for k in keys {
            if let Some(e) = g.map.remove(&k) {
                g.bytes -= e.2;
            }
        }
    }
}

pub struct ColumnCache {
    terrain: Arc<Terrain>,
    deltas: Arc<DeltaStore>,
    memory: Lru,
    cap: MemoryCap,
    /// `None` without a disk cache, or once closed ([`Self::close_disk`]).
    disk: Mutex<Option<ColumnStore>>,
    builders: Arc<Semaphore>,
    threads: usize,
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
    /// A cache sized by `cap` (no player yet), over the disk cache `disk` if any, built on
    /// `threads` threads.
    pub fn new(
        terrain: Arc<Terrain>,
        deltas: Arc<DeltaStore>,
        cap: MemoryCap,
        disk: Option<ColumnStore>,
        threads: usize,
    ) -> Self {
        Self {
            terrain,
            deltas,
            memory: Lru::new(cap.bytes(0)),
            cap,
            disk: Mutex::new(disk),
            builders: Arc::new(Semaphore::new(threads.max(1))),
            threads: threads.max(1),
            stats: CacheStats::default(),
            far_stats: CacheStats::default(),
        }
    }

    /// Sizes the memory cache for `players` players online.
    pub fn set_players(&self, players: u32) {
        self.memory.set_cap(self.cap.bytes(players));
    }

    /// Bytes of the columns in memory, and the memory cache's cap.
    pub fn memory_bytes(&self) -> (u64, u64) {
        (
            self.memory.lock().bytes,
            self.memory.cap.load(Ordering::Relaxed),
        )
    }

    /// Bytes and packs of the disk cache (none without one).
    pub fn disk_bytes(&self) -> Option<(u64, usize)> {
        let d = self.disk();
        let d = d.as_ref()?;
        Some((d.bytes(), d.packs()))
    }

    fn disk(&self) -> std::sync::MutexGuard<'_, Option<ColumnStore>> {
        self.disk.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Closes the disk cache (the server stops): its folder is free for another server.
    pub fn close_disk(&self) {
        self.disk().take();
    }

    /// Whether every builder is free (nothing asked by a player is being built).
    pub fn idle(&self) -> bool {
        self.builders.available_permits() == self.threads
    }

    /// Whether column `(cx, cz)` in cells of `cell` is in memory, built.
    pub fn in_memory(&self, cx: i32, cz: i32, cell: u8) -> bool {
        let (cx, cz) = wrap_column(cx, cz);
        self.memory
            .lock()
            .map
            .get(&(cx, cz, cell))
            .is_some_and(|e| e.2 > 0)
    }

    /// The compressed column `(cx, cz)`, built if needed.
    pub async fn get(self: &Arc<Self>, cx: i32, cz: i32) -> anyhow::Result<Arc<[u8]>> {
        Ok(self.get_built(cx, cz).await?.bytes)
    }

    /// [`get`](Self::get) with the column's version.
    pub async fn get_built(self: &Arc<Self>, cx: i32, cz: i32) -> anyhow::Result<Built> {
        self.serve(cx, cz, FULL).await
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
        self.serve(cx, cz, cell).await
    }

    /// The column `(cx, cz)` in cells of `cell`: from memory, else from the disk at its
    /// current version, else built on a blocking thread (and written to the disk).
    async fn serve(self: &Arc<Self>, cx: i32, cz: i32, cell: u8) -> anyhow::Result<Built> {
        let (cx, cz) = wrap_column(cx, cz);
        let k = (cx, cz, cell);
        let stats = if cell == FULL {
            &self.stats
        } else {
            &self.far_stats
        };
        stats.requests.fetch_add(1, Ordering::Relaxed);
        let slot = self.memory.cell(k);
        if slot.initialized() {
            stats.hits.fetch_add(1, Ordering::Relaxed);
        }
        let built = slot
            .get_or_try_init(|| async {
                let _permit = self.builders.acquire().await?;
                let start = std::time::Instant::now();
                let me = self.clone();
                let (version, bytes, from_disk) =
                    tokio::task::spawn_blocking(move || me.produce(cx, cz, cell))
                        .await
                        .context("column builder")??;
                if from_disk {
                    stats.disk_hits.fetch_add(1, Ordering::Relaxed);
                } else {
                    stats.built.fetch_add(1, Ordering::Relaxed);
                    stats
                        .built_bytes
                        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                }
                stats
                    .build_us
                    .fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
                Ok::<_, anyhow::Error>(Built {
                    version,
                    bytes: Arc::from(bytes),
                })
            })
            .await?
            .clone();
        self.memory.filled(k, &slot, built.bytes.len() as u64);
        Ok(built)
    }

    /// Builds column `(cx, cz)` in cells of `cell` into the disk cache only, if it is not
    /// there at its current version (column built ahead: [`crate::prefetch`]). Whether it
    /// was built; never without a disk cache.
    pub async fn warm(self: &Arc<Self>, cx: i32, cz: i32, cell: u8) -> anyhow::Result<bool> {
        if self.disk().is_none() {
            return Ok(false);
        }
        let _permit = self.builders.acquire().await?;
        let me = self.clone();
        let start = std::time::Instant::now();
        let built = tokio::task::spawn_blocking(move || {
            let held = {
                let v = me.version(cx, cz);
                me.disk().as_mut().is_none_or(|d| d.has(cx, cz, cell, v))
            };
            if held {
                return Ok::<_, anyhow::Error>(false);
            }
            me.produce(cx, cz, cell).map(|r| !r.2)
        })
        .await
        .context("column builder")??;
        if built {
            let stats = if cell == FULL {
                &self.stats
            } else {
                &self.far_stats
            };
            stats.built.fetch_add(1, Ordering::Relaxed);
            stats
                .build_us
                .fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        Ok(built)
    }

    /// The column from the disk cache at its current version, or built: version, bytes, and
    /// whether it came from the disk. A column built is written to the disk only if its
    /// version did not change while it was read (an edit in between would be in its chunks
    /// under the older version).
    fn produce(&self, cx: i32, cz: i32, cell: u8) -> anyhow::Result<(u64, Vec<u8>, bool)> {
        if let Some(d) = self.disk().as_mut() {
            let v = self.version(cx, cz);
            if let Some(bytes) = d.get(cx, cz, cell, v) {
                return Ok((v, bytes, true));
            }
        }
        let (version, bytes) = if cell == FULL {
            let c = self.column(cx, cz);
            (c.version, c.compress()?)
        } else {
            let c = self.far_column(cx, cz, cell);
            (c.version, c.compress()?)
        };
        if self.version(cx, cz) == version
            && let Some(d) = self.disk().as_mut()
            && let Err(e) = d.put(cx, cz, cell, version, &bytes)
        {
            crate::say_err!("column cache on disk: {e:#}");
        }
        Ok((version, bytes, false))
    }

    /// Drops the columns whose chunks or border an edit of column `(cx, cz)` may change: the
    /// column and its eight neighbours, full and far.
    pub fn invalidate(&self, cx: i32, cz: i32) {
        self.memory.remove((-1..=1).flat_map(|dz| {
            (-1..=1).flat_map(move |dx| {
                let (x, z) = wrap_column(cx + dx, cz + dz);
                std::iter::once(FULL)
                    .chain(COARSE_CELLS)
                    .map(move |cell| (x, z, cell))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(lru: &Lru, k: Key, n: u64) -> Cell {
        let c = lru.cell(k);
        c.set(Built {
            version: 0,
            bytes: Arc::from(vec![0u8; n as usize]),
        })
        .unwrap();
        lru.filled(k, &c, n);
        c
    }

    #[test]
    fn the_memory_cache_holds_its_bytes_least_recently_used_first() {
        let lru = Lru::new(800);
        for x in 0..8 {
            fill(&lru, (x, 0, FULL), 100);
        }
        assert_eq!(lru.lock().bytes, 800);
        // Column 0 used again; a ninth goes beyond the cap: down to 700 bytes, the oldest
        // (1 and 2) gone.
        lru.cell((0, 0, FULL));
        fill(&lru, (8, 0, 4), 100);
        let g = lru.lock();
        assert_eq!(g.bytes, 700);
        assert!(g.map.contains_key(&(0, 0, FULL)) && g.map.contains_key(&(8, 0, 4)));
        assert!(!g.map.contains_key(&(1, 0, FULL)) && !g.map.contains_key(&(2, 0, FULL)));
        drop(g);
        // Removed and resized.
        lru.remove([(0, 0, FULL)]);
        assert_eq!(lru.lock().bytes, 600);
        lru.set_cap(320);
        assert!(lru.lock().bytes <= 280);
    }

    #[test]
    fn the_cap_follows_the_players() {
        let cap = MemoryCap {
            min: 256,
            per_player: 32,
            max: 1024,
        };
        assert_eq!(cap.bytes(0), 256);
        assert_eq!(cap.bytes(10), 320);
        assert_eq!(cap.bytes(1_000), 1024);
    }
}
