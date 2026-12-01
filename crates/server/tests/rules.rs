//! Chantier 5.3, the rules of the simulated players: no block placed inside a player, edits
//! within 5 m of the eyes, a player arriving inside blocks put beside them (5.3bis), the
//! inventory in survival mode, god mode, flight and teleportation for administrators only. (Deaths and respawns: unit tests of `movement`, `arrival.rs`.)

use std::time::{Duration, Instant};

use nascio_client::{Connection, Event, connect};
use nascio_core::torus;
use nascio_physics::{Input, Mode, State, keys};
use nascio_protocol::inventory::Inventory;
use nascio_protocol::messages::{Chat, ClientMsg, CommandError, ServerMsg};
use nascio_protocol::player::{Commands, PlayerState};
use nascio_server::config::SecretLogin;
use nascio_server::spawn::{Rules, draw_sites};
use nascio_server::teleport::Asker;
use nascio_server::{RunningServer, ServerConfig};
use nascio_voxel::{GenConfig, Terrain};
use nascio_worldgen::config::{Scale, WorldConfig};
use nascio_worldgen::generate::generate_full;

/// A test client: the newest state from the server and the commands it sent.
struct Player {
    c: Connection,
    state: Option<State>,
    ack: Option<u32>,
    next: u32,
}

/// Connects again (a refusal is retried for 20 s).
async fn reconnect(server: &RunningServer, name: &str) -> Player {
    let start = Instant::now();
    loop {
        match connect(server.addr, &server.cert_der, name, "test-secret").await {
            Ok(c) => {
                return Player {
                    c,
                    state: None,
                    ack: None,
                    next: 0,
                };
            }
            Err(e) => {
                assert!(start.elapsed() < Duration::from_secs(20), "{e:#}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

impl Player {
    async fn new(server: &RunningServer, name: &str) -> Self {
        let c = connect(server.addr, &server.cert_der, name, "test-secret")
            .await
            .unwrap();
        Self {
            c,
            state: None,
            ack: None,
            next: 0,
        }
    }

    /// A state from the server. Steps the server took without commands are numbered after
    /// ours: the next command follows the acknowledgement.
    fn receive(&mut self, p: &PlayerState) {
        self.state = Some(p.state);
        self.ack = p.ack;
        if let Some(a) = p.ack {
            self.next = self.next.max(a + 1);
        }
    }

    /// Sends three commands (one tick of steps).
    fn send(&mut self, input: Input) {
        self.next += 3;
        self.c.send_commands(&Commands {
            last: self.next - 1,
            pitch: 0,
            inputs: vec![input; 3],
        });
    }

    /// Waits for a control message matching `f` (keeping the state fresh), at most 20 s.
    async fn wait(&mut self, mut f: impl FnMut(&ServerMsg) -> bool) -> ServerMsg {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.c.next(left).await {
                Some(Event::Msg(m)) if f(&m) => return m,
                Some(Event::Player(p)) => self.receive(&p),
                Some(Event::Closed(r)) => panic!("closed: {r}"),
                Some(_) => {}
                None => panic!("timed out"),
            }
        }
    }

    /// Keeps reading events for `ms` milliseconds, sending `input` every 50 ms.
    async fn run(&mut self, ms: u64, input: Input) {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut every = tokio::time::interval(Duration::from_millis(50));
        while Instant::now() < end {
            every.tick().await;
            self.send(input);
            while let Ok(ev) = self.c.events.try_recv() {
                if let Event::Player(p) = ev {
                    self.receive(&p);
                }
            }
        }
    }

    fn set_block(&self, pos: [i32; 3], block: u16) {
        self.c.send(ClientMsg::SetBlock {
            pos,
            block,
            cmd: self.ack,
            slot: Some(0),
        });
    }

    /// The inventory after a survival mode edit, or the refusal.
    async fn stock(&mut self, pos: [i32; 3], block: u16) -> Result<Inventory, String> {
        self.set_block(pos, block);
        match self
            .wait(|m| {
                matches!(m, ServerMsg::EditRefused { pos: p, .. } if *p == pos)
                    || matches!(m, ServerMsg::Inventory(_))
            })
            .await
        {
            ServerMsg::EditRefused { reason, .. } => Err(reason),
            ServerMsg::Inventory(inv) => Ok(inv),
            _ => unreachable!(),
        }
    }

    /// The answer to an edit: `Ok` when the block changed, `Err(reason)` when refused.
    async fn edit(&mut self, pos: [i32; 3], block: u16) -> Result<(), String> {
        self.set_block(pos, block);
        match self
            .wait(|m| {
                matches!(m, ServerMsg::EditRefused { pos: p, .. } if *p == pos)
                    || matches!(m, ServerMsg::Blocks { changes, .. } if changes.iter().any(|c| c.1 == block))
            })
            .await
        {
            ServerMsg::EditRefused { reason, .. } => Err(reason),
            _ => Ok(()),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edits_arrivals_and_flight() {
    let world = generate_full(&WorldConfig::new(42, Scale::TwentyFifth))
        .expect("world")
        .world;
    let dir = std::env::temp_dir().join(format!("nascio-rules-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        chunk_radius_m: 64,
        generation_threads: 2,
        spawn_xz: Some([0.0, 0.0]),
        open_registration: true,
        secret_login: SecretLogin::All,
        // The commands follow each other faster than a player writes.
        chat_burst: 50.0,
        ..ServerConfig::default()
    };
    let server = RunningServer::start(&world, cfg, &dir).unwrap();
    let mut a = Player::new(&server, "builder").await;
    let granite = a.c.blocks.id("granite").unwrap();
    let spawn = a.c.hello.spawn;
    let cell = |dy: i32| {
        [
            spawn[0].floor() as i32,
            spawn[1].floor() as i32 + dy,
            spawn[2].floor() as i32,
        ]
    };
    // Standing still until the server moves it (its columns are there).
    a.run(1_000, Input::default()).await;
    let here = a.state.expect("a state").pos;

    // Survival mode: a block placed must come from the inventory; one destroyed goes in it.
    let refused = a.stock(cell(3), granite).await.unwrap_err();
    assert!(refused.contains("not in the inventory"), "{refused}");
    let ground = [cell(0)[0] - 2, cell(0)[1] - 2, cell(0)[2]];
    let inv = a.stock(ground, 0).await.unwrap();
    let got = inv.slots[0].expect("the block destroyed");
    assert_eq!(got.count, 1);
    assert_ne!(got.block, 0);
    let inv = a.stock(ground, got.block).await.unwrap();
    assert_eq!(inv, Inventory::default(), "placed back");

    // God mode (console): unlimited blocks.
    assert!(server.shared.god("builder", true));
    a.wait(|m| matches!(m, ServerMsg::God(true))).await;

    // Inside the player: refused; out of reach: refused.
    let refused = a.edit(cell(1), granite).await.unwrap_err();
    assert!(refused.contains("inside a player"), "{refused}");
    let far = [cell(1)[0] + 7, cell(1)[1], cell(1)[2]];
    let refused = a.edit(far, granite).await.unwrap_err();
    assert!(refused.contains("out of reach"), "{refused}");

    // Walk east about two metres, off the spawn.
    let east = Input {
        keys: keys::FORWARD,
        yaw: Input::quantize_yaw(std::f64::consts::FRAC_PI_2),
        fly_speed: 0,
    };
    a.run(500, east).await;
    a.run(500, Input::default()).await;
    let moved = a.state.unwrap().pos;
    let dx = nascio_core::torus::delta_f64(here[0], moved[0]);
    assert!(dx > 1.2, "walked {dx} m east ({here:?} → {moved:?})");

    // Two blocks where a newcomer will stand: it is put beside them, not on top.
    let beside = |p: [f64; 3]| {
        let d = nascio_core::torus::distance_f64((p[0], p[2]), (spawn[0], spawn[2]));
        (0.9..3.0).contains(&d) && p[1] < f64::from(cell(2)[1])
    };
    for dy in [0, 1] {
        a.edit(cell(dy), granite).await.unwrap();
    }
    let mut b = Player::new(&server, "newcomer").await;
    b.run(1_500, Input::default()).await;
    let pushed = b.state.expect("a state").pos;
    assert!(
        beside(pushed),
        "beside the blocks: {pushed:?} (spawn {spawn:?})"
    );
    b.c.close();
    a.run(300, Input::default()).await;

    // One more above the head: still beside them, alive.
    a.edit(cell(2), granite).await.unwrap();
    let mut c = Player::new(&server, "unlucky").await;
    c.run(1_500, Input::default()).await;
    let out = c.state.expect("a state").pos;
    assert!(beside(out), "beside the blocks: {out:?} (spawn {spawn:?})");
    assert_eq!(c.state.unwrap().mode, Mode::Walk);

    // God mode and flight: refused to a player; granted to an administrator, flight in god
    // mode only; leaving god mode walks again; the console grants both.
    c.c.send(ClientMsg::God(true));
    c.wait(|m| matches!(m, ServerMsg::God(false))).await;
    c.c.send(ClientMsg::Fly(true));
    c.run(500, Input::default()).await;
    assert_eq!(c.state.unwrap().mode, Mode::Walk, "not an administrator");
    server.shared.accounts.set_admin("unlucky", true).unwrap();
    c.c.send(ClientMsg::Fly(true));
    c.run(500, Input::default()).await;
    assert_eq!(c.state.unwrap().mode, Mode::Walk, "not in god mode");
    c.c.send(ClientMsg::God(true));
    c.c.send(ClientMsg::Fly(true));
    c.run(500, Input::default()).await;
    assert_eq!(c.state.unwrap().mode, Mode::Fly);
    c.c.send(ClientMsg::God(false));
    c.run(500, Input::default()).await;
    assert_eq!(c.state.unwrap().mode, Mode::Walk, "god mode left");
    assert!(server.shared.fly("unlucky", true));
    c.run(500, Input::default()).await;
    assert_eq!(c.state.unwrap().mode, Mode::Fly);
    assert!(server.shared.fly("unlucky", false));
    c.run(500, Input::default()).await;
    assert_eq!(c.state.unwrap().mode, Mode::Walk);
    assert!(!server.shared.fly("nobody", true));

    // Teleportation: refused to a player, done for an administrator (chat), for another
    // player (chat, with a name) and from the console, across the seam.
    let near = |pos: [f64; 3], x: f64, z: f64| {
        torus::delta_f64(pos[0], x).abs() <= 11.0 && torus::delta_f64(pos[2], z).abs() <= 11.0
    };
    a.c.send(ClientMsg::Chat {
        text: "/teleport 300 300".into(),
    });
    let m = a
        .wait(|m| matches!(m, ServerMsg::Chat(Chat::Command(_))))
        .await;
    assert_eq!(m, ServerMsg::Chat(Chat::Command(CommandError::NotAdmin)));
    // /help lists what each may write.
    a.c.send(ClientMsg::Chat {
        text: "/help".into(),
    });
    let m = a
        .wait(|m| matches!(m, ServerMsg::Chat(Chat::Commands(_))))
        .await;
    assert_eq!(m, ServerMsg::Chat(Chat::Commands(vec!["help".into()])));
    c.c.send(ClientMsg::Chat {
        text: "/help".into(),
    });
    let m = c
        .wait(|m| matches!(m, ServerMsg::Chat(Chat::Commands(_))))
        .await;
    assert!(
        matches!(&m, ServerMsg::Chat(Chat::Commands(l)) if l.len() == 3 && l[1] == "god [on|off]" && l[2].starts_with("teleport (tp)")),
        "{m:?}"
    );
    // /god: refused to a player; toggles, or sets, god mode for an administrator.
    a.c.send(ClientMsg::Chat {
        text: "/god".into(),
    });
    let m = a
        .wait(|m| matches!(m, ServerMsg::Chat(Chat::Command(_))))
        .await;
    assert_eq!(m, ServerMsg::Chat(Chat::Command(CommandError::NotAdmin)));
    // God mode is on here (the console's flight turned it on).
    for (text, on) in [
        ("/god off", false),
        ("/god", true),
        ("/god", false),
        ("/god on", true),
        ("/god on", true),
        ("/god off", false),
        ("/god on", true),
    ] {
        c.c.send(ClientMsg::Chat { text: text.into() });
        c.wait(move |m| *m == ServerMsg::God(on)).await;
    }
    c.c.send(ClientMsg::Chat {
        text: "/god maybe".into(),
    });
    let m = c
        .wait(|m| matches!(m, ServerMsg::Chat(Chat::Command(_))))
        .await;
    assert!(matches!(
        m,
        ServerMsg::Chat(Chat::Command(CommandError::Usage(_)))
    ));
    c.c.send(ClientMsg::Chat {
        text: "/teleport 1".into(),
    });
    let m = c
        .wait(|m| matches!(m, ServerMsg::Chat(Chat::Command(_))))
        .await;
    assert!(matches!(
        m,
        ServerMsg::Chat(Chat::Command(CommandError::Usage(_)))
    ));
    // The short name.
    c.c.send(ClientMsg::Chat {
        text: "/tp 300 400".into(),
    });
    let ServerMsg::Teleported { pos } = c.wait(|m| matches!(m, ServerMsg::Teleported { .. })).await
    else {
        unreachable!()
    };
    assert!(near(pos, 300.0, 400.0), "{pos:?}");
    c.run(1_000, Input::default()).await;
    let now = c.state.unwrap().pos;
    assert!(
        near(now, 300.0, 400.0),
        "the server keeps it there: {now:?}"
    );
    c.c.send(ClientMsg::Chat {
        text: "/teleport builder 320 400 250".into(),
    });
    let ServerMsg::Teleported { pos } = a.wait(|m| matches!(m, ServerMsg::Teleported { .. })).await
    else {
        unreachable!()
    };
    assert!(near(pos, 320.0, 400.0) && pos[1] >= 239.0, "{pos:?}");
    let m = c
        .wait(|m| matches!(m, ServerMsg::Chat(Chat::Teleported { .. })))
        .await;
    assert!(matches!(m, ServerMsg::Chat(Chat::Teleported { name, .. }) if name == "builder"));
    c.c.send(ClientMsg::Chat {
        text: "/teleport nobody 1 1".into(),
    });
    let m = c
        .wait(|m| matches!(m, ServerMsg::Chat(Chat::Command(_))))
        .await;
    assert_eq!(
        m,
        ServerMsg::Chat(Chat::Command(CommandError::NotOnline("nobody".into())))
    );
    assert!(
        server
            .shared
            .teleport("unlucky", 99_999.5, 0.5, None, Asker::Console)
    );
    let ServerMsg::Teleported { pos } = c.wait(|m| matches!(m, ServerMsg::Teleported { .. })).await
    else {
        unreachable!()
    };
    assert!(near(pos, 99_999.5, 0.5), "{pos:?}");
    assert!(
        !server
            .shared
            .teleport("nobody", 1.0, 1.0, None, Asker::Console)
    );
    // From high up, the fall ends on the ground (not through it). Over a spawn site: dry land
    // whatever the seed (a fixed point may be at sea).
    let sh = &server.shared;
    // (The server draws no site with a fixed point: draw one here, as it would.)
    let terrain = Terrain::from_world(&world, GenConfig::standard().voxel).expect("terrain");
    let rules = Rules {
        max_elevation_m: 1_000.0,
        polar_s_m: world.config.astro.s_clear,
    };
    let site = draw_sites(&terrain, world.config.seed.value(), 1, rules).expect("a site")[0];
    let (sx, sz) = (f64::from(site.x) + 0.5, f64::from(site.z) + 0.5);
    assert!(sh.teleport("unlucky", sx, sz, None, Asker::Console));
    let ServerMsg::Teleported { pos: ground } =
        c.wait(|m| matches!(m, ServerMsg::Teleported { .. })).await
    else {
        unreachable!()
    };
    assert!(sh.teleport("unlucky", sx, sz, Some(1_500.0), Asker::Console));
    c.wait(|m| matches!(m, ServerMsg::Teleported { .. })).await;
    c.run(25_000, Input::default()).await;
    let landed = c.state.unwrap();
    assert!(
        (landed.pos[1] - ground[1]).abs() < 1.0 && landed.on_ground,
        "ground {ground:?}, landed {:?}",
        landed.pos
    );

    // God mode and flight come back with an administrator, not once the status is gone.
    assert!(server.shared.fly("unlucky", true));
    c.run(500, Input::default()).await;
    assert_eq!(c.state.unwrap().mode, Mode::Fly);
    c.c.close();
    let mut c = reconnect(&server, "unlucky").await;
    c.wait(|m| *m == ServerMsg::God(true)).await;
    c.run(500, Input::default()).await;
    assert_eq!(c.state.unwrap().mode, Mode::Fly, "flight kept");
    // A connection that takes the place of one still open (a client that crashed without
    // `Bye`) comes in at once, where the former was, in the same modes.
    let was = c.state.unwrap().pos;
    let mut c = Player::new(&server, "unlucky").await;
    c.wait(|m| *m == ServerMsg::God(true)).await;
    c.run(500, Input::default()).await;
    let now = c.state.unwrap();
    assert_eq!(now.mode, Mode::Fly, "flight kept over a takeover");
    assert!(
        near(now.pos, was[0], was[2]),
        "{:?} instead of {was:?}",
        now.pos
    );
    server.shared.accounts.set_admin("unlucky", false).unwrap();
    c.c.close();
    let mut c = reconnect(&server, "unlucky").await;
    c.run(1_000, Input::default()).await;
    assert_eq!(
        c.state.unwrap().mode,
        Mode::Walk,
        "no more an administrator"
    );

    let stats = server.stats.lock().unwrap().clone();
    assert_eq!(stats.deaths, 0);
    a.c.close();
    c.c.close();
    server.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
