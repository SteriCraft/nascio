//! Headless bots against a running server: each connects, receives the columns around the
//! spawn (full and far, at the level of their ring) and reports when it holds all of them.
//! The seed of the load test (S6).
//!
//! With `--walk`, the bots then walk in circles from their spawn for `--hold` seconds
//! (commands sent at 20 Hz, moved by the server), to be seen in the viewer (`--connect`).
//!
//! ```text
//! cargo run -p nascio-server --release -- out/m7/world-42 --bind 127.0.0.1:7777 --open-registration
//! cargo run -p nascio-tools --release --bin netbot -- 127.0.0.1:7777 out/m7/world-42/server/cert.der --bots 4
//! ```

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser;
use nascio_client::{Event, Mirror, connect};
use nascio_physics::{Input, keys};
use nascio_protocol::entity::quantize_pitch;
use nascio_protocol::far::{FULL, level_of};
use nascio_protocol::messages::ServerMsg;
use nascio_protocol::player::Commands;

#[derive(Parser)]
#[command(name = "netbot", about = "Nascio headless bots")]
struct Cli {
    addr: std::net::SocketAddr,
    /// Server certificate (DER), pinned.
    cert: PathBuf,
    #[arg(long, default_value_t = 1)]
    bots: usize,
    /// Give up after this many seconds.
    #[arg(long, default_value_t = 120.0)]
    timeout: f64,
    /// Walk in circles once the columns are in.
    #[arg(long)]
    walk: bool,
    /// Seconds of walking.
    #[arg(long, default_value_t = 60.0)]
    hold: f64,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cert = std::fs::read(&cli.cert).map_err(|e| {
        anyhow::anyhow!(
            "server certificate {}: {e} (copy the server's <data>/server/cert.der here)",
            cli.cert.display()
        )
    })?;
    let mut tasks = Vec::new();
    for k in 0..cli.bots {
        let cert = cert.clone();
        let timeout = cli.timeout;
        let (walk, hold) = (cli.walk, cli.hold);
        tasks.push(tokio::spawn(async move {
            let start = Instant::now();
            let mut c = connect(cli.addr, &cert, &format!("bot{k}"), "netbot-dev-secret").await?;
            let r = c.hello.chunk_radius_m.div_ceil(32) as i32;
            let rings = c.hello.rings.clone();
            let levels: Vec<u8> = (-r..=r)
                .flat_map(|dz| (-r..=r).map(move |dx| (dx, dz)))
                .filter(|&(dx, dz)| dx * dx + dz * dz <= r * r)
                .filter_map(|(dx, dz)| level_of(&rings, dx, dz))
                .collect();
            let want = levels.len();
            let want_full = levels.iter().filter(|&&l| l == FULL).count();
            let mut m = Mirror::default();
            // Far columns held, and their chunks and memory (decoded cells).
            let mut far = std::collections::BTreeMap::new();
            let mut chunks = 0usize;
            // Arrival time of every column, s.
            let mut arrivals = Vec::with_capacity(want);
            while m.len() + far.len() < want && start.elapsed().as_secs_f64() < timeout {
                match c.next(Duration::from_millis(500)).await {
                    Some(Event::Column(col)) => {
                        chunks += col.chunks.len();
                        far.remove(&(col.cx, col.cz));
                        m.column(*col);
                        arrivals.push(start.elapsed().as_secs_f64());
                    }
                    Some(Event::Far(f)) => {
                        m.forget(&[[f.cx, f.cz]]);
                        let heap: usize = f.chunks.iter().map(|(_, c)| c.heap_bytes()).sum();
                        far.insert((f.cx, f.cz), (f.chunks.len(), heap));
                        arrivals.push(start.elapsed().as_secs_f64());
                    }
                    Some(Event::Msg(ServerMsg::Blocks {
                        chunk,
                        lsn,
                        changes,
                    })) => {
                        m.blocks(chunk, lsn, changes);
                    }
                    Some(Event::Closed(r)) => anyhow::bail!("closed: {r}"),
                    _ => {}
                }
            }
            let t = start.elapsed();
            let bytes = c.column_bytes.load(std::sync::atomic::Ordering::Relaxed);
            let far_bytes = c.far_bytes.load(std::sync::atomic::Ordering::Relaxed);
            let far_held = far.len();
            let (far_chunks, far_heap) = far
                .values()
                .fold((0, 0), |a: (usize, usize), v| (a.0 + v.0, a.1 + v.1));
            if walk {
                // One turn in 10 s, alternate directions (a circle of about 7 m at walking
                // speed, from where the server has the bot).
                let sense = if k % 2 == 0 { 1.0 } else { -1.0 };
                // Walks along the tangent, three steps every 50 ms; the server moves it
                // (chantier 5.3).
                let begin = Instant::now();
                let mut every = tokio::time::interval(Duration::from_millis(50));
                let mut last = 2u32;
                while begin.elapsed().as_secs_f64() < hold {
                    every.tick().await;
                    let a = sense * begin.elapsed().as_secs_f64() * std::f64::consts::TAU / 10.0;
                    // Direction of motion on the circle, as (dx, dz).
                    let dir = [-sense * a.sin(), sense * a.cos()];
                    let step = Input {
                        keys: keys::FORWARD,
                        yaw: Input::quantize_yaw(dir[0].atan2(-dir[1])),
                        fly_speed: 0,
                    };
                    c.send_commands(&Commands {
                        last,
                        pitch: quantize_pitch(0.0),
                        inputs: vec![step; 3],
                    });
                    last += 3;
                    // Steps the server took without commands are numbered after ours: the
                    // next commands follow its acknowledgement.
                    while let Ok(ev) = c.events.try_recv() {
                        if let nascio_client::Event::Player(p) = ev
                            && let Some(a) = p.ack
                        {
                            last = last.max(a + 3);
                        }
                    }
                }
            }
            c.close();
            let full = (m.len(), want_full, chunks, bytes);
            let far = (far_held, want - want_full, far_chunks, far_bytes, far_heap);
            Ok::<_, anyhow::Error>((k, full, far, want, arrivals, t))
        }));
    }
    for t in tasks {
        let (
            k,
            (got, want_full, chunks, bytes),
            (got_far, want_far, far_chunks, far_bytes, far_heap),
            want,
            arrivals,
            all,
        ) = t.await??;
        // Time by which a share of the wanted columns had arrived.
        let at = |q: f64| {
            let i = ((want as f64 * q).ceil() as usize).max(1) - 1;
            arrivals
                .get(i)
                .map_or("-".to_owned(), |s| format!("{s:.1}"))
        };
        let all = all.as_secs_f64();
        let total = (bytes + far_bytes) as f64;
        println!(
            "bot{k}: full {got}/{want_full} ({chunks} chunks, {:.1} MB, {:.0} B per column), far {got_far}/{want_far} ({far_chunks} chunks, {:.1} MB, {:.0} B per column, {:.1} MB of cells decoded) in {all:.1} s, {:.2} MB/s; 10 % at {} s, 50 % at {}, 90 % at {}, 100 % at {}",
            bytes as f64 / 1e6,
            bytes as f64 / got.max(1) as f64,
            far_bytes as f64 / 1e6,
            far_bytes as f64 / got_far.max(1) as f64,
            far_heap as f64 / 1e6,
            total / 1e6 / all.max(1e-3),
            at(0.1),
            at(0.5),
            at(0.9),
            at(1.0)
        );
    }
    // Linux only: the peak, reached while every bot held its decoded mirror.
    let rss = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmHWM:").map(|v| v.trim().to_owned()))
        });
    if let Some(rss) = rss {
        println!("peak resident memory of netbot: {rss}");
    }
    Ok(())
}
