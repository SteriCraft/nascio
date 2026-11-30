//! Disk cache of compressed columns: the client's (the columns received,
//! `ServerHello::column_cache`, spec §8.3) and the server's (the columns built).
//!
//! Columns are kept as they were sent (compressed batches), full or far, keyed by their
//! position and cell size, with their version. They are grouped in **packs** of
//! [`PACK`] × [`PACK`] columns (800 m): one file `p<px>_<pz>.bin` each, to which every column
//! received is appended; a pack's index is rebuilt by reading the file the first time the
//! pack is used. A pack holding more replaced copies than live ones is rewritten. Beyond
//! the size cap, whole packs are deleted ([`Evict`]): the farthest from the last column
//! written (a client), or the least recently used (a server).
//!
//! A record: column x and z (`u16`), cell size (`u8`), zero (`u8`), version (`u64`), length
//! (`u32`), FNV-1a checksum of the bytes (`u32`), all little-endian, then the bytes. A record
//! cut short (the program stopped while writing) ends the pack: the file is cut there.
//!
//! One program at a time uses a folder (a lock on its file `lock`): a second client started
//! from the same place goes without.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::messages::CachedColumn;
use anyhow::{Context, ensure};
use nascio_core::consts::CHUNKS_PER_AXIS;

/// Side of a pack, in columns (it divides [`CHUNKS_PER_AXIS`]: packs tile the torus).
pub const PACK: i32 = 25;
const _: () = assert!(CHUNKS_PER_AXIS % PACK == 0);

const MAGIC: &[u8; 8] = b"NSCCOLS1";
const HEAD: usize = 22;
/// Largest record kept, bytes (a column batch is far smaller).
const MAX_RECORD: u32 = 16 << 20;
/// Replaced bytes a pack may hold before it is rewritten (when they also outweigh the live
/// ones).
const GARBAGE_FLOOR: u64 = 256 << 10;
/// Packs open at once at most (file handles and indexes); the least recently used closes.
const MAX_OPEN: usize = 256;

/// Which packs go first beyond the size cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evict {
    /// The farthest from the last column written (a client: around the player).
    Farthest,
    /// The least recently read or written (a server: every player's places), the last use
    /// of the packs on the disk at opening being their file's modification time.
    LeastRecent,
}

/// The pack of a column.
pub fn pack_of(cx: i32, cz: i32) -> (i32, i32) {
    (
        cx.rem_euclid(CHUNKS_PER_AXIS) / PACK,
        cz.rem_euclid(CHUNKS_PER_AXIS) / PACK,
    )
}

/// The packs that hold a column within `radius` columns of `(cx, cz)`, on the torus.
pub fn packs_around(cx: i32, cz: i32, radius: i32) -> Vec<(i32, i32)> {
    let n = CHUNKS_PER_AXIS / PACK;
    let span = |c: i32| {
        let lo = (c - radius).div_euclid(PACK);
        let hi = (c + radius).div_euclid(PACK);
        // Each pack once, even when the radius spans the torus.
        let count = (hi - lo + 1).min(n);
        (lo..lo + count).map(move |p| p.rem_euclid(n))
    };
    let xs: Vec<i32> = span(cx).collect();
    span(cz)
        .flat_map(|pz| xs.iter().map(move |&px| (px, pz)))
        .collect()
}

fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5u32, |h, &b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    version: u64,
    /// Offset of the bytes (after the record's head).
    offset: u64,
    len: u32,
    sum: u32,
}

#[derive(Debug)]
struct Pack {
    file: File,
    /// Length of the file.
    len: u64,
    /// Bytes of the live records, heads included.
    live: u64,
    /// `(cx, cz, cell)`.
    index: BTreeMap<(i32, i32, u8), Entry>,
}

/// The disk cache of one server's columns (a folder of packs).
#[derive(Debug)]
pub struct ColumnStore {
    dir: PathBuf,
    cap: u64,
    evict: Evict,
    /// Every pack on the disk and the length of its file, and their sum.
    sizes: BTreeMap<(i32, i32), u64>,
    total: u64,
    /// Last use of every pack on the disk (a growing counter).
    used: BTreeMap<(i32, i32), u64>,
    tick: u64,
    open: BTreeMap<(i32, i32), Pack>,
    /// Holds the folder's lock while open.
    _lock: File,
}

impl ColumnStore {
    /// The cache of folder `dir` (created if missing), at most `cap` bytes.
    pub fn open(dir: &Path, cap: u64, evict: Evict) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))?;
        lock.try_lock()
            .map_err(|e| anyhow::anyhow!("{}: in use by another client ({e})", dir.display()))?;
        let mut sizes = BTreeMap::new();
        let mut ages = Vec::new();
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let name = e.file_name();
            if let Some(k) = name.to_str().and_then(parse_name) {
                let meta = e.metadata()?;
                sizes.insert(k, meta.len());
                ages.push((meta.modified().ok(), k));
            }
        }
        ages.sort();
        let used: BTreeMap<(i32, i32), u64> = ages
            .iter()
            .enumerate()
            .map(|(i, &(_, k))| (k, i as u64))
            .collect();
        Ok(Self {
            dir: dir.to_owned(),
            cap,
            evict,
            total: sizes.values().sum(),
            sizes,
            tick: used.len() as u64,
            used,
            open: BTreeMap::new(),
            _lock: lock,
        })
    }

    /// Bytes of every pack on the disk.
    pub fn bytes(&self) -> u64 {
        self.total
    }

    /// Packs on the disk.
    pub fn packs(&self) -> usize {
        self.sizes.len()
    }

    fn set_size(&mut self, k: (i32, i32), len: u64) {
        let old = self.sizes.insert(k, len).unwrap_or(0);
        self.total = self.total + len - old;
    }

    fn path(&self, k: (i32, i32)) -> PathBuf {
        self.dir.join(format!("p{}_{}.bin", k.0, k.1))
    }

    /// The pack `k`, read (or created) if needed.
    fn pack(&mut self, k: (i32, i32)) -> anyhow::Result<&mut Pack> {
        self.tick += 1;
        self.used.insert(k, self.tick);
        if !self.open.contains_key(&k) {
            if self.open.len() >= MAX_OPEN {
                let oldest = self
                    .open
                    .keys()
                    .min_by_key(|o| self.used.get(o).copied().unwrap_or(0))
                    .copied();
                if let Some(o) = oldest {
                    self.open.remove(&o);
                }
            }
            let path = self.path(k);
            let pack = read_pack(&path)
                .or_else(|_| new_pack(&path))
                .with_context(|| format!("opening {}", path.display()))?;
            self.set_size(k, pack.len);
            self.open.insert(k, pack);
        }
        Ok(self.open.get_mut(&k).expect("pack open"))
    }

    /// The columns held in pack `k` (none if it cannot be read).
    pub fn held(&mut self, k: (i32, i32)) -> Vec<CachedColumn> {
        if !self.sizes.contains_key(&k) {
            return Vec::new();
        }
        match self.pack(k) {
            Ok(p) => p
                .index
                .iter()
                .map(|(&(cx, cz, cell), e)| CachedColumn {
                    column: [cx, cz],
                    cell,
                    version: e.version,
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// The bytes of column `(cx, cz)` in cells of `cell` at `version`, if held and intact.
    pub fn get(&mut self, cx: i32, cz: i32, cell: u8, version: u64) -> Option<Vec<u8>> {
        let (cx, cz) = (
            cx.rem_euclid(CHUNKS_PER_AXIS),
            cz.rem_euclid(CHUNKS_PER_AXIS),
        );
        let k = pack_of(cx, cz);
        if !self.sizes.contains_key(&k) {
            return None;
        }
        let p = self.pack(k).ok()?;
        let e = *p.index.get(&(cx, cz, cell))?;
        if e.version != version {
            return None;
        }
        let mut bytes = vec![0u8; e.len as usize];
        p.file.seek(SeekFrom::Start(e.offset)).ok()?;
        p.file.read_exact(&mut bytes).ok()?;
        if fnv1a(&bytes) != e.sum {
            p.index.remove(&(cx, cz, cell));
            return None;
        }
        Some(bytes)
    }

    /// Whether column `(cx, cz)` in cells of `cell` is held at `version` (without reading
    /// it).
    pub fn has(&mut self, cx: i32, cz: i32, cell: u8, version: u64) -> bool {
        let (cx, cz) = (
            cx.rem_euclid(CHUNKS_PER_AXIS),
            cz.rem_euclid(CHUNKS_PER_AXIS),
        );
        let k = pack_of(cx, cz);
        if !self.sizes.contains_key(&k) {
            return false;
        }
        self.pack(k)
            .ok()
            .and_then(|p| p.index.get(&(cx, cz, cell)).map(|e| e.version == version))
            .unwrap_or(false)
    }

    /// Keeps column `(cx, cz)` in cells of `cell` at `version` (it replaces the copy held),
    /// then rewrites the pack or drops far packs if needed.
    pub fn put(
        &mut self,
        cx: i32,
        cz: i32,
        cell: u8,
        version: u64,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        ensure!(
            bytes.len() <= MAX_RECORD as usize,
            "column of {} bytes",
            bytes.len()
        );
        let (cx, cz) = (
            cx.rem_euclid(CHUNKS_PER_AXIS),
            cz.rem_euclid(CHUNKS_PER_AXIS),
        );
        let k = pack_of(cx, cz);
        let p = self.pack(k)?;
        let mut rec = Vec::with_capacity(HEAD + bytes.len());
        rec.extend_from_slice(&(cx as u16).to_le_bytes());
        rec.extend_from_slice(&(cz as u16).to_le_bytes());
        rec.push(cell);
        rec.push(0);
        rec.extend_from_slice(&version.to_le_bytes());
        rec.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        let sum = fnv1a(bytes);
        rec.extend_from_slice(&sum.to_le_bytes());
        rec.extend_from_slice(bytes);
        p.file.seek(SeekFrom::Start(p.len))?;
        p.file.write_all(&rec)?;
        let e = Entry {
            version,
            offset: p.len + HEAD as u64,
            len: bytes.len() as u32,
            sum,
        };
        p.len += rec.len() as u64;
        p.live += rec.len() as u64;
        if let Some(old) = p.index.insert((cx, cz, cell), e) {
            p.live -= HEAD as u64 + u64::from(old.len);
        }
        let garbage = p.len - MAGIC.len() as u64 - p.live;
        let (len, rewrite) = (p.len, garbage > GARBAGE_FLOOR && garbage > p.live);
        self.set_size(k, len);
        if rewrite {
            self.rewrite(k)?;
        }
        if self.bytes() > self.cap {
            self.evict(k);
        }
        Ok(())
    }

    /// Rewrites pack `k` with its live records only.
    fn rewrite(&mut self, k: (i32, i32)) -> anyhow::Result<()> {
        let path = self.path(k);
        let tmp = path.with_extension("tmp");
        let Some(mut old) = self.open.remove(&k) else {
            return Ok(());
        };
        let mut out = Vec::with_capacity(old.live as usize + MAGIC.len());
        out.extend_from_slice(MAGIC);
        let mut index = BTreeMap::new();
        for (&(cx, cz, cell), e) in &old.index {
            let mut bytes = vec![0u8; e.len as usize];
            old.file.seek(SeekFrom::Start(e.offset))?;
            old.file.read_exact(&mut bytes)?;
            out.extend_from_slice(&(cx as u16).to_le_bytes());
            out.extend_from_slice(&(cz as u16).to_le_bytes());
            out.push(cell);
            out.push(0);
            out.extend_from_slice(&e.version.to_le_bytes());
            out.extend_from_slice(&e.len.to_le_bytes());
            out.extend_from_slice(&e.sum.to_le_bytes());
            let offset = out.len() as u64;
            out.extend_from_slice(&bytes);
            index.insert((cx, cz, cell), Entry { offset, ..*e });
        }
        drop(old);
        std::fs::write(&tmp, &out)?;
        std::fs::rename(&tmp, &path)?;
        let file = OpenOptions::new().read(true).write(true).open(&path)?;
        let len = out.len() as u64;
        self.set_size(k, len);
        self.open.insert(
            k,
            Pack {
                file,
                len,
                live: len - MAGIC.len() as u64,
                index,
            },
        );
        Ok(())
    }

    /// Deletes packs until the cache fits its cap, by [`Evict`] (never `near`, the pack
    /// just written).
    fn evict(&mut self, near: (i32, i32)) {
        let n = CHUNKS_PER_AXIS / PACK;
        let far = |k: &(i32, i32)| {
            let d = |a: i32, b: i32| {
                let d = (b - a).rem_euclid(n);
                i64::from(d.min(n - d))
            };
            d(near.0, k.0).pow(2) + d(near.1, k.1).pow(2)
        };
        let mut order: Vec<(i32, i32)> =
            self.sizes.keys().copied().filter(|&k| k != near).collect();
        match self.evict {
            Evict::Farthest => order.sort_by_key(|k| std::cmp::Reverse(far(k))),
            Evict::LeastRecent => {
                order.sort_by_key(|k| self.used.get(k).copied().unwrap_or(0));
            }
        }
        for k in order {
            if self.bytes() <= self.cap {
                break;
            }
            self.open.remove(&k);
            let _ = std::fs::remove_file(self.path(k));
            self.total -= self.sizes.remove(&k).unwrap_or(0);
            self.used.remove(&k);
        }
    }
}

/// Pack of a file name `p<px>_<pz>.bin`.
fn parse_name(name: &str) -> Option<(i32, i32)> {
    let (x, z) = name
        .strip_prefix('p')?
        .strip_suffix(".bin")?
        .split_once('_')?;
    let n = CHUNKS_PER_AXIS / PACK;
    let (x, z) = (x.parse().ok()?, z.parse().ok()?);
    ((0..n).contains(&x) && (0..n).contains(&z)).then_some((x, z))
}

fn new_pack(path: &Path) -> anyhow::Result<Pack> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    file.write_all(MAGIC)?;
    Ok(Pack {
        file,
        len: MAGIC.len() as u64,
        live: 0,
        index: BTreeMap::new(),
    })
}

/// Reads a pack's index; a record cut short ends it (the file is cut there).
fn read_pack(path: &Path) -> anyhow::Result<Pack> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let mut all = Vec::new();
    file.read_to_end(&mut all)?;
    ensure!(all.starts_with(MAGIC), "not a column pack");
    let mut index: BTreeMap<(i32, i32, u8), Entry> = BTreeMap::new();
    let mut live = 0u64;
    let mut at = MAGIC.len();
    while all.len() - at >= HEAD {
        let h = &all[at..at + HEAD];
        let cx = i32::from(u16::from_le_bytes([h[0], h[1]]));
        let cz = i32::from(u16::from_le_bytes([h[2], h[3]]));
        let cell = h[4];
        let version = u64::from_le_bytes(h[6..14].try_into().expect("8 bytes"));
        let len = u32::from_le_bytes(h[14..18].try_into().expect("4 bytes"));
        let sum = u32::from_le_bytes(h[18..22].try_into().expect("4 bytes"));
        if len > MAX_RECORD || (all.len() - at - HEAD) < len as usize {
            break;
        }
        let e = Entry {
            version,
            offset: (at + HEAD) as u64,
            len,
            sum,
        };
        live += (HEAD + len as usize) as u64;
        if let Some(old) = index.insert((cx, cz, cell), e) {
            live -= HEAD as u64 + u64::from(old.len);
        }
        at += HEAD + len as usize;
    }
    if at < all.len() {
        file.set_len(at as u64)?;
    }
    Ok(Pack {
        file,
        len: at as u64,
        live,
        index,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nascio-disk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn columns_come_back_by_position_cell_and_version() {
        let d = dir("get");
        let mut s = ColumnStore::open(&d, u64::MAX, Evict::Farthest).unwrap();
        s.put(3, 4, 1, 7, b"full").unwrap();
        s.put(3, 4, 4, 9, b"far").unwrap();
        // Across the seam, wrapped.
        s.put(-1, 0, 1, 0, b"seam").unwrap();
        assert_eq!(s.get(3, 4, 1, 7).as_deref(), Some(&b"full"[..]));
        assert_eq!(s.get(3, 4, 4, 9).as_deref(), Some(&b"far"[..]));
        assert_eq!(s.get(3, 4, 1, 8), None);
        assert_eq!(
            s.get(CHUNKS_PER_AXIS - 1, 0, 1, 0).as_deref(),
            Some(&b"seam"[..])
        );
        // A newer copy replaces the older.
        s.put(3, 4, 1, 8, b"newer").unwrap();
        assert_eq!(s.get(3, 4, 1, 7), None);
        drop(s);
        let mut s = ColumnStore::open(&d, u64::MAX, Evict::Farthest).unwrap();
        assert_eq!(s.get(3, 4, 1, 8).as_deref(), Some(&b"newer"[..]));
        let mut held = s.held((0, 0));
        held.sort_by_key(|c| (c.column, c.cell));
        assert_eq!(
            held,
            vec![
                CachedColumn {
                    column: [3, 4],
                    cell: 1,
                    version: 8
                },
                CachedColumn {
                    column: [3, 4],
                    cell: 4,
                    version: 9
                },
            ]
        );
        assert_eq!(s.held((CHUNKS_PER_AXIS / PACK - 1, 0)).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_record_cut_short_or_damaged_is_dropped() {
        let d = dir("torn");
        let mut s = ColumnStore::open(&d, u64::MAX, Evict::Farthest).unwrap();
        s.put(0, 0, 1, 1, b"first").unwrap();
        s.put(1, 0, 1, 1, b"second").unwrap();
        drop(s);
        let path = d.join("p0_0.bin");
        let mut all = std::fs::read(&path).unwrap();
        // The second record loses its last byte; the first one gets a flipped byte.
        all.pop();
        let first = MAGIC.len() + HEAD;
        all[first] ^= 1;
        std::fs::write(&path, &all).unwrap();
        let mut s = ColumnStore::open(&d, u64::MAX, Evict::Farthest).unwrap();
        assert_eq!(s.get(1, 0, 1, 1), None);
        assert_eq!(s.get(0, 0, 1, 1), None);
        // Writing goes on after the cut.
        s.put(1, 0, 1, 2, b"again").unwrap();
        drop(s);
        let mut s = ColumnStore::open(&d, u64::MAX, Evict::Farthest).unwrap();
        assert_eq!(s.get(1, 0, 1, 2).as_deref(), Some(&b"again"[..]));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn replaced_copies_are_rewritten_away() {
        let d = dir("rewrite");
        let mut s = ColumnStore::open(&d, u64::MAX, Evict::Farthest).unwrap();
        let big = vec![7u8; 64 << 10];
        for v in 0..20 {
            s.put(2, 2, 1, v, &big).unwrap();
            s.put(3, 2, 4, 100, b"kept").unwrap();
        }
        // Never more than about twice the live bytes, plus the floor.
        assert!(
            s.bytes() < 2 * (64 << 10) + GARBAGE_FLOOR + 4096,
            "{}",
            s.bytes()
        );
        assert_eq!(s.get(2, 2, 1, 19).as_deref(), Some(&big[..]));
        assert_eq!(s.get(3, 2, 4, 100).as_deref(), Some(&b"kept"[..]));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_farthest_packs_go_beyond_the_cap() {
        let d = dir("evict");
        let mut s = ColumnStore::open(&d, 3 * 1100, Evict::Farthest).unwrap();
        let kb = vec![1u8; 1000];
        // Packs 0, 1 and 2 along x, then one across the seam next to pack 0.
        for px in [0, 1, 2] {
            s.put(px * PACK, 0, 1, 0, &kb).unwrap();
        }
        s.put(-1, 0, 1, 0, &kb).unwrap();
        // Pack 2 is the farthest from the last write (pack 124, beside 0 on the torus).
        assert!(s.get(2 * PACK, 0, 1, 0).is_none());
        assert!(s.get(0, 0, 1, 0).is_some());
        assert!(s.get(PACK, 0, 1, 0).is_some());
        assert!(s.get(-1, 0, 1, 0).is_some());
        assert!(s.bytes() <= 3 * 1100);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_server_drops_the_least_recently_used_packs() {
        let d = dir("lru");
        let mut s = ColumnStore::open(&d, 3 * 1100, Evict::LeastRecent).unwrap();
        let kb = vec![1u8; 1000];
        for px in [0, 1, 2] {
            s.put(px * PACK, 0, 1, 0, &kb).unwrap();
        }
        // Pack 0 is read again: pack 1 is now the oldest.
        assert!(s.get(0, 0, 1, 0).is_some());
        s.put(10 * PACK, 0, 1, 0, &kb).unwrap();
        assert!(s.get(PACK, 0, 1, 0).is_none());
        assert!(s.get(0, 0, 1, 0).is_some());
        assert!(s.get(2 * PACK, 0, 1, 0).is_some());
        assert_eq!(s.packs(), 3);
        drop(s);
        // Reopened: the totals come from the files.
        let s = ColumnStore::open(&d, 3 * 1100, Evict::LeastRecent).unwrap();
        assert_eq!(s.packs(), 3);
        assert_eq!(s.bytes(), 3 * (8 + 22 + 1000));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn many_packs_stay_readable_beyond_the_open_files() {
        let d = dir("many");
        let mut s = ColumnStore::open(&d, u64::MAX, Evict::LeastRecent).unwrap();
        let n = MAX_OPEN as i32 + 20;
        for k in 0..n {
            let (cx, cz) = ((k % 100) * PACK, (k / 100) * PACK);
            s.put(cx, cz, 1, k as u64, &k.to_le_bytes()).unwrap();
        }
        for k in 0..n {
            let (cx, cz) = ((k % 100) * PACK, (k / 100) * PACK);
            assert_eq!(
                s.get(cx, cz, 1, k as u64).as_deref(),
                Some(&k.to_le_bytes()[..])
            );
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn one_client_at_a_time_uses_a_folder() {
        let d = dir("lock");
        let s = ColumnStore::open(&d, u64::MAX, Evict::Farthest).unwrap();
        assert!(ColumnStore::open(&d, u64::MAX, Evict::Farthest).is_err());
        drop(s);
        assert!(ColumnStore::open(&d, u64::MAX, Evict::Farthest).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn packs_around_cover_the_disc_once() {
        let n = CHUNKS_PER_AXIS / PACK;
        let near = packs_around(0, 0, 10);
        assert_eq!(near.len(), 4);
        assert!(near.contains(&(n - 1, n - 1)) && near.contains(&(0, 0)));
        let all = packs_around(5, 5, CHUNKS_PER_AXIS);
        assert_eq!(all.len(), (n * n) as usize);
        let mut sorted = all.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len());
        assert_eq!(pack_of(-1, 0), (n - 1, 0));
    }
}
