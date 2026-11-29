//! Far columns (lointain réduit, steps 1b and 1c): a far column holds exactly the cells and
//! meshes exactly like the coarse mesh a
//! client would make from the full columns around it, across the seam and after an edit on
//! the border of a neighbour; an edit drops the far columns whose border reads it.

use std::sync::Arc;

use nascio_chunk::block::{BlockId, Blocks};
use nascio_chunk::lod::{CoarseChunk, MeshDetail, mesh_chunk_detail};
use nascio_chunk::mesh::FoliageMode;
use nascio_client::Mirror;
use nascio_core::consts::CHUNKS_PER_AXIS;
use nascio_core::coords::{BlockPos, ChunkPos};
use nascio_protocol::chunk::Column;
use nascio_protocol::far::FarColumn;
use nascio_server::columns::{ColumnCache, wrap_column};
use nascio_voxel::{ColumnSet, DeltaConfig, DeltaStore, GenConfig, Terrain};
use nascio_worldgen::config::{Scale, WorldConfig};
use nascio_worldgen::generate::generate_full;

fn cache() -> (Arc<ColumnCache>, Arc<Terrain>, Arc<DeltaStore>) {
    let world = generate_full(&WorldConfig::new(42, Scale::TwentyFifth))
        .expect("world")
        .world;
    let cfg = GenConfig::standard();
    let terrain = Arc::new(Terrain::from_world(&world, cfg.voxel.clone()).unwrap());
    let deltas = Arc::new(DeltaStore::new(
        nascio_world::config::GENERATOR_VERSION,
        &cfg.fingerprint(&world),
        terrain.blocks(),
        DeltaConfig::default(),
    ));
    let cache = Arc::new(ColumnCache::new(terrain.clone(), deltas.clone(), 64, 64, 2));
    (cache, terrain, deltas)
}

/// The full columns around `(cx, cz)`, as a client holds them.
fn mirror(cache: &ColumnCache, blocks: &Blocks, cx: i32, cz: i32) -> Mirror {
    let mut m = Mirror::default();
    for dz in -1..=1 {
        for dx in -1..=1 {
            let (x, z) = wrap_column(cx + dx, cz + dz);
            let bytes = cache.build(x, z).unwrap();
            m.column(Column::decompress(&bytes, blocks.len() as BlockId).unwrap());
        }
    }
    m
}

/// Checks far column `(cx, cz)` against the client's coarse meshes of its full columns, for
/// cells of 4 and 8; returns the number of chunks with faces.
fn check(cache: &ColumnCache, blocks: &Blocks, cx: i32, cz: i32) -> usize {
    let m = mirror(cache, blocks, cx, cz);
    let full = m.get(cx, cz).expect("held");
    let mut shown = 0;
    for cell in [4u8, 8] {
        let far = FarColumn::decompress(
            &cache.build_far(cx, cz, cell).unwrap(),
            blocks.len() as BlockId,
        )
        .unwrap();
        assert_eq!((far.cx, far.cz), wrap_column(cx, cz));
        let tint = far.tint.tint();
        let detail = MeshDetail {
            foliage: FoliageMode::Opaque,
            cell,
        };
        let top = full.cy_min + full.chunks.len() as i32;
        for cy in full.cy_min - 1..=top {
            let p = m.padded_chunk(ChunkPos::new(cx, cy, cz)).expect("meshable");
            let want = mesh_chunk_detail(&p, blocks, &full.tint, detail);
            match far.chunks.iter().find(|(y, _)| *y == cy) {
                Some((_, c)) => {
                    // Bit for bit: the direct production (no edit near) and the filled chunks
                    // (edits) give the client's resampled blocks.
                    assert_eq!(
                        *c,
                        CoarseChunk::from_padded(&p, blocks, cell),
                        "column ({cx}, {cz}), chunk {cy}, cells of {cell}: values"
                    );
                    assert_eq!(
                        c.mesh(blocks, &tint),
                        want,
                        "column ({cx}, {cz}), chunk {cy}, cells of {cell}"
                    );
                    shown += usize::from(!want.is_empty());
                }
                None => assert!(
                    want.is_empty(),
                    "column ({cx}, {cz}), chunk {cy}, cells of {cell}: faces but not sent"
                ),
            }
        }
    }
    shown
}

#[test]
fn far_columns_mesh_like_the_full_columns_around_them() {
    let (cache, terrain, _) = cache();
    let blocks = terrain.blocks();
    let n = CHUNKS_PER_AXIS;
    // Both seams, a corner of the torus, and columns spread over the world.
    let mut shown = 0;
    for (cx, cz) in [
        (0, 0),
        (n - 1, 17),
        (40, n - 1),
        (1_210, 1_820),
        (1_562, 1_562),
        (2_400, 640),
        (1_819, 1_206),
        (300, 2_900),
    ] {
        shown += check(&cache, blocks, cx, cz);
    }
    assert!(
        shown > 8,
        "too few chunks with faces ({shown}) to prove anything"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_drops_the_far_columns_whose_border_reads_it() {
    let (cache, terrain, deltas) = cache();
    let blocks = terrain.blocks();
    let stone = blocks.id("granite").unwrap();
    // Column 0 of the torus and its western neighbour, across the seam.
    let (cx, cz) = (0, 5);
    let west = CHUNKS_PER_AXIS - 1;
    let before = cache.get_far(cx, cz, 4).await.unwrap();
    let before_west = cache.get_far(west, cz, 4).await.unwrap();
    assert_eq!(
        cache
            .far_stats
            .built
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    // Served from the cache.
    assert_eq!(cache.get_far(cx, cz, 4).await.unwrap(), before);
    assert_eq!(
        cache
            .far_stats
            .hits
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    // A wall in the westernmost layer of the western neighbour (local x = 31), above the
    // ground: only the border of column 0 reads it.
    let col = ColumnSet::new(&terrain, west, cz);
    let ground = (0..32).map(|z| col.top(31, z)).max().unwrap();
    let wx = west * 32 + 31;
    for z in 0..32 {
        for dy in 4..12 {
            deltas
                .set(BlockPos::new(wx, ground + dy, cz * 32 + z), stone)
                .unwrap();
        }
    }
    // Not dropped yet: the cache still has the old one.
    assert_eq!(cache.get_far(cx, cz, 4).await.unwrap(), before);
    // The server drops the edited column's far columns and their neighbours'.
    cache.invalidate(west, cz);
    let after = cache.get_far(cx, cz, 4).await.unwrap();
    let after_west = cache.get_far(west, cz, 4).await.unwrap();
    assert_ne!(after, before, "the border changed");
    assert_ne!(after_west, before_west, "the wall itself");
    let max = blocks.len() as BlockId;
    let (a, b) = (
        FarColumn::decompress(&after, max).unwrap(),
        FarColumn::decompress(&before, max).unwrap(),
    );
    assert!(
        a.version > b.version,
        "the version reads the neighbours' regions"
    );
    // And the far columns still mesh like the client's coarse meshes, edits included.
    check(&cache, blocks, cx, cz);
    check(&cache, blocks, west, cz);
}
