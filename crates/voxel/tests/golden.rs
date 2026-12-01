//! Reference hashes of generated chunks (audit M7, E5 and M11): the same bits on every
//! platform (the CI runs this on Linux and Windows) and for a given `GENERATOR_VERSION`.
//!
//! A change of generated output must bump `GENERATOR_VERSION`; the new hashes are then
//! printed by the failing assertion.

use std::sync::OnceLock;

use nascio_core::consts::CHUNKS_PER_AXIS;
use nascio_core::coords::ChunkPos;
use nascio_voxel::{ColumnSet, Terrain, VoxelConfig, generate_chunk};
use nascio_worldgen::config::{GENERATOR_VERSION, Scale, WorldConfig};
use nascio_worldgen::generate::generate_full;
use nascio_worldgen::rng::mix64;
use nascio_worldgen::world_io::World;

fn world() -> &'static (World, Terrain) {
    static W: OnceLock<(World, Terrain)> = OnceLock::new();
    W.get_or_init(|| {
        let g = generate_full(&WorldConfig::new(42, Scale::TwentyFifth)).expect("generation");
        let t = Terrain::from_world(&g.world, VoxelConfig::default()).expect("terrain");
        (g.world, t)
    })
}

/// Seam columns (both axes, the corner), then columns drawn by `mix64`.
fn columns() -> Vec<(i32, i32)> {
    let last = CHUNKS_PER_AXIS - 1;
    let mut c = vec![
        (0, 0),
        (last, 0),
        (0, last),
        (last, last),
        (last, 1_562),
        (1_562, last),
    ];
    c.extend((0..6u64).map(|s| {
        let h = mix64(0x60_1d ^ mix64(s + 1));
        (
            (h % CHUNKS_PER_AXIS as u64) as i32,
            ((h >> 32) % CHUNKS_PER_AXIS as u64) as i32,
        )
    }));
    c
}

/// The chunk holding the surface at the column centre, and one 96 m below it.
fn chunks() -> Vec<ChunkPos> {
    let (_, t) = world();
    columns()
        .into_iter()
        .flat_map(|(cx, cz)| {
            let cy = ColumnSet::new(t, cx, cz).top(16, 16).div_euclid(32);
            [ChunkPos::new(cx, cy, cz), ChunkPos::new(cx, cy - 3, cz)]
        })
        .collect()
}

fn chunk_hash(t: &Terrain, p: ChunkPos) -> String {
    let c = generate_chunk(t, p);
    let bytes: Vec<u8> = c.to_dense().iter().flat_map(|b| b.to_le_bytes()).collect();
    blake3::hash(&bytes).to_hex()[..16].to_string()
}

const GOLDEN_WORLD: &str = "091ed28fa51bf0b3504189f8cb3c0ead8fcf0e9d4ecd6a861bd46c495a2e1b14";
const GOLDEN_CHUNKS: [&str; 24] = [
    "64b4135454572e2a",
    "7e4081ee18fb19b4",
    "2aab927830751ac1",
    "7e4081ee18fb19b4",
    "d0cee6e7b746b06f",
    "7e4081ee18fb19b4",
    "097573ddabe84c9b",
    "7e4081ee18fb19b4",
    "e1ee496459962552",
    "cb102aae3c15818f",
    "32a2e13de6401a2a",
    "c2ab5318158d52e7",
    "3e0fefaee11b9491",
    "4fc4de7246ba1824",
    "17e51774844b0968",
    "33d9aecfecde99b8",
    "ed0c102d23b4bede",
    "5422a4ed73bf9936",
    "19f404cb344de01e",
    "e06bcaeb68051c9f",
    "4f64cf6f79aaa979",
    "291b86b2fab3c362",
    "3a9814238fcba402",
    "9327b9f290bd483d",
];

#[test]
fn world_hash_is_the_reference() {
    let (w, _) = world();
    assert_eq!(
        (GENERATOR_VERSION, w.hash().as_str()),
        (27, GOLDEN_WORLD),
        "world of seed \"42\" (text) at 1/25 changed"
    );
}

#[test]
fn chunk_hashes_are_the_reference() {
    let (_, t) = world();
    let got: Vec<String> = chunks().into_iter().map(|p| chunk_hash(t, p)).collect();
    let listing: Vec<String> = chunks()
        .iter()
        .zip(&got)
        .map(|(p, h)| format!("({}, {}, {}) {h}", p.cx, p.cy, p.cz))
        .collect();
    assert_eq!(
        (GENERATOR_VERSION, got.as_slice()),
        (27, GOLDEN_CHUNKS.map(String::from).as_slice()),
        "chunks changed:\n{}",
        listing.join("\n")
    );
}

/// A chunk one world period away (both axes) is the same chunk.
#[test]
fn chunk_one_period_away_is_identical() {
    let (_, t) = world();
    for (cx, cz) in columns().into_iter().take(6) {
        let cy = ColumnSet::new(t, cx, cz).top(0, 0).div_euclid(32);
        let a = generate_chunk(t, ChunkPos::new(cx, cy, cz));
        let b = ColumnSet::new(t, cx + CHUNKS_PER_AXIS, cz - CHUNKS_PER_AXIS)
            .padded_chunk(t, cy)
            .inner();
        assert!(a == b, "({cx}, {cz})");
    }
}

/// Exact bits of the surface height on a 64 × 64 grid across the world (seams included):
/// far more sensitive than the chunks, which round heights to the block.
fn height_bits_hash(t: &Terrain) -> String {
    let mut h = blake3::Hasher::new();
    for j in 0..64 {
        for i in 0..64 {
            let (x, z) = (f64::from(i) * 1_562.5 + 0.25, f64::from(j) * 1_562.5 + 0.25);
            h.update(&t.height(x, z).to_bits().to_le_bytes());
        }
    }
    h.finalize().to_hex()[..16].to_string()
}

#[test]
fn height_bits_are_the_reference() {
    let (_, t) = world();
    assert_eq!(
        (GENERATOR_VERSION, height_bits_hash(t).as_str()),
        (27, "14a8b4f5353ed960"),
        "surface heights changed (bits)"
    );
}
