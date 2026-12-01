//! Headless bots against a running server: each connects, receives the columns around the
//! spawn (full and far, at the level of their ring) and reports when it holds all of them.
//! The seed of the load test (S6).
//!
//! With `--cache <dir>`, each bot keeps the columns it receives in `<dir>/bot<k>/` (the
//! client's disk cache): a second run at the same place takes them from there.
//!
//! With `--walk`, the bots then walk in circles from their spawn for `--hold` seconds
//! (commands sent at 20 Hz, moved by the server), to be seen in the viewer (`--connect`).
//!
//! With `--fly <m/s>`, the bots then fly straight to +x for `--hold` seconds (the server
//! must have put them in flight: console `admin botK on`, `fly botK on`) and report, for
//! the columns that came within range during the flight, how long each waited by its angle
//! to the motion (full columns from the full ring, far ones from the view radius).
//!
//! ```text
//! cargo run -p nascio-server --release -- out/world-nascio_dev_2026 --bind 127.0.0.1:7777 --open-registration
//! cargo run -p nascio-tools --release --bin netbot -- 127.0.0.1:7777 out/world-nascio_dev_2026/server/cert.der --bots 4
//! ```

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser;
use nascio_client::net::{CacheOptions, connect_cached};
use nascio_client::{Auth, Event, Mirror};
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
    /// Fly straight to +x at this speed once the columns are in, m/s.
    #[arg(long)]
    fly: Option<f64>,
    /// Seconds of walking or flying.
    #[arg(long, default_value_t = 60.0)]
    hold: f64,
    /// Disk cache of the columns, one folder per bot inside.
    #[arg(long)]
    cache: Option<PathBuf>,
    /// Size cap of each bot's column cache, MB.
    #[arg(long, default_value_t = 2048)]
    cache_mb: u64,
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
        let (walk, hold, fly) = (cli.walk, cli.hold, cli.fly);
        let cache = cli.cache.as_ref().map(|d| CacheOptions {
            root: d.join(format!("bot{k}")),
            column_bytes: cli.cache_mb << 20,
        });
        tasks.push(tokio::spawn(async move {
            let start = Instant::now();
            let auth = Auth::Secret("netbot-dev-secret".into());
            let mut c = connect_cached(cli.addr, &cert, &format!("bot{k}"), auth, cache).await?;
            let connected = start.elapsed().as_secs_f64();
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
            let (mut chunks, mut far_chunks) = (0usize, 0usize);
            // Arrival time of every column, s.
            let mut arrivals = Vec::with_capacity(want);
            // Arrival time of the columns in front of the gaze (heading 0 looks to −z), s.
            let mut seen = Vec::new();
            let spawn_col = (
                (c.hello.spawn[0] / 32.0).floor() as i32,
                (c.hello.spawn[2] / 32.0).floor() as i32,
            );
            let ahead = |cx: i32, cz: i32| {
                let dx = f64::from(nascio_core::torus::delta_chunks(spawn_col.0, cx));
                let dz = f64::from(nascio_core::torus::delta_chunks(spawn_col.1, cz));
                // Within 45° of −z.
                -dz > 0.0 && dx.abs() <= -dz
            };
            let want_seen = (-r..=r)
                .flat_map(|dz| (-r..=r).map(move |dx| (dx, dz)))
                .filter(|&(dx, dz)| dx * dx + dz * dz <= r * r && level_of(&rings, dx, dz).is_some())
                .filter(|&(dx, dz)| -dz > 0 && dx.abs() <= -dz)
                .count();
            while m.len() + m.far_len() < want && start.elapsed().as_secs_f64() < timeout {
                match c.next(Duration::from_millis(500)).await {
                    Some(Event::Column(col)) => {
                        chunks += col.chunks.len();
                        if ahead(col.cx, col.cz) {
                            seen.push(start.elapsed().as_secs_f64());
                        }
                        m.column(*col);
                        arrivals.push(start.elapsed().as_secs_f64());
                    }
                    Some(Event::Far(f)) => {
                        far_chunks += f.chunks.len();
                        if ahead(f.cx, f.cz) {
                            seen.push(start.elapsed().as_secs_f64());
                        }
                        m.far_column(*f);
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
            {
                let at = |q: f64| {
                    let i = ((want_seen as f64 * q).ceil() as usize).max(1) - 1;
                    seen.get(i).map_or("-".to_owned(), |s| format!("{s:.1}"))
                };
                println!(
                    "bot{k} columns within 45 deg of the gaze ({want_seen}): 50 % at {} s, 90 % at {}, 100 % at {}",
                    at(0.5),
                    at(0.9),
                    at(1.0)
                );
            }
            let bytes = c.column_bytes.load(std::sync::atomic::Ordering::Relaxed);
            let far_bytes = c.far_bytes.load(std::sync::atomic::Ordering::Relaxed);
            let (full_heap, arrays) = m.heap_bytes();
            println!(
                "bot{k} mirror: full columns' chunks {:.0} MB ({arrays} chunks with blocks of their own)",
                full_heap as f64 / 1e6
            );
            let (far_held, far_heap) = (m.far_len(), m.far_heap_bytes());
            if c.caches_columns() {
                let s = &c.cache_stats;
                let load = |a: &std::sync::atomic::AtomicU64| {
                    a.load(std::sync::atomic::Ordering::Relaxed)
                };
                println!(
                    "bot{k} disk cache: {} columns announced in {connected:.2} s, {} taken from the disk ({:.1} MB), {} missing",
                    load(&s.announced),
                    load(&s.hits),
                    load(&s.hit_bytes) as f64 / 1e6,
                    load(&s.misses)
                );
            }
            if let Some(speed) = fly {
                let full_m = rings
                    .iter()
                    .find(|r| r.cell == FULL)
                    .map_or(0.0, |r| f64::from(r.until_m));
                let view_m = f64::from(c.hello.chunk_radius_m);
                let report = fly_straight(&mut c, speed, hold, full_m, view_m).await;
                for line in report {
                    println!("bot{k} {line}");
                }
            } else if walk {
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

/// Flies straight to +x at `speed` m/s for `hold` s; returns the report of the waits of the
/// columns that came within range during the flight (see the module).
async fn fly_straight(
    c: &mut nascio_client::Connection,
    speed: f64,
    hold: f64,
    full_m: f64,
    view_m: f64,
) -> Vec<String> {
    use std::collections::BTreeMap;
    let begin = Instant::now();
    let mut every = tokio::time::interval(Duration::from_millis(50));
    let mut last = 2u32;
    // The bot's positions (s, x, z), and the first arrival of each column at each level.
    let mut track: Vec<(f64, f64, f64)> = Vec::new();
    let mut got: BTreeMap<(i32, i32, bool), f64> = BTreeMap::new();
    let step = Input {
        keys: keys::FORWARD,
        yaw: Input::quantize_yaw(std::f64::consts::FRAC_PI_2),
        fly_speed: (speed * 10.0).round().min(f64::from(u16::MAX)) as u16,
    };
    while begin.elapsed().as_secs_f64() < hold {
        every.tick().await;
        c.send_commands(&Commands {
            last,
            pitch: quantize_pitch(0.0),
            inputs: vec![step; 3],
        });
        last += 3;
        while let Ok(ev) = c.events.try_recv() {
            let t = begin.elapsed().as_secs_f64();
            match ev {
                Event::Player(p) => {
                    if let Some(a) = p.ack {
                        last = last.max(a + 3);
                    }
                    track.push((t, p.state.pos[0], p.state.pos[2]));
                }
                Event::Column(col) => {
                    got.entry((col.cx, col.cz, true)).or_insert(t);
                }
                Event::Far(f) => {
                    got.entry((f.cx, f.cz, false)).or_insert(t);
                }
                _ => {}
            }
        }
    }
    let Some(&(_, x0, z0)) = track.first() else {
        return vec!["no state received: is the bot flying?".into()];
    };
    let &(t1, x1, _) = track.last().expect("a state");
    let flown = nascio_core::torus::delta_f64(x0, x1);
    let mut lines = vec![format!(
        "flew {flown:.0} m in {t1:.1} s ({:.1} m/s)",
        flown / t1.max(1e-3)
    )];
    // For each column, the first sample within `radius` (none at the start): its entry.
    let entries = |radius: f64, full: bool| {
        let mut out = Vec::new();
        let r = ((radius + flown.abs()) / 32.0).ceil() as i32 + 2;
        let (bcx, bcz) = ((x0 / 32.0).floor() as i32, (z0 / 32.0).floor() as i32);
        for dz in -r..=r {
            for dx in -r..=r + (flown / 32.0).ceil() as i32 {
                let (cx, cz) = (bcx + dx, bcz + dz);
                let (mx, mz) = (f64::from(cx) * 32.0 + 16.0, f64::from(cz) * 32.0 + 16.0);
                let near = |&(_, x, z): &(f64, f64, f64)| {
                    nascio_core::torus::delta_f64(x, mx).hypot(nascio_core::torus::delta_f64(z, mz))
                        <= radius
                };
                if near(&track[0]) {
                    continue;
                }
                let Some(&(te, x, z)) = track.iter().find(|s| near(s)) else {
                    continue;
                };
                // Angle to the motion (+x) at the entry, degrees.
                let a = nascio_core::torus::delta_f64(z, mz)
                    .abs()
                    .atan2(nascio_core::torus::delta_f64(x, mx))
                    .to_degrees();
                let key = (
                    cx.rem_euclid(nascio_core::consts::CHUNKS_PER_AXIS),
                    cz.rem_euclid(nascio_core::consts::CHUNKS_PER_AXIS),
                    full,
                );
                out.push((a, te, got.get(&key).copied()));
            }
        }
        out
    };
    for (name, radius, full) in [("full", full_m, true), ("far", view_m, false)] {
        if radius <= 0.0 {
            continue;
        }
        let e = entries(radius, full);
        for (lo, hi) in [(0.0, 30.0), (30.0, 60.0), (60.0, 90.0)] {
            let mut waits: Vec<f64> = Vec::new();
            let mut missing = 0;
            for &(_, te, at) in e.iter().filter(|e| e.0 >= lo && e.0 < hi) {
                match at {
                    Some(at) => waits.push((at - te).max(0.0)),
                    None => missing += 1,
                }
            }
            if waits.is_empty() && missing == 0 {
                continue;
            }
            waits.sort_by(f64::total_cmp);
            let mean = waits.iter().sum::<f64>() / waits.len().max(1) as f64;
            let p95 = waits
                .get((waits.len() as f64 * 0.95) as usize)
                .copied()
                .unwrap_or(f64::NAN);
            lines.push(format!(
                "{name} columns entering at {lo:.0}-{hi:.0} deg: {} in, wait mean {mean:.2} s, p95 {p95:.2} s, {missing} not in at the end",
                waits.len()
            ));
        }
    }
    lines
}
