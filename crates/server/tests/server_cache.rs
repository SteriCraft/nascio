//! The server's disk cache of columns (step 7 of the far view): after a restart, the columns
//! are read from the disk instead of generated, except those an edit reached in between;
//! columns around a spawn site are built ahead, before any player comes.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nascio_client::{Connection, Event, Mirror, connect};
use nascio_core::coords::BlockPos;
use nascio_protocol::far::{FULL, Ring};
use nascio_protocol::messages::{ClientMsg, ServerMsg};
use nascio_server::config::SecretLogin;
use nascio_server::{RunningServer, ServerConfig};
use nascio_world::world_io::World;
use nascio_worldgen::config::{Scale, WorldConfig};
use nascio_worldgen::generate::generate_full;

fn config(prefetch_spawn_m: u32) -> ServerConfig {
    ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        chunk_radius_m: 160,
        forget_margin_m: 64,
        rings: vec![
            Ring {
                until_m: 64,
                cell: FULL,
            },
            Ring {
                until_m: 4_096,
                cell: 4,
            },
        ],
        client_budget_bytes_per_s: 4 << 20,
        generation_threads: 4,
        edit_reach_m: 0.0,
        spawn_xz: Some([10.0, 22.0]),
        open_registration: true,
        secret_login: SecretLogin::All,
        prefetch_spawn_m,
        prefetch_speed: 0.0,
        ..ServerConfig::default()
    }
}

/// Every column within 5 columns, with its level.
fn wanted() -> usize {
    (-5..=5i32)
        .flat_map(|dz| (-5..=5i32).map(move |dx| dx * dx + dz * dz))
        .filter(|&d2| d2 <= 25)
        .count()
}

/// Receives the columns until every wanted one is in; returns the levels and the mirror.
async fn fill(c: &mut Connection) -> (BTreeMap<(i32, i32), u8>, Mirror) {
    let mut levels = BTreeMap::new();
    let mut m = Mirror::default();
    let start = Instant::now();
    while levels.len() < wanted() {
        assert!(start.elapsed() < Duration::from_secs(60), "timed out");
        match c.next(Duration::from_millis(100)).await {
            Some(Event::Column(col)) => {
                levels.insert((col.cx, col.cz), FULL);
                m.column(*col);
            }
            Some(Event::Far(f)) => {
                levels.insert((f.cx, f.cz), f.cell);
            }
            Some(Event::Closed(r)) => panic!("closed: {r}"),
            _ => {}
        }
    }
    (levels, m)
}

fn built(server: &RunningServer) -> u64 {
    let c = &server.shared.cache;
    c.stats.built.load(Ordering::Relaxed) + c.far_stats.built.load(Ordering::Relaxed)
}

fn from_disk(server: &RunningServer) -> u64 {
    let c = &server.shared.cache;
    c.stats.disk_hits.load(Ordering::Relaxed) + c.far_stats.disk_hits.load(Ordering::Relaxed)
}

fn world() -> World {
    generate_full(&WorldConfig::new(42, Scale::TwentyFifth))
        .expect("world")
        .world
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_server_reads_its_columns_from_the_disk() {
    let world = world();
    let dir = std::env::temp_dir().join(format!("nascio-server-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    // First run: every column built, and an edit in column (0, 0) after they were sent.
    let server = RunningServer::start(&world, config(0), &dir).unwrap();
    let mut a = connect(server.addr, &server.cert_der, "first", "test-secret")
        .await
        .unwrap();
    let (_, mirror) = fill(&mut a).await;
    let first = built(&server);
    assert!(first >= wanted() as u64, "{first} built");
    assert!(server.shared.god("first", true));
    let (x, z) = (5, 5);
    let ground = (-200..400)
        .rev()
        .find(|&y| mirror.block(BlockPos::new(x, y, z)).is_some_and(|b| b != 0))
        .expect("ground");
    let p = BlockPos::new(x, ground + 3, z);
    let granite = a.blocks.id("granite").unwrap();
    a.send(ClientMsg::SetBlock {
        pos: [p.x, p.y, p.z],
        block: granite,
        cmd: None,
        slot: None,
    });
    // Applied once its block change comes back.
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "edit not applied"
        );
        if let Some(Event::Msg(ServerMsg::Blocks { changes, .. })) =
            a.next(Duration::from_millis(100)).await
            && changes.iter().any(|&(_, b)| b == granite)
        {
            break;
        }
    }
    a.close();
    server.close_connections().await;
    server.shutdown().unwrap();

    // Second run, same data: only the 3 × 3 columns around the edit are built again (the
    // full ones within the full ring, the far ones of their border), the rest is read.
    let server = RunningServer::start(&world, config(0), &dir).unwrap();
    let mut b = connect(server.addr, &server.cert_der, "second", "test-secret")
        .await
        .unwrap();
    let (levels, mirror) = fill(&mut b).await;
    assert_eq!(levels.len(), wanted());
    assert_eq!(mirror.block(p), Some(granite), "the edit is in");
    let again = built(&server);
    assert!(
        (1..=9).contains(&again),
        "{again} columns built again, {} read from the disk",
        from_disk(&server)
    );
    assert!(from_disk(&server) >= wanted() as u64 - again);
    b.close();
    server.close_connections().await;
    server.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_columns_around_a_spawn_site_are_built_before_anyone_comes() {
    let world = world();
    let dir = std::env::temp_dir().join(format!("nascio-prefetch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // Within 160 m of the fixed spawn point: the whole radius of the test's columns.
    let server = RunningServer::start(&world, config(160), &dir).unwrap();
    let start = Instant::now();
    while server.shared.prefetched.load(Ordering::Relaxed) < wanted() as u64 {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{} built ahead",
            server.shared.prefetched.load(Ordering::Relaxed)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ahead = built(&server);
    let mut c = connect(server.addr, &server.cert_der, "late", "test-secret")
        .await
        .unwrap();
    let (levels, _) = fill(&mut c).await;
    assert_eq!(levels.len(), wanted());
    assert_eq!(built(&server), ahead, "nothing built for the player");
    c.close();
    server.close_connections().await;
    server.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
