//! 32³ chunks (spec §5) and the padded chunk read by meshing.

use nascio_core::consts::CHUNK_SIZE;
use nascio_core::coords::LocalPos;

use crate::block::{AIR, BlockId};

/// Side of a chunk, as `usize`.
pub const N: usize = CHUNK_SIZE as usize;
/// Blocks per chunk.
pub const VOLUME: usize = N * N * N;
/// Side of a chunk with a one-block border on every face (for meshing).
pub const NP: usize = N + 2;

/// A chunk of 32³ blocks, indexed by [`LocalPos::index`] (`x` fastest, then `z`, then `y`).
///
/// A chunk of one block (air, deep rock, open sea: most of the world) is stored as that block
/// alone; the 64 KiB array exists only once the chunk holds two kinds of block (audit F5).
/// [`Chunk::pack`] stores it instead as a palette and indices of 1, 2, 4 or 8 bits (4 to
/// 32 KiB; a chunk of the world holds at most about 15 kinds of block): what a client keeps
/// of the columns it received, still read block by block. [`Chunk::encode`] gives the compact
/// form for the network and the disk (palette + runs).
#[derive(Clone)]
pub struct Chunk {
    storage: Storage,
}

#[derive(Clone)]
enum Storage {
    Uniform(BlockId),
    Packed(Packed),
    Dense(Box<[BlockId; VOLUME]>),
}

/// Indices of `bits` bits (1, 2, 4 or 8) into `palette`, in index order, packed in `u64`
/// words (a block never straddles two words).
#[derive(Clone)]
struct Packed {
    palette: Vec<BlockId>,
    bits: u32,
    words: Box<[u64]>,
}

impl Packed {
    /// Packs `blocks` with the fewest bits their palette allows; `None` beyond 256 kinds.
    fn new(blocks: &[BlockId; VOLUME]) -> Option<Self> {
        let mut palette: Vec<BlockId> = Vec::new();
        let mut last = (BlockId::MAX, 0usize);
        let mut idx = vec![0u8; VOLUME];
        for (i, &b) in blocks.iter().enumerate() {
            let k = if b == last.0 {
                last.1
            } else {
                let k = match palette.iter().position(|&q| q == b) {
                    Some(k) => k,
                    None => {
                        if palette.len() == 256 {
                            return None;
                        }
                        palette.push(b);
                        palette.len() - 1
                    }
                };
                last = (b, k);
                k
            };
            idx[i] = k as u8;
        }
        let bits = Self::bits_for(palette.len());
        let mut p = Self {
            palette,
            bits,
            words: vec![0; VOLUME * bits as usize / 64].into_boxed_slice(),
        };
        for (i, &k) in idx.iter().enumerate() {
            p.put(i, u64::from(k));
        }
        Some(p)
    }

    /// Bits for a palette of `n` entries: 1, 2, 4 or 8.
    fn bits_for(n: usize) -> u32 {
        match n {
            ..=2 => 1,
            3..=4 => 2,
            5..=16 => 4,
            _ => 8,
        }
    }

    #[inline]
    fn index(&self, i: usize) -> usize {
        let at = i * self.bits as usize;
        ((self.words[at / 64] >> (at % 64)) & ((1u64 << self.bits) - 1)) as usize
    }

    #[inline]
    fn put(&mut self, i: usize, k: u64) {
        let at = i * self.bits as usize;
        let mask = ((1u64 << self.bits) - 1) << (at % 64);
        let w = &mut self.words[at / 64];
        *w = (*w & !mask) | (k << (at % 64));
    }

    #[inline]
    fn get(&self, i: usize) -> BlockId {
        self.palette[self.index(i)]
    }

    /// Sets block `i`; `false` when the palette is full at 8 bits (the caller goes dense).
    fn set(&mut self, i: usize, id: BlockId) -> bool {
        let k = match self.palette.iter().position(|&q| q == id) {
            Some(k) => k,
            None => {
                if self.palette.len() == 256 {
                    return false;
                }
                self.palette.push(id);
                if self.palette.len() > 1 << self.bits {
                    self.widen();
                }
                self.palette.len() - 1
            }
        };
        self.put(i, k as u64);
        true
    }

    /// Doubles the bits of every index.
    fn widen(&mut self) {
        let old = std::mem::replace(
            self,
            Self {
                palette: Vec::new(),
                bits: self.bits * 2,
                words: vec![0; VOLUME * self.bits as usize * 2 / 64].into_boxed_slice(),
            },
        );
        self.palette = old.palette.clone();
        for i in 0..VOLUME {
            self.put(i, old.index(i) as u64);
        }
    }

    fn to_dense(&self) -> Box<[BlockId; VOLUME]> {
        let mut b = Box::new([AIR; VOLUME]);
        for (i, v) in b.iter_mut().enumerate() {
            *v = self.get(i);
        }
        b
    }
}

/// Version byte of [`Chunk::encode`].
const CODEC_VERSION: u8 = 1;

impl Chunk {
    /// A chunk full of one block (no allocation).
    pub fn filled(id: BlockId) -> Self {
        Self {
            storage: Storage::Uniform(id),
        }
    }

    /// A chunk from its blocks, compacted when they are all the same.
    pub fn from_blocks(blocks: Box<[BlockId; VOLUME]>) -> Self {
        let mut c = Self {
            storage: Storage::Dense(blocks),
        };
        c.compact();
        c
    }

    #[inline]
    pub fn get(&self, p: LocalPos) -> BlockId {
        self.get_index(p.index())
    }

    #[inline]
    fn get_index(&self, i: usize) -> BlockId {
        match &self.storage {
            Storage::Uniform(id) => *id,
            Storage::Packed(p) => p.get(i),
            Storage::Dense(b) => b[i],
        }
    }

    /// Sets a block; a uniform chunk allocates its array only when the block changes, a
    /// packed one stays packed (its indices widen as its palette grows).
    #[inline]
    pub fn set(&mut self, p: LocalPos, id: BlockId) {
        match &mut self.storage {
            Storage::Uniform(u) if *u == id => {}
            Storage::Packed(k) => {
                if !k.set(p.index(), id) {
                    self.blocks_mut()[p.index()] = id;
                }
            }
            _ => self.blocks_mut()[p.index()] = id,
        }
    }

    /// The block filling the whole chunk, if there is one.
    pub fn uniform(&self) -> Option<BlockId> {
        match &self.storage {
            Storage::Uniform(id) => Some(*id),
            Storage::Packed(p) => {
                let first = p.index(0);
                (0..VOLUME)
                    .all(|i| p.index(i) == first)
                    .then(|| p.palette[first])
            }
            Storage::Dense(b) => b.iter().all(|&x| x == b[0]).then_some(b[0]),
        }
    }

    /// Whether every block is `id`.
    pub fn is_uniform(&self, id: BlockId) -> bool {
        self.uniform() == Some(id)
    }

    /// The blocks in index order, when the chunk holds a plain array (neither uniform nor
    /// packed).
    pub fn as_dense(&self) -> Option<&[BlockId; VOLUME]> {
        match &self.storage {
            Storage::Uniform(_) | Storage::Packed(_) => None,
            Storage::Dense(b) => Some(b),
        }
    }

    /// A copy of all the blocks, in index order.
    pub fn to_dense(&self) -> Box<[BlockId; VOLUME]> {
        match &self.storage {
            Storage::Uniform(id) => Box::new([*id; VOLUME]),
            Storage::Packed(p) => p.to_dense(),
            Storage::Dense(b) => b.clone(),
        }
    }

    /// All the blocks (a plain array is made if the chunk was uniform or packed; [`Self::pack`]
    /// packs it again).
    pub fn blocks_mut(&mut self) -> &mut [BlockId; VOLUME] {
        match &self.storage {
            Storage::Uniform(id) => self.storage = Storage::Dense(Box::new([*id; VOLUME])),
            Storage::Packed(p) => self.storage = Storage::Dense(p.to_dense()),
            Storage::Dense(_) => {}
        }
        match &mut self.storage {
            Storage::Dense(b) => b,
            _ => unreachable!("made dense above"),
        }
    }

    /// Frees the array if every block is the same.
    pub fn compact(&mut self) {
        if let (Storage::Dense(_) | Storage::Packed(_), Some(id)) = (&self.storage, self.uniform())
        {
            self.storage = Storage::Uniform(id);
        }
    }

    /// Stores the chunk in the least memory that still reads block by block: uniform, or a
    /// palette with indices of 1 to 8 bits (a plain array beyond 256 kinds of block).
    pub fn pack(&mut self) {
        self.compact();
        let packed = match &self.storage {
            Storage::Dense(b) => Packed::new(b),
            Storage::Packed(p) => Packed::new(&p.to_dense()),
            Storage::Uniform(_) => None,
        };
        if let Some(p) = packed {
            self.storage = Storage::Packed(p);
        }
    }

    /// Bytes on the heap: 0 for a uniform chunk, 4 to 32 KiB packed, 64 KiB as a plain array.
    pub fn heap_bytes(&self) -> usize {
        match &self.storage {
            Storage::Uniform(_) => 0,
            Storage::Packed(p) => p.words.len() * 8 + p.palette.capacity() * 2,
            Storage::Dense(_) => VOLUME * std::mem::size_of::<BlockId>(),
        }
    }

    /// Compact form: a version byte, the palette (`u16` count, then the ids), then runs of
    /// `(palette index, length)` in index order, all `u16` little-endian. A uniform chunk takes
    /// 9 bytes. To be used by the protocol and the snapshots (audit F5).
    pub fn encode(&self) -> Vec<u8> {
        let mut palette: Vec<BlockId> = Vec::new();
        let mut runs: Vec<(u16, u16)> = Vec::new();
        let mut push = |id: BlockId, len: usize| {
            let k = palette.iter().position(|&q| q == id).unwrap_or_else(|| {
                palette.push(id);
                palette.len() - 1
            });
            runs.push((k as u16, len as u16));
        };
        let unpacked;
        let storage = match &self.storage {
            Storage::Packed(p) => {
                unpacked = Storage::Dense(p.to_dense());
                &unpacked
            }
            s => s,
        };
        match storage {
            Storage::Uniform(id) => push(*id, VOLUME),
            Storage::Packed(_) => unreachable!("unpacked above"),
            Storage::Dense(b) => {
                let mut start = 0;
                for i in 1..=VOLUME {
                    if i == VOLUME || b[i] != b[start] {
                        push(b[start], i - start);
                        start = i;
                    }
                }
            }
        }
        let mut out = Vec::with_capacity(3 + 2 * palette.len() + 4 * runs.len());
        out.push(CODEC_VERSION);
        out.extend_from_slice(&(palette.len() as u16).to_le_bytes());
        for id in &palette {
            out.extend_from_slice(&id.to_le_bytes());
        }
        for (k, len) in runs {
            out.extend_from_slice(&k.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
        }
        out
    }

    /// Inverse of [`Chunk::encode`]; refuses malformed or truncated input.
    pub fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        use anyhow::{Context, ensure};
        let u16_at = |i: usize| {
            bytes
                .get(i..i + 2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .context("chunk encoding truncated")
        };
        ensure!(
            bytes.first() == Some(&CODEC_VERSION),
            "unknown chunk encoding version"
        );
        let np = usize::from(u16_at(1)?);
        ensure!(np > 0, "chunk encoding has an empty palette");
        let palette: Vec<BlockId> = (0..np)
            .map(|k| u16_at(3 + 2 * k))
            .collect::<anyhow::Result<_>>()?;
        let runs = &bytes[3 + 2 * np..];
        ensure!(runs.len().is_multiple_of(4), "chunk encoding truncated");
        let mut blocks = Box::new([AIR; VOLUME]);
        let mut at = 0;
        for r in runs.as_chunks::<4>().0 {
            let k = usize::from(u16::from_le_bytes([r[0], r[1]]));
            let len = usize::from(u16::from_le_bytes([r[2], r[3]]));
            let id = *palette
                .get(k)
                .context("chunk encoding palette index out of range")?;
            ensure!(
                len > 0 && at + len <= VOLUME,
                "chunk encoding has the wrong number of blocks"
            );
            blocks[at..at + len].fill(id);
            at += len;
        }
        ensure!(
            at == VOLUME,
            "chunk encoding has the wrong number of blocks"
        );
        Ok(Self::from_blocks(blocks))
    }
}

impl PartialEq for Chunk {
    /// Same blocks, whatever the storage.
    fn eq(&self, o: &Self) -> bool {
        match (&self.storage, &o.storage) {
            (Storage::Uniform(a), Storage::Uniform(b)) => a == b,
            (Storage::Dense(a), Storage::Dense(b)) => a == b,
            _ => (0..VOLUME).all(|i| self.get_index(i) == o.get_index(i)),
        }
    }
}

impl Eq for Chunk {}

impl Default for Chunk {
    fn default() -> Self {
        Self::filled(AIR)
    }
}

impl std::fmt::Debug for Chunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.storage {
            Storage::Uniform(id) => write!(f, "Chunk(uniform {id})"),
            Storage::Packed(p) => write!(
                f,
                "Chunk(packed, {} kinds in {} bits)",
                p.palette.len(),
                p.bits
            ),
            Storage::Dense(b) => write!(
                f,
                "Chunk({} non-air blocks)",
                b.iter().filter(|&&x| x != AIR).count()
            ),
        }
    }
}

/// A chunk plus a one-block border taken from its neighbours: `NP³` blocks, local coordinates
/// `-1..=32` stored at `0..34`, `x` fastest then `z` then `y`.
#[derive(Clone)]
pub struct PaddedChunk {
    pub blocks: Box<[BlockId; NP * NP * NP]>,
}

impl PaddedChunk {
    /// Index of local coordinates in `-1..=32`.
    #[inline]
    pub fn index(x: i32, y: i32, z: i32) -> usize {
        let (x, y, z) = ((x + 1) as usize, (y + 1) as usize, (z + 1) as usize);
        x + NP * (z + NP * y)
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> BlockId {
        self.blocks[Self::index(x, y, z)]
    }

    /// A padded chunk filled with `id`.
    pub fn filled(id: BlockId) -> Self {
        Self {
            blocks: Box::new([id; NP * NP * NP]),
        }
    }

    #[inline]
    pub fn set(&mut self, x: i32, y: i32, z: i32, id: BlockId) {
        self.blocks[Self::index(x, y, z)] = id;
    }

    /// The inner 32³ chunk (compacted when uniform).
    pub fn inner(&self) -> Chunk {
        let mut dst = Box::new([AIR; VOLUME]);
        for y in 0..N {
            for z in 0..N {
                let src = Self::index(0, y as i32, z as i32);
                let at = N * (z + N * y);
                dst[at..at + N].copy_from_slice(&self.blocks[src..src + N]);
            }
        }
        Chunk::from_blocks(dst)
    }

    /// Whether every block (border included) is `id`.
    pub fn is_uniform(&self, id: BlockId) -> bool {
        self.blocks.iter().all(|&b| b == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn uniform_chunks_hold_no_array() {
        let mut c = Chunk::filled(7);
        assert_eq!(c.heap_bytes(), 0);
        c.set(LocalPos { x: 3, y: 4, z: 5 }, 7);
        assert_eq!(c.heap_bytes(), 0, "setting the same block keeps it uniform");
        c.set(LocalPos { x: 3, y: 4, z: 5 }, 9);
        assert_eq!(c.heap_bytes(), VOLUME * 2);
        assert_eq!(c.get(LocalPos { x: 3, y: 4, z: 5 }), 9);
        assert_eq!(c.get(LocalPos { x: 0, y: 0, z: 0 }), 7);
        assert_eq!(c.uniform(), None);
        c.set(LocalPos { x: 3, y: 4, z: 5 }, 7);
        assert_eq!(c, Chunk::filled(7), "equality ignores the storage");
        c.compact();
        assert_eq!(c.heap_bytes(), 0);
        assert_eq!(Chunk::filled(7).encode().len(), 9);
    }

    #[test]
    fn decode_refuses_malformed_input() {
        let good = Chunk::filled(3).encode();
        assert!(Chunk::decode(&good).is_ok());
        assert!(Chunk::decode(&[]).is_err());
        assert!(Chunk::decode(&good[..good.len() - 1]).is_err());
        let mut v = good.clone();
        v[0] = 99;
        assert!(Chunk::decode(&v).is_err(), "version");
        let mut v = good.clone();
        v[5] = 1;
        assert!(Chunk::decode(&v).is_err(), "palette index");
        let mut v = good;
        v[8] = 0x40;
        assert!(Chunk::decode(&v).is_err(), "block count");
    }

    #[test]
    fn packed_chunks_read_and_write_like_arrays() {
        // Kinds from 2 to 300: 1, 2, 4, 8 bits, then a plain array.
        for kinds in [2u16, 3, 4, 5, 16, 17, 200, 256, 300] {
            let mut blocks = Box::new([AIR; VOLUME]);
            for (i, b) in blocks.iter_mut().enumerate() {
                *b = ((i * 7 + i / 1000) % usize::from(kinds)) as u16;
            }
            let dense = Chunk::from_blocks(blocks.clone());
            let mut c = dense.clone();
            c.pack();
            assert_eq!(c, dense, "{kinds} kinds");
            let want = match kinds {
                2 => VOLUME / 8,
                3..=4 => VOLUME / 4,
                5..=16 => VOLUME / 2,
                17..=256 => VOLUME,
                _ => VOLUME * 2,
            };
            assert!(
                (want..want + 600).contains(&c.heap_bytes()),
                "{kinds} kinds: {} bytes",
                c.heap_bytes()
            );
            assert_eq!(c.to_dense(), blocks);
            assert!(c.as_dense().is_none() || kinds > 256);
            assert_eq!(Chunk::decode(&c.encode()).unwrap(), dense);
        }
        // Writing new kinds widens the indices, then turns to an array past 256.
        let mut c = Chunk::from_blocks({
            let mut b = Box::new([1; VOLUME]);
            b[5] = 2;
            b
        });
        c.pack();
        let mut d = c.to_dense();
        for (n, k) in (3u16..400).enumerate() {
            let p = LocalPos::from_index((n * 97) % VOLUME);
            c.set(p, k);
            d[p.index()] = k;
            assert_eq!(c.get(p), k);
        }
        assert_eq!(c.to_dense(), d);
        assert_eq!(c.heap_bytes(), VOLUME * 2, "an array past 256 kinds");
        // Back to one kind: compact frees it.
        let mut c = Chunk::from_blocks(Box::new([4; VOLUME]));
        c.blocks_mut()[0] = 5;
        c.pack();
        c.set(LocalPos::from_index(0), 4);
        assert_eq!(c.uniform(), Some(4));
        c.compact();
        assert_eq!(c.heap_bytes(), 0);
    }

    proptest! {
        /// Packing keeps every block, and setting blocks of a packed chunk matches the same
        /// sets on an array.
        #[test]
        fn packing_keeps_the_blocks(
            runs in proptest::collection::vec((0u16..40, 1usize..3000), 1..30),
            sets in proptest::collection::vec((0usize..VOLUME, 0u16..60), 0..200),
        ) {
            let mut blocks = Box::new([AIR; VOLUME]);
            let mut at = 0;
            for &(id, len) in runs.iter().cycle() {
                if at == VOLUME {
                    break;
                }
                let end = (at + len).min(VOLUME);
                blocks[at..end].fill(id);
                at = end;
            }
            let mut c = Chunk::from_blocks(blocks.clone());
            c.pack();
            for &(i, id) in &sets {
                c.set(LocalPos::from_index(i), id);
                blocks[i] = id;
            }
            prop_assert!(c.to_dense() == blocks);
        }

        /// Random chunks of a few blocks in runs: decode(encode(c)) == c, and the encoding is
        /// smaller than the raw 64 KiB whenever the runs are long.
        #[test]
        fn encode_round_trips(
            runs in proptest::collection::vec((0u16..6, 1usize..4000), 1..40),
        ) {
            let mut blocks = Box::new([AIR; VOLUME]);
            let mut at = 0;
            for &(id, len) in runs.iter().cycle() {
                if at == VOLUME {
                    break;
                }
                let end = (at + len).min(VOLUME);
                blocks[at..end].fill(id);
                at = end;
            }
            let c = Chunk::from_blocks(blocks);
            let bytes = c.encode();
            prop_assert!(bytes.len() < VOLUME * 2);
            let d = Chunk::decode(&bytes).expect("decodes");
            prop_assert_eq!(d.heap_bytes(), c.heap_bytes());
            prop_assert_eq!(d, c);
        }
    }
}
