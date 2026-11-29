//! The client's disk cache of columns (step 6 of the far view): a second connection at the
//! same place takes from its disk every column whose version did not change, and gets
//! again the full columns an edit reached (the edited column and its 3 × 3 neighbours), with
//! the edit in them; the far ones the edit reached came again to the first connection,
//! which kept them at their new version.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nascio_client::net::{CacheOptions, Connection, connect_cached};
use nascio_client::{Auth, Event, Mirror};
use nascio_core::consts::CHUNKS_PER_AXIS;
use nascio_core::coords::BlockPos;
use nascio_protocol::far::{FULL, Ring};
use nascio_protocol::messages::{ClientMsg, ServerMsg};
use nascio_server::config::SecretLogin;
use nascio_server::{RunningServer, ServerConfig};
use nascio_worldgen::config::{Scale, WorldConfig};
use nascio_worldgen::generate::generate_full;

#[derive(Default)]
struct Held {
    levels: BTreeMap<(i32, i32), (u8, u64)>,
    mirror: Mirror,
}

impl Held {
    fn event(&mut self, ev: Event) {
        match ev {
            Event::Column(col) => {
                self.levels.insert((col.cx, col.cz), (FULL, col.version));
                self.mirror.column(*col);
            }
            Event::Far(far) => {
                self.levels
                    .insert((far.cx, far.cz), (far.cell, far.version));
                self.mirror.forget(&[[far.cx, far.cz]]);
            }
            Event::Msg(ServerMsg::Blocks {
                chunk,
                lsn,
                changes,
            }) => {
                self.mirror.blocks(chunk, lsn, changes);
            }
            Event::Closed(r) => panic!("closed: {r}"),
            _ => {}
        }
    }

    async fn until(&mut self, c: &mut Connection, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "timed out: {what}"
            );
            if let Some(ev) = c.next(Duration::from_millis(100)).await {
                self.event(ev);
            }
        }
    }
}

fn key(cx: i32, cz: i32) -> (i32, i32) {
    (
        cx.rem_euclid(CHUNKS_PER_AXIS),
        cz.rem_euclid(CHUNKS_PER_AXIS),
    )
}

/// Columns within 5 columns of (0, 0): full within 2, then cells of 4, then of 8.
fn expected() -> BTreeMap<(i32, i32), u8> {
    let mut m = BTreeMap::new();
    for dz in -5..=5i32 {
        for dx in -5..=5i32 {
            let level = match dx * dx + dz * dz {
                0..=4 => FULL,
                5..=16 => 4,
                17..=25 => 8,
                _ => continue,
            };
            m.insert(key(dx, dz), level);
        }
    }
    m
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_connection_takes_the_unchanged_columns_from_the_disk() {
    let world = generate_full(&WorldConfig::new(42, Scale::TwentyFifth))
        .expect("world")
        .world;
    let dir = std::env::temp_dir().join(format!("nascio-disk-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        chunk_radius_m: 160,
        forget_margin_m: 64,
        rings: vec![
            Ring {
                until_m: 64,
                cell: FULL,
            },
            Ring {
                until_m: 128,
                cell: 4,
            },
            Ring {
                until_m: 4_096,
                cell: 8,
            },
        ],
        client_budget_bytes_per_s: 4 << 20,
        generation_threads: 4,
        edit_reach_m: 0.0,
        spawn_xz: Some([10.0, 22.0]),
        open_registration: true,
        secret_login: SecretLogin::All,
        ..ServerConfig::default()
    };
    let server = RunningServer::start(&world, cfg, &dir.join("server")).unwrap();
    let shared = server.shared.clone();
    let cache = || {
        Some(CacheOptions {
            root: dir.join("client-cache"),
            column_bytes: 64 << 20,
        })
    };
    let auth = || Auth::Secret("test-secret".into());
    let sent =
        || shared.sent_columns.load(Ordering::Relaxed) + shared.sent_far.load(Ordering::Relaxed);
    let want = expected();
    let all_in = |h: &Held| {
        want.iter()
            .all(|(k, &l)| h.levels.get(k).map(|e| e.0) == Some(l))
    };

    // First connection: everything from the server, written to the disk.
    let mut a = connect_cached(server.addr, &server.cert_der, "disk_a", auth(), cache())
        .await
        .unwrap();
    assert!(a.caches_columns());
    let mut ha = Held::default();
    ha.until(&mut a, "the first connection's columns", all_in)
        .await;
    assert_eq!(sent(), want.len() as u64);

    // An edit in column (2, 0), the last full one: its 3 × 3 neighbours get a new version,
    // four full columns and five far ones.
    assert!(shared.god("disk_a", true));
    let (x, z) = (2 * 32 + 5, 5);
    let ground = (-200..400)
        .rev()
        .find(|&y| {
            ha.mirror
                .block(BlockPos::new(x, y, z))
                .is_some_and(|b| b != 0)
        })
        .expect("ground");
    let p = BlockPos::new(x, ground + 3, z);
    let granite = a.blocks.id("granite").unwrap();
    a.send(ClientMsg::SetBlock {
        pos: [p.x, p.y, p.z],
        block: granite,
        cmd: None,
        slot: None,
    });
    let before = ha.levels[&key(3, 0)].1;
    ha.until(&mut a, "the edit and the far columns again", |h| {
        h.mirror.block(p) == Some(granite)
            && [(2, 1), (2, -1), (3, -1), (3, 0), (3, 1)]
                .iter()
                .all(|&(x, z)| h.levels[&key(x, z)].1 > before)
    })
    .await;
    a.close();
    drop(a);
    // The disk is written by blocking tasks, and the folder stays locked until the
    // connection's tasks end.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let first = sent();

    // Second connection, same place, same disk: only the columns the edit reached.
    let mut b = connect_cached(server.addr, &server.cert_der, "disk_b", auth(), cache())
        .await
        .unwrap();
    assert!(b.caches_columns(), "the folder is free again");
    let mut hb = Held::default();
    hb.until(&mut b, "the second connection's columns", all_in)
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    while let Ok(ev) = b.events.try_recv() {
        hb.event(ev);
    }
    let again = sent() - first;
    let kept = shared.kept_columns.load(Ordering::Relaxed);
    assert_eq!(again, 4, "{again} columns sent again, {kept} kept");
    assert_eq!(again + kept, want.len() as u64, "{again} sent, {kept} kept");
    assert_eq!(b.cache_stats.misses.load(Ordering::Relaxed), 0);
    assert_eq!(hb.mirror.block(p), Some(granite), "the edit is in");
    // Same levels; the full columns the edit reached are newer (the first connection got the
    // edit as block changes, the second the column itself).
    for (k, &(level, version)) in &ha.levels {
        let (l, v) = hb.levels[k];
        assert_eq!(l, level, "column {k:?}");
        assert!(
            v == version || (level == FULL && v > version),
            "column {k:?}"
        );
    }
    b.close();
    let _ = std::fs::remove_dir_all(&dir);
}
