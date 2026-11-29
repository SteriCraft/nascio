//! The columns go by rings (lointain réduit, step 1d): full columns near the player, far
//! columns of 4 then 8 blocks beyond, around the corner of the torus. An edit gets its block
//! changes to the holders of the full column only, and the far columns whose border reads it
//! come again, newer. After a move, a far column that enters the full ring comes full; a full
//! column that leaves its ring stays full within the margin, and comes coarse beyond it.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use nascio_client::{Connection, Event, Mirror, connect};
use nascio_core::consts::CHUNKS_PER_AXIS;
use nascio_core::coords::BlockPos;
use nascio_protocol::far::{FULL, Ring};
use nascio_protocol::messages::{ClientMsg, ServerMsg};
use nascio_server::config::SecretLogin;
use nascio_server::teleport::Asker;
use nascio_server::{RunningServer, ServerConfig};
use nascio_worldgen::config::{Scale, WorldConfig};
use nascio_worldgen::generate::generate_full;

/// Column → (level, version), as the client holds them; and the full columns' blocks.
#[derive(Default)]
struct Held {
    levels: BTreeMap<(i32, i32), (u8, u64)>,
    mirror: Mirror,
    /// Block changes received, by column.
    blocks: Vec<(i32, i32)>,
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
            Event::Msg(ServerMsg::Forget { columns }) => {
                for [x, z] in &columns {
                    self.levels.remove(&(*x, *z));
                }
                self.mirror.forget(&columns);
            }
            Event::Msg(ServerMsg::Blocks {
                chunk,
                lsn,
                changes,
            }) => {
                self.blocks.push((chunk[0], chunk[2]));
                self.mirror.blocks(chunk, lsn, changes);
            }
            Event::Closed(r) => panic!("closed: {r}"),
            _ => {}
        }
    }

    /// Feeds events until `done` holds (or panics after 60 s).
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

    fn level(&self, dx: i32, dz: i32, at: (i32, i32)) -> Option<u8> {
        self.levels.get(&key(at.0 + dx, at.1 + dz)).map(|l| l.0)
    }
}

fn key(cx: i32, cz: i32) -> (i32, i32) {
    (
        cx.rem_euclid(CHUNKS_PER_AXIS),
        cz.rem_euclid(CHUNKS_PER_AXIS),
    )
}

/// The levels expected around column `at`: full within 2 columns, cells of 4 within 4, of 8
/// within 5 (the server's radius).
fn expected(at: (i32, i32)) -> BTreeMap<(i32, i32), u8> {
    let mut m = BTreeMap::new();
    for dz in -5..=5i32 {
        for dx in -5..=5i32 {
            let d2 = dx * dx + dz * dz;
            let level = match d2 {
                0..=4 => FULL,
                5..=16 => 4,
                17..=25 => 8,
                _ => continue,
            };
            m.insert(key(at.0 + dx, at.1 + dz), level);
        }
    }
    m
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn columns_go_by_rings_and_follow_edits_and_moves() {
    let world = generate_full(&WorldConfig::new(42, Scale::TwentyFifth))
        .expect("world")
        .world;
    let dir = std::env::temp_dir().join(format!("nascio-rings-{}", std::process::id()));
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
    let server = RunningServer::start(&world, cfg, &dir).unwrap();
    let mut c = connect(server.addr, &server.cert_der, "ring", "test-secret")
        .await
        .unwrap();
    assert_eq!(c.hello.rings.len(), 3);
    let mut h = Held::default();

    // Around the corner of the torus: every column at its ring's level.
    let want = expected((0, 0));
    h.until(&mut c, "the rings around the spawn", |h| {
        want.iter()
            .all(|(k, &l)| h.levels.get(k).map(|e| e.0) == Some(l))
    })
    .await;
    assert_eq!(h.levels.len(), want.len(), "nothing beyond the radius");

    // An edit in a full column on the border of far ones, above the ground.
    assert!(server.shared.god("ring", true));
    let x = 2 * 32 + 31;
    let z = 5;
    let ground = (-200..400)
        .rev()
        .find(|&y| {
            h.mirror
                .block(BlockPos::new(x, y, z))
                .is_some_and(|b| b != 0)
        })
        .expect("ground");
    let p = BlockPos::new(x, ground + 3, z);
    let before = h.levels[&key(3, 0)].1;
    let granite = c.blocks.id("granite").unwrap();
    c.send(ClientMsg::SetBlock {
        pos: [p.x, p.y, p.z],
        block: granite,
        cmd: None,
        slot: None,
    });
    h.until(&mut c, "the edit and the far column again", |h| {
        h.mirror.block(p) == Some(granite) && h.levels[&key(3, 0)].1 > before
    })
    .await;
    assert_eq!(h.levels[&key(3, 0)].0, 4, "still far");
    assert!(
        h.blocks
            .iter()
            .all(|&(cx, cz)| h.level(cx, cz, (0, 0)) == Some(FULL)),
        "block changes only for full columns: {:?}",
        h.blocks
    );

    // Three columns east: (3, 0) comes full; (0, 0), three columns away, stays full (two
    // columns past its ring); (-2, 0), five columns away, comes in cells of 8.
    server
        .shared
        .teleport("ring", 3.0 * 32.0 + 10.0, 22.0, None, Asker::Console);
    let want = expected((3, 0));
    h.until(&mut c, "the rings after the move", |h| {
        h.level(3, 0, (0, 0)) == Some(FULL)
            && h.level(-2, 0, (0, 0)) == Some(8)
            && want.keys().all(|k| h.levels.contains_key(k))
    })
    .await;
    assert_eq!(h.level(0, 0, (0, 0)), Some(FULL), "kept within the margin");
    for (k, &l) in &want {
        let held = h.levels[k].0;
        assert!(held <= l, "{k:?}: held at {held}, wanted {l} at most");
    }
    c.close();
    server.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
