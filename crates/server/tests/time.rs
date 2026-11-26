//! The game time is the server's: a client connected while the administrator sets it sees
//! the same instant (its clock offset measured by the probes), then real time again.

use std::time::{Duration, Instant};

use nascio_client::connect;
use nascio_core::{GameTime, TimeFlow};
use nascio_server::config::SecretLogin;
use nascio_server::{RunningServer, ServerConfig};
use nascio_worldgen::config::{Scale, WorldConfig};
use nascio_worldgen::generate::generate_full;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clients_follow_the_server_time() {
    let world = generate_full(&WorldConfig::new(42, Scale::TwentyFifth))
        .expect("world")
        .world;
    let clock = world.config.clock;
    let dir = std::env::temp_dir().join(format!("nascio-time-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        chunk_radius_m: 64,
        generation_threads: 2,
        open_registration: true,
        secret_login: SecretLogin::All,
        ..ServerConfig::default()
    };
    let server = RunningServer::start(&world, cfg, &dir).unwrap();
    let paused = TimeFlow::set(GameTime::from_seconds(1_234.0), 0, 0.0);
    server.shared.set_time(paused);

    // Set before the connection: in the hello.
    let mut c = connect(server.addr, &server.cert_der, "watcher", "test-secret")
        .await
        .unwrap();
    assert_eq!(c.hello.time, paused);
    assert_eq!(c.time.now(&clock).seconds(), 1_234.0);

    // Set while connected: a `Time` message, read by the connection itself.
    let fast = TimeFlow::set(
        GameTime::from_seconds(50_000.0),
        nascio_server::net::unix_ms(),
        3_600.0,
    );
    server.shared.set_time(fast);
    let end = Instant::now() + Duration::from_secs(10);
    while c.time.flow() != fast {
        assert!(Instant::now() < end, "the time did not come");
        let _ = c.next(Duration::from_millis(50)).await;
    }
    // Same clock on both sides here: the offset is a few ms, the instants agree.
    let server_now = fast.at(&clock, nascio_server::net::unix_ms()).seconds();
    let client_now = c.time.now(&clock).seconds();
    assert!(
        (server_now - client_now).abs() < 3_600.0 * 0.2,
        "{server_now} {client_now}"
    );

    server.shared.set_time(TimeFlow::Real);
    let end = Instant::now() + Duration::from_secs(10);
    while c.time.flow() != TimeFlow::Real {
        assert!(Instant::now() < end, "real time did not come back");
        let _ = c.next(Duration::from_millis(50)).await;
    }
    assert!(
        c.time.offset_ms().abs() < 1_000,
        "offset {}",
        c.time.offset_ms()
    );
    server.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
