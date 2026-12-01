//! Connections: handshake on the control stream, then three tasks per player — reader of the
//! control stream, writer of the control stream, and the column streamer (closest columns
//! first, within the radius, under the byte budget of the client).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use nascio_chunk::horizon::MAX_LEVELS;
use nascio_core::TimeFlow;
use nascio_core::ahead::{Ahead, Steer};
use nascio_core::consts::{CHUNK_SIZE, WORLD_SIZE_F64};
use nascio_core::torus;
use nascio_protocol::UniKind;
use nascio_protocol::entity::pitch_radians;
use nascio_protocol::far::{self, FULL, Ring};
use nascio_protocol::frame::{Deframer, MAX_CONTROL_FRAME, frame};
use nascio_protocol::horizon::MAX_TILES_PER_REQUEST;
use nascio_protocol::messages::{
    Auth, CachedColumn, Chat, ClientMsg, CommandError, HAVE_WAIT_MS, MAX_CACHED_PER_MSG,
    MAX_CHAT_CHARS, ServerHello, ServerMsg, from_bytes, to_bytes,
};
use nascio_protocol::player::{Commands, InputQueue};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::accounts::{Accounts, Login, load_inventory};
use crate::columns::{ColumnCache, wrap_column};
use crate::config::{SecretLogin, ServerConfig};
use crate::security::{AbuseLog, Bucket, LoginGuard, Overrun};
use crate::sim::{Input, MAX_QUEUED_COMMANDS, PlayerLink, View};
use crate::teleport::{Asker, Teleport};

/// What every connection needs.
pub struct Shared {
    pub cfg: ServerConfig,
    /// Seed of the world served (its text).
    pub seed: String,
    /// The world's clock (real time to game time).
    pub clock: nascio_core::GameClock,
    pub hello: ServerHello,
    pub cache: Arc<ColumnCache>,
    /// Horizon tiles, shared by every client.
    pub tiles: Arc<crate::horizon::TileCache>,
    /// `WorldSky`, compressed, built at start.
    pub sky: Arc<[u8]>,
    pub inputs: Mutex<Sender<Input>>,
    pub next_id: AtomicU32,
    pub online: AtomicU32,
    /// Column bytes sent (statistics), full and far columns.
    pub sent_bytes: AtomicU64,
    pub sent_columns: AtomicU64,
    pub sent_far: AtomicU64,
    /// Columns the clients took from their disk cache (`Kept`), full and far.
    pub kept_columns: AtomicU64,
    /// Columns built in advance ([`crate::prefetch`]).
    pub prefetched: AtomicU64,
    /// `WorldSky` and horizon tiles sent (statistics; the client cache test reads them).
    pub sent_skies: AtomicU64,
    pub sent_tiles: AtomicU64,
    pub accounts: Arc<Accounts>,
    /// Secret hashes computed at once (`account_hash_concurrency`).
    pub hashing: tokio::sync::Semaphore,
    pub abuse: Arc<AbuseLog>,
    pub logins: LoginGuard,
    /// Checks the site's tokens (`None`: no `site_public_key`, tokens refused).
    pub tokens: Option<crate::token::Verifier>,
    /// Players online, by account name.
    pub sessions: Mutex<BTreeMap<String, Session>>,
    /// Spawn sites and the points of the accounts.
    pub spawns: Arc<crate::spawn::Spawns>,
    /// How the game time runs (real time unless the administrator set it; not saved: real
    /// time again at the next start).
    pub time: Mutex<TimeFlow>,
}

/// A player online.
pub struct Session {
    pub id: u32,
    pub ip: IpAddr,
    pub link: Arc<PlayerLink>,
    conn: quinn::Connection,
    /// Banned: its departure gets no "left" line (the ban has its own).
    quiet: AtomicBool,
}

impl Shared {
    /// Players online: name, id, position.
    pub fn list(&self) -> Vec<(String, u32, [f64; 3])> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(n, s)| {
                let v = s.link.view.lock().unwrap_or_else(|e| e.into_inner()).pos;
                (n.clone(), s.id, v)
            })
            .collect()
    }

    /// Kicks a player (told why, then disconnected); false if not online.
    pub fn kick(&self, name: &str, reason: &str) -> bool {
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = sessions.get(name) else {
            return false;
        };
        let _ = s.link.out.send(ServerMsg::Kick {
            reason: reason.to_owned(),
        });
        let (conn, reason) = (s.conn.clone(), reason.to_owned());
        tokio::spawn(async move {
            // Time for the message to leave.
            tokio::time::sleep(Duration::from_millis(200)).await;
            conn.close(2u32.into(), reason.as_bytes());
        });
        true
    }

    /// Bans an account (`until`: `None` is permanent) and kicks it if online; gives the ban
    /// and whether the player was kicked.
    pub fn ban(
        &self,
        name: &str,
        until_unix_ms: Option<i64>,
        reason: &str,
    ) -> anyhow::Result<(crate::accounts::Ban, bool)> {
        let now = unix_ms();
        let ban = self.accounts.ban(name, until_unix_ms, reason, now)?;
        if let Some(s) = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
        {
            s.quiet.store(true, Ordering::Relaxed);
        }
        let kicked = self.kick(name, &ban.message(now));
        self.broadcast(&ServerMsg::Chat(Chat::Banned(name.to_owned())));
        Ok((ban, kicked))
    }

    /// Sends a message to every player online.
    pub fn broadcast(&self, msg: &ServerMsg) {
        for s in self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            let _ = s.link.out.send(msg.clone());
        }
    }

    /// How the game time runs now.
    pub fn time(&self) -> TimeFlow {
        *self.time.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The game time now.
    pub fn now(&self) -> nascio_core::GameTime {
        self.time().at(&self.clock, unix_ms())
    }

    /// Sets the time of day at λ = 0 (fraction of the day, `[0, 1)`) on the current game
    /// day, for every player. As on the window's map, a set time keeps running at its rate
    /// and real time stops there (paused). Returns the new time.
    pub fn set_time_of_day(&self, frac: f64) -> nascio_core::GameTime {
        let flow = self.time();
        let now_ms = unix_ms();
        let day = flow.at(&self.clock, now_ms).day_index();
        let t = nascio_core::GameTime::from_seconds(
            (day as f64 + frac.clamp(0.0, 1.0)) * nascio_core::consts::SECONDS_PER_DAY,
        );
        let rate = match flow {
            TimeFlow::Real => 0.0,
            f => f.rate(),
        };
        self.set_time(TimeFlow::set(t, now_ms, rate));
        t
    }

    /// Sets how the game time runs, for the server and every player.
    pub fn set_time(&self, flow: TimeFlow) {
        let mut t = self.time.lock().unwrap_or_else(|e| e.into_inner());
        if *t != flow {
            *t = flow;
            self.broadcast(&ServerMsg::Time(flow));
        }
    }

    /// An administrator's line for everyone (`[Admin]: <text>` on their screens).
    pub fn announce(&self, text: &str) {
        self.broadcast(&ServerMsg::Chat(Chat::Admin(chat_text(text))));
    }

    /// An administrator's line for one player only; false if not online.
    pub fn tell(&self, name: &str, text: &str) -> bool {
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = sessions.get(name) else {
            return false;
        };
        let _ = s
            .link
            .out
            .send(ServerMsg::Chat(Chat::Admin(chat_text(text))));
        true
    }

    /// Flight on or off for a player online (console); flight puts it in god mode. False if
    /// not online.
    pub fn fly(&self, name: &str, on: bool) -> bool {
        let Some(id) = self.session_id(name) else {
            return false;
        };
        if on {
            self.input(Input::Msg(id, ClientMsg::God(true)));
        }
        self.input(Input::Msg(id, ClientMsg::Fly(on)));
        true
    }

    /// Teleports a player online to `(x, z)`, at height `y` or on the surface (console, or an
    /// administrator in the chat); false if not online. How it went is told to `by`.
    pub fn teleport(&self, name: &str, x: f64, z: f64, y: Option<f64>, by: Asker) -> bool {
        let Some(id) = self.session_id(name) else {
            return false;
        };
        self.input(Input::Teleport(id, Teleport { x, z, y, by }));
        true
    }

    /// God mode on or off for a player online (console); false if not online.
    pub fn god(&self, name: &str, on: bool) -> bool {
        let Some(id) = self.session_id(name) else {
            return false;
        };
        self.input(Input::Msg(id, ClientMsg::God(on)));
        true
    }

    fn session_id(&self, name: &str) -> Option<u32> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .map(|s| s.id)
    }

    fn input(&self, i: Input) {
        let _ = self
            .inputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(i);
    }
}

/// Runs a command written in the chat by the player of `link` (`name`), the `/` removed;
/// some answer with a chat line for the player alone.
fn chat_command(
    shared: &Shared,
    link: &PlayerLink,
    name: &str,
    line: &str,
) -> Result<Option<Chat>, CommandError> {
    let id = link.id;
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.first().copied() {
        Some("help") => {
            let mut commands = vec!["help".to_owned()];
            if shared.accounts.is_admin(name) {
                commands.push(GOD_HELP.to_owned());
                commands.push(TELEPORT_HELP.to_owned());
            }
            Ok(Some(Chat::Commands(commands)))
        }
        Some("god") => {
            // The administrator status is read at each request (`admin <name> on` in the
            // console counts at once).
            if !shared.accounts.is_admin(name) {
                return Err(CommandError::NotAdmin);
            }
            let on = match words[1..] {
                [] => !link.god.load(Ordering::Relaxed),
                ["on"] => true,
                ["off"] => false,
                _ => return Err(CommandError::Usage(GOD_HELP.to_owned())),
            };
            shared.input(Input::Msg(id, ClientMsg::God(on)));
            Ok(None)
        }
        Some("teleport" | "tp") => {
            if !shared.accounts.is_admin(name) {
                return Err(CommandError::NotAdmin);
            }
            let (who, x, z, y) = crate::teleport::parse(&words[1..])
                .ok_or_else(|| CommandError::Usage(TELEPORT_USAGE.to_owned()))?;
            let who = who.unwrap_or(name);
            if shared.teleport(who, x, z, y, Asker::Player(id)) {
                Ok(None)
            } else {
                Err(CommandError::NotOnline(who.to_owned()))
            }
        }
        Some(c) => Err(CommandError::Unknown(c.to_owned())),
        None => Err(CommandError::Unknown(String::new())),
    }
}

/// How to write the teleportation in the chat.
const TELEPORT_USAGE: &str = "teleport [name] <x> <z> [y]";
/// How to write god mode in the chat (and its line in `/help`): no argument toggles it.
const GOD_HELP: &str = "god [on|off]";
/// `/teleport` in the list of `/help`, with its alias.
const TELEPORT_HELP: &str = "teleport (tp) [name] <x> <z> [y]";

/// A chat line as sent: control characters removed, spaces trimmed, at most
/// [`MAX_CHAT_CHARS`] characters.
pub fn chat_text(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_CHAT_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

pub fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Accepts connections until the endpoint closes.
pub async fn accept_loop(endpoint: quinn::Endpoint, shared: Arc<Shared>) {
    while let Some(incoming) = endpoint.accept().await {
        let shared = shared.clone();
        tokio::spawn(async move {
            if let Err(e) = connection(incoming, shared).await {
                crate::say_err!("connection: {e:#}");
            }
        });
    }
}

async fn read_frame(
    recv: &mut quinn::RecvStream,
    de: &mut Deframer,
    buf: &mut [u8],
) -> anyhow::Result<Option<Vec<u8>>> {
    loop {
        if let Some(f) = de.next_frame()? {
            return Ok(Some(f));
        }
        match recv.read(buf).await {
            Ok(Some(n)) => de.push(&buf[..n]),
            Ok(None) => return Ok(None),
            // The client closed the connection: a normal end.
            Err(quinn::ReadError::ConnectionLost(
                quinn::ConnectionError::ApplicationClosed(_)
                | quinn::ConnectionError::LocallyClosed,
            )) => {
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        }
    }
}

async fn connection(incoming: quinn::Incoming, shared: Arc<Shared>) -> anyhow::Result<()> {
    let conn = incoming.await?;
    let (mut send, mut recv) = tokio::time::timeout(Duration::from_secs(10), conn.accept_bi())
        .await
        .context("no control stream")??;
    let mut de = Deframer::new(MAX_CONTROL_FRAME);
    let mut buf = vec![0u8; 16 << 10];
    let first = tokio::time::timeout(
        Duration::from_secs(10),
        read_frame(&mut recv, &mut de, &mut buf),
    )
    .await
    .context("no hello")??
    .context("closed before hello")?;
    let hello = match from_bytes::<ClientMsg>(&first)? {
        ClientMsg::Hello(h) => h,
        m => bail!("unexpected first message {m:?}"),
    };
    let refuse = if hello.protocol != nascio_protocol::PROTOCOL_VERSION {
        Some(format!(
            "protocol {} (server: {})",
            hello.protocol,
            nascio_protocol::PROTOCOL_VERSION
        ))
    } else if shared.online.load(Ordering::Relaxed) as usize >= shared.cfg.max_players {
        Some("server full".to_owned())
    } else {
        None
    };
    let ip = conn.remote_address().ip();
    let refuse = match refuse {
        Some(r) => Some(r),
        None => login(&shared, ip, &hello.name, &hello.auth).await.err(),
    };
    // The player's point (drawn at the first login).
    let (home, refuse) = match refuse {
        Some(r) => (None, Some(r)),
        None => match shared.spawns.of(&shared.accounts, &hello.name) {
            Ok(h) => (Some(h), None),
            Err(e) => {
                crate::say_err!("spawn point of {}: {e:#}", hello.name);
                (None, Some("no spawn point: try again later".to_owned()))
            }
        },
    };
    if let Some(reason) = refuse {
        send.write_all(&frame(&to_bytes(&ServerMsg::Refused {
            reason: reason.clone(),
        })?))
        .await?;
        let _ = send.finish();
        tokio::time::sleep(Duration::from_millis(200)).await;
        conn.close(1u32.into(), reason.as_bytes());
        return Ok(());
    }
    let home = home.expect("a point when not refused");
    // Back where it left, alive; otherwise at its point.
    let last = shared.accounts.last(&hello.name);
    let names: Vec<String> = shared.hello.blocks.iter().map(|b| b.name.clone()).collect();
    let inventory = load_inventory(&shared.accounts.inventory(&hello.name), &names);
    let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let name = hello.name.clone();
    let mut sh = shared.hello.clone();
    sh.player = id;
    sh.server_unix_ms = unix_ms();
    sh.time = shared.time();
    sh.spawn = last.unwrap_or(home.pos);
    sh.admin = shared.accounts.is_admin(&name);
    send.write_all(&frame(&to_bytes(&ServerMsg::Hello(Box::new(sh.clone())))?))
        .await?;
    let (out, mut out_rx) = mpsc::unbounded_channel::<ServerMsg>();
    let (dg_tx, mut dg_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let link = Arc::new(PlayerLink {
        id,
        name: hello.name,
        home,
        last,
        inventory,
        modes: shared.accounts.modes(&name),
        admin: sh.admin,
        ip,
        out,
        subs: Mutex::new(BTreeMap::new()),
        have: Mutex::new(BTreeMap::new()),
        kept: Mutex::new(Vec::new()),
        announced: AtomicBool::new(false),
        keeps: AtomicBool::new(false),
        god: AtomicBool::new(false),
        view: Mutex::new(View {
            pos: sh.spawn,
            ..View::default()
        }),
        datagrams: Some(dg_tx),
        queued: Default::default(),
        max_datagram: conn.max_datagram_size().unwrap_or(0).into(),
        send_space: usize::MAX.into(),
        entity_bytes: Default::default(),
        tiles: Default::default(),
        inputs: Mutex::new(InputQueue::new(MAX_QUEUED_COMMANDS)),
        rescan: AtomicBool::new(false),
        radius_m: AtomicU32::new(shared.cfg.chunk_radius_m),
    });
    {
        let mut sessions = shared.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.insert(
            name.clone(),
            Session {
                id,
                ip,
                link: link.clone(),
                conn: conn.clone(),
                quiet: AtomicBool::new(false),
            },
        );
    }
    // Again now that the session is listed: a change between the hello and here was not
    // broadcast to it.
    let _ = link.out.send(ServerMsg::Time(shared.time()));
    let n = shared.online.fetch_add(1, Ordering::Relaxed) + 1;
    shared.cache.set_players(n);
    crate::say!("{name} joined ({ip})");
    shared.broadcast(&ServerMsg::Chat(Chat::Joined(name.clone())));
    shared.input(Input::Join(link.clone()));

    // Writer of the control stream.
    let writer = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            let Ok(b) = to_bytes(&m) else { break };
            if send.write_all(&frame(&b)).await.is_err() {
                break;
            }
        }
    });
    let streamer = tokio::spawn(stream_columns(conn.clone(), link.clone(), shared.clone()));
    // Entity datagrams from the simulation to the connection. When the connection's own
    // buffer is full, quinn drops the oldest: the next tick carries newer states.
    let (c2, l2) = (conn.clone(), link.clone());
    // It also keeps the free space of that buffer fresh for the simulation, which skips a
    // client whose link is full.
    let datagrams = tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_millis(25));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                d = dg_rx.recv() => {
                    let Some(d) = d else { break };
                    l2.queued.fetch_sub(d.len(), Ordering::Relaxed);
                    l2.max_datagram
                        .store(c2.max_datagram_size().unwrap_or(0), Ordering::Relaxed);
                    match c2.send_datagram(d.into()) {
                        // Larger than the path allows (it shrank): dropped, like a lost one;
                        // the next ones are cut to the new size.
                        Ok(()) | Err(quinn::SendDatagramError::TooLarge) => {}
                        Err(_) => break,
                    }
                }
                _ = every.tick() => {}
            }
            l2.send_space
                .store(c2.datagram_send_buffer_space(), Ordering::Relaxed);
        }
    });

    // Movement commands, in datagrams, queued for the simulation; the orientation of the
    // newest one is replicated to the others.
    let (c4, l4, s4, n4) = (conn.clone(), link.clone(), shared.clone(), name.clone());
    let inputs = tokio::spawn(async move {
        let cfg = &s4.cfg;
        let mut bucket = Bucket::new(
            cfg.input_datagrams_per_s,
            cfg.input_datagrams_burst,
            Instant::now(),
        );
        let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
        let mut abuse = |kind: &'static str, detail: &str| {
            let n = counts.entry(kind).or_insert(0);
            *n += 1;
            if *n == 1 || (*n).is_multiple_of(100) {
                s4.abuse
                    .log(unix_ms(), ip, &n4, kind, &format!("{detail} (#{n})"));
            }
        };
        let mut newest = None;
        while let Ok(d) = c4.read_datagram().await {
            if !bucket.take(Instant::now()) {
                abuse("inputs", "command datagram over the limit, dropped");
                continue;
            }
            let c = match Commands::decode(&d) {
                Ok(c) => c,
                Err(e) => {
                    abuse("datagram", &format!("{e:#}"));
                    continue;
                }
            };
            let r = l4.inputs.lock().unwrap_or_else(|e| e.into_inner()).push(&c);
            if r.refused > 0 {
                abuse("inputs", "command queue full");
            }
            // A late datagram does not turn the view back.
            if newest.is_some_and(|n| c.last <= n) {
                continue;
            }
            newest = Some(c.last);
            if let Some(last) = c.inputs.last() {
                let mut v = l4.view.lock().unwrap_or_else(|e| e.into_inner());
                v.yaw = last.yaw_radians() as f32;
                v.pitch = pitch_radians(c.pitch);
            }
        }
    });

    // Reader of the control stream, with the limits of the client.
    let cfg = &shared.cfg;
    let now = Instant::now();
    let mut control = Bucket::new(cfg.control_msgs_per_s, cfg.control_burst, now);
    let mut edits = Bucket::new(cfg.edits_per_s, cfg.edits_burst, now);
    let mut chat = Bucket::new(cfg.chat_per_s, cfg.chat_burst, now);
    let mut violations = 0u32;
    let mut overrun = Overrun::default();
    let mut sky_asked = false;
    // Events by kind: the first of each kind is logged, then every hundredth.
    let counts: Mutex<BTreeMap<String, u64>> = Mutex::default();
    let abuse = |kind: &str, detail: &str| {
        let mut c = counts.lock().unwrap_or_else(|e| e.into_inner());
        let n = c.entry(kind.to_owned()).or_insert(0);
        *n += 1;
        if *n == 1 || (*n).is_multiple_of(100) {
            shared
                .abuse
                .log(unix_ms(), ip, &name, kind, &format!("{detail} (#{n})"));
        }
    };
    let result: anyhow::Result<()> = async {
        while let Some(f) = read_frame(&mut recv, &mut de, &mut buf).await? {
            let now = Instant::now();
            if !control.take(now) {
                let msg = from_bytes::<ClientMsg>(&f)?;
                // A backlog sent at once after a stall of the link: acks (advisory) are
                // dropped without counting toward a kick; but a flood that goes on is kicked.
                if matches!(msg, ClientMsg::Ack { .. }) {
                    let lasted = overrun.over(now).as_secs_f64();
                    if cfg.overrun_kick_after_s > 0.0 && lasted > cfg.overrun_kick_after_s {
                        abuse("kick", "acks over the limit for too long");
                        let _ = link.out.send(ServerMsg::Kick {
                            reason: "too many messages".into(),
                        });
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        break;
                    }
                    abuse("burst", "ack over the limit, dropped");
                    continue;
                }
                violations += 1;
                abuse("flood", "message over the limit");
                if violations >= cfg.kick_after_violations {
                    abuse("kick", "too many messages");
                    let _ = link.out.send(ServerMsg::Kick {
                        reason: "too many messages".into(),
                    });
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    break;
                }
                continue;
            }
            match from_bytes::<ClientMsg>(&f)? {
                ClientMsg::Ping { client_ms } => {
                    let _ = link.out.send(ServerMsg::Pong {
                        client_ms,
                        server_unix_ms: unix_ms(),
                    });
                }
                ClientMsg::SetBlock {
                    pos,
                    block,
                    cmd,
                    slot,
                } => {
                    // Reach, room and inventory are checked by the simulation, from the eyes
                    // after `cmd`.
                    if edits.take(now) {
                        shared.input(Input::Msg(
                            id,
                            ClientMsg::SetBlock {
                                pos,
                                block,
                                cmd,
                                slot,
                            },
                        ));
                    } else {
                        violations += 1;
                        abuse("edits", "edit over the limit");
                        let _ = link.out.send(ServerMsg::EditRefused {
                            pos,
                            reason: "too many edits".to_owned(),
                        });
                    }
                    if violations >= cfg.kick_after_violations {
                        abuse("kick", "too many refused messages");
                        let _ = link.out.send(ServerMsg::Kick {
                            reason: "too many refused messages".into(),
                        });
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        break;
                    }
                }
                ClientMsg::God(on) => {
                    // Asked at each request, as flight.
                    if !on || shared.accounts.is_admin(&name) {
                        shared.input(Input::Msg(id, ClientMsg::God(on)));
                    } else {
                        violations += 1;
                        abuse(
                            "god",
                            "god mode asked by a player who is not an administrator",
                        );
                        let _ = link.out.send(ServerMsg::God(false));
                    }
                }
                ClientMsg::Fly(on) => {
                    // Asked at each request: `admin <name> off` takes effect at once. The
                    // simulation grants it in god mode only.
                    if shared.accounts.is_admin(&name) {
                        shared.input(Input::Msg(id, ClientMsg::Fly(on)));
                    } else {
                        violations += 1;
                        abuse(
                            "fly",
                            "flight asked by a player who is not an administrator",
                        );
                    }
                }
                ClientMsg::Chat { text } => {
                    let text = chat_text(&text);
                    if text.is_empty() {
                        continue;
                    }
                    if !chat.take(now) {
                        abuse("chat", "chat line over the limit, dropped");
                        continue;
                    }
                    // A command: never broadcast; refusals are told to the player only.
                    if let Some(line) = text.strip_prefix('/') {
                        crate::say!("{name} runs /{line}");
                        match chat_command(&shared, &link, &name, line) {
                            Ok(Some(answer)) => {
                                let _ = link.out.send(ServerMsg::Chat(answer));
                            }
                            Ok(None) => {}
                            Err(e) => {
                                if e == CommandError::NotAdmin {
                                    abuse(
                                        "command",
                                        "command of a player who is not an administrator",
                                    );
                                }
                                let _ = link.out.send(ServerMsg::Chat(Chat::Command(e)));
                            }
                        }
                        continue;
                    }
                    crate::say!("<{name}> {text}");
                    shared.broadcast(&ServerMsg::Chat(Chat::Say {
                        from: name.clone(),
                        text,
                    }));
                }
                ClientMsg::Tiles { keys } => {
                    let bad = keys.len() > MAX_TILES_PER_REQUEST
                        || keys.iter().any(|k| k.level >= MAX_LEVELS);
                    if bad {
                        violations += 1;
                        abuse("tiles", &format!("{} tiles asked", keys.len()));
                        continue;
                    }
                    let mut q = link.tiles.lock().unwrap_or_else(|e| e.into_inner());
                    for k in keys {
                        if q.len() >= cfg.max_queued_tiles {
                            abuse("tiles", "tile queue full, request dropped");
                            break;
                        }
                        if !q.contains(&k) {
                            q.push_back(k);
                        }
                    }
                }
                ClientMsg::Sky => {
                    // Once per connection: the client keeps it in its disk cache.
                    if std::mem::replace(&mut sky_asked, true) {
                        abuse("sky", "sky asked twice");
                        continue;
                    }
                    let (conn, shared) = (conn.clone(), shared.clone());
                    tokio::spawn(async move {
                        let sent: anyhow::Result<()> = async {
                            let mut s = conn.open_uni().await?;
                            s.write_all(&[UniKind::Sky as u8]).await?;
                            s.write_all(&shared.sky).await?;
                            s.finish()?;
                            Ok(())
                        }
                        .await;
                        if sent.is_ok() {
                            shared
                                .sent_bytes
                                .fetch_add(shared.sky.len() as u64, Ordering::Relaxed);
                            shared.sent_skies.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
                ClientMsg::Resend { column } => {
                    // Sent again under the client's budget, once the streamer sees it missing,
                    // and no longer taken from the client's cache. Not held (forgotten
                    // meanwhile by the server, or never sent): ignored.
                    let k = wrap_column(column[0], column[1]);
                    let mut subs = link.subs.lock().unwrap_or_else(|e| e.into_inner());
                    if subs.remove(&k).is_some() {
                        let mut have = link.have.lock().unwrap_or_else(|e| e.into_inner());
                        have.retain(|&(cx, cz, _), _| (cx, cz) != k);
                        link.rescan.store(true, Ordering::Relaxed);
                    }
                }
                ClientMsg::Have {
                    columns,
                    done,
                    keeps,
                } => {
                    if columns.len() > MAX_CACHED_PER_MSG {
                        violations += 1;
                        abuse("have", &format!("{} columns announced", columns.len()));
                        continue;
                    }
                    let mut have = link.have.lock().unwrap_or_else(|e| e.into_inner());
                    for c in columns {
                        if have.len() >= MAX_HAVE_COLUMNS {
                            abuse("have", "too many columns announced, the rest dropped");
                            break;
                        }
                        if c.cell == FULL || cfg.rings.iter().any(|r| r.cell == c.cell) {
                            let (cx, cz) = wrap_column(c.column[0], c.column[1]);
                            have.insert((cx, cz, c.cell), c.version);
                        }
                    }
                    if done {
                        link.keeps.store(keeps, Ordering::Relaxed);
                        link.announced.store(true, Ordering::Relaxed);
                    }
                }
                ClientMsg::ViewRadius { radius_m } => {
                    // At least the reach of the edits and the movement around the player.
                    let r = radius_m
                        .clamp(MIN_VIEW_RADIUS_M, cfg.chunk_radius_m.max(MIN_VIEW_RADIUS_M));
                    if link.radius_m.swap(r, Ordering::Relaxed) != r {
                        link.rescan.store(true, Ordering::Relaxed);
                    }
                }
                ClientMsg::Bye => break,
                ClientMsg::Hello(_) => bail!("second hello"),
                m => shared.input(Input::Msg(id, m)),
            }
        }
        Ok(())
    }
    .await;
    let quiet = {
        let mut sessions = shared.sessions.lock().unwrap_or_else(|e| e.into_inner());
        // Under the lock: the simulation gets the departure before any new login of the
        // name (which needs the session gone), and keeps the position for it.
        shared.input(Input::Leave(id));
        if sessions.get(&name).is_some_and(|s| s.id == id) {
            sessions
                .remove(&name)
                .is_some_and(|s| s.quiet.load(Ordering::Relaxed))
        } else {
            true
        }
    };
    crate::say!("{name} left");
    if !quiet {
        shared.broadcast(&ServerMsg::Chat(Chat::Left(name.clone())));
    }
    let n = shared
        .online
        .fetch_sub(1, Ordering::Relaxed)
        .saturating_sub(1);
    shared.cache.set_players(n);
    streamer.abort();
    writer.abort();
    datagrams.abort();
    inputs.abort();
    conn.close(0u32.into(), b"bye");
    result
}

/// Checks a login — a token from the site, or a secret (hashed on a blocking thread) when
/// `secret_login` allows it; `Err` holds the reason given to the client.
async fn login(shared: &Arc<Shared>, ip: IpAddr, name: &str, auth: &Auth) -> Result<(), String> {
    let cfg = &shared.cfg;
    let now = Instant::now();
    if !shared.logins.allowed(ip, cfg.login_failures_per_min, now) {
        shared
            .abuse
            .log(unix_ms(), ip, name, "login", "blocked: too many failures");
        return Err("too many failed logins: wait a minute".into());
    }
    let r = match auth {
        Auth::Token(token) => match &shared.tokens {
            None => Err(anyhow::anyhow!("this server takes no tokens")),
            Some(v) => match v.verify(token, unix_ms()) {
                Err(e) => Err(anyhow::anyhow!("{e}")),
                Ok(c) if c.name != name => Err(anyhow::anyhow!("token for another name")),
                Ok(_) => shared.accounts.token_login(name, unix_ms()),
            },
        },
        Auth::Secret(_) if cfg.secret_login == SecretLogin::None => Err(anyhow::anyhow!(
            "log in through the site (no secret logins)"
        )),
        Auth::Secret(secret) => {
            let all = cfg.secret_login == SecretLogin::All;
            let (sh, n, s, open) = (
                shared.clone(),
                name.to_owned(),
                secret.to_owned(),
                cfg.open_registration && all,
            );
            // A rush of logins waits here rather than taking every core.
            let _permit = shared.hashing.acquire().await.map_err(|e| format!("{e}"))?;
            let r = tokio::task::spawn_blocking(move || sh.accounts.login(&n, &s, open, unix_ms()))
                .await
                .map_err(|e| format!("{e}"))?;
            // Told only with the right secret, like a ban.
            match r {
                Ok(_) if !all && !shared.accounts.is_admin(name) => Err(anyhow::anyhow!(
                    "secret logins are for administrators: log in through the site"
                )),
                r => r,
            }
        }
    };
    match r {
        Ok(login) => {
            if login == Login::Created {
                let how = if matches!(auth, Auth::Token(_)) {
                    " from a token"
                } else {
                    ""
                };
                crate::say!("account {name} created{how} ({ip})");
            }
            // Only once the secret is right, like the session check below.
            if let Some(ban) = shared.accounts.banned(name, unix_ms()) {
                shared.abuse.log(unix_ms(), ip, name, "login", "banned");
                return Err(ban.message(unix_ms()));
            }
            // Only once the secret is right: a connection with the account's secret takes
            // the place of the one still open (a client that crashed without `Bye`, kept
            // until QUIC's idle timeout): the former leaves, its player saved, then this one
            // comes in.
            let former = shared
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(name)
                .map(|s| (s.id, s.conn.clone(), s.link.out.clone()));
            if let Some((id, conn, out)) = former {
                crate::say!("{name} connects again ({ip}): the former connection is closed");
                let _ = out.send(ServerMsg::Kick {
                    reason: "connected elsewhere".into(),
                });
                // Time for the message to leave (a crashed client never reads it).
                tokio::time::sleep(Duration::from_millis(200)).await;
                conn.close(2u32.into(), b"connected elsewhere");
                let start = Instant::now();
                while shared
                    .sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(name)
                    .is_some_and(|s| s.id == id)
                {
                    if start.elapsed() > TAKEOVER_WAIT {
                        return Err(format!("{name} is already connected"));
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            Ok(())
        }
        Err(e) => {
            shared.logins.failed(ip, now);
            let e = format!("{e:#}");
            shared.abuse.log(unix_ms(), ip, name, "login", &e);
            // Do not tell which of the two was wrong.
            Err(if e == "unknown account" || e == "wrong secret" {
                "wrong name or secret".into()
            } else {
                e
            })
        }
    }
}

/// The time of day `hh [mm] [ss]` (game hours, minutes and seconds) as a fraction of the
/// day; `None` for a malformed or out-of-range time.
pub fn parse_time_of_day(args: &[&str]) -> Option<f64> {
    if args.is_empty() || args.len() > 3 {
        return None;
    }
    let mut v = [0u32; 3];
    for (k, a) in args.iter().enumerate() {
        v[k] = a.parse().ok()?;
    }
    let [h, m, s] = v;
    (h < 24 && m < 60 && s < 60).then(|| f64::from(h * 3_600 + m * 60 + s) / 86_400.0)
}

/// `hh:mm:ss` of a fraction of the day.
pub fn hhmmss(day_frac: f64) -> String {
    let s = (day_frac * 86_400.0).round() as u32 % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3_600, s / 60 % 60, s % 60)
}

/// Column offsets within `radius` columns, closest first (ties in a fixed order).
fn offsets(radius: i32) -> Vec<(i32, i32)> {
    let mut v: Vec<(i32, i32)> = (-radius..=radius)
        .flat_map(|dz| (-radius..=radius).map(move |dx| (dx, dz)))
        .filter(|&(dx, dz)| dx * dx + dz * dz <= radius * radius)
        .collect();
    v.sort_by_key(|&(dx, dz)| (dx * dx + dz * dz, dz, dx));
    v
}

/// The columns to send within `radius` columns and their level, in the order they are
/// sent: the full columns within `near_first_m` (`ServerConfig`), then the far columns,
/// then the other full columns, each part closest first, ahead of direction `sector` before
/// the sides and behind (`nascio_core::ahead`; `None`: all around).
fn send_plan(
    radius: i32,
    rings: &[Ring],
    near_first_m: u32,
    sector: Option<u8>,
    ahead: &Ahead,
) -> Vec<((i32, i32), u8)> {
    let near = near_first_m.div_ceil(CHUNK_SIZE as u32) as i32;
    let mut order = offsets(radius);
    nascio_core::ahead::sort(&mut order, sector, ahead, f64::from(CHUNK_SIZE));
    let all: Vec<((i32, i32), u8)> = order
        .into_iter()
        .filter_map(|o| far::level_of(rings, o.0, o.1).map(|l| (o, l)))
        .collect();
    let is_near = |&((dx, dz), l): &((i32, i32), u8)| l == FULL && dx * dx + dz * dz <= near * near;
    let mut plan: Vec<_> = all.iter().copied().filter(is_near).collect();
    plan.extend(all.iter().copied().filter(|e| e.1 != FULL));
    plan.extend(all.iter().copied().filter(|e| e.1 == FULL && !is_near(e)));
    plan
}

/// How long a new connection waits for the former one of its account to be gone.
const TAKEOVER_WAIT: Duration = Duration::from_secs(5);

/// Smallest radius a client may ask, metres.
const MIN_VIEW_RADIUS_M: u32 = 64;

/// Columns per `Forget` message at most (a few bytes each).
const FORGET_BATCH: usize = 4_096;

/// Columns a client's disk may hold for the server at most (`PlayerLink::have`): about
/// five times a view of 4 096 m. Beyond, the farthest are dropped (sent again if needed).
const MAX_HAVE_COLUMNS: usize = 262_144;

/// Bytes reserved for a column the client may take from its disk (`Kept`, about its entry).
const KEPT_RESERVE: f64 = 16.0;

/// Bytes reserved for a tile until it is sent (about its compressed size).
const TILE_RESERVE: f64 = 3_000.0;

/// Bytes reserved for a full column and for a far column until they are sent.
const COLUMN_RESERVE: f64 = 1_024.0;
const FAR_RESERVE: f64 = 256.0;

/// Sends the columns around the player under the byte budget, each at the level of its
/// ring ([`send_plan`]); forgets the columns that went out of range. A column that leaves a
/// ring for a coarser one keeps its level within `forget_margin_m` ([`far::keeps`]); one
/// that enters a finer ring is sent again at once. Once the columns in range are all sent,
/// sends the horizon tiles the client asked, out of the same budget.
///
/// Starts once the client announced its disk cache (`Have` with `done`), or after
/// [`HAVE_WAIT_MS`]. A column the client holds on its disk at the level and version it would
/// be sent at is not sent: the client takes it from there (`Kept`, sent in batches).
async fn stream_columns(conn: quinn::Connection, link: Arc<PlayerLink>, shared: Arc<Shared>) {
    let cfg = &shared.cfg;
    let margin = i64::from(cfg.forget_margin_m) / i64::from(CHUNK_SIZE);
    // Radius in columns, and the plan for it; follows the client's view radius and the
    // direction of the player.
    let plan_of = |radius_m: u32, sector: Option<u8>| {
        let radius = (radius_m as i32 + CHUNK_SIZE - 1) / CHUNK_SIZE;
        (
            radius_m,
            radius + cfg.forget_margin_m as i32 / CHUNK_SIZE,
            send_plan(radius, &cfg.rings, cfg.near_first_m, sector, &cfg.ahead),
        )
    };
    let mut steer = Steer::default();
    let (mut radius_m, mut keep, mut plan) =
        plan_of(link.radius_m.load(Ordering::Relaxed), steer.sector);
    // Length of the plan's first part, the full columns within `near_first_m` (the same
    // whatever the direction and the radius beyond it).
    let near_len = |plan: &[((i32, i32), u8)]| {
        let near = cfg.near_first_m.div_ceil(CHUNK_SIZE as u32) as i32;
        plan.iter()
            .take_while(|&&((dx, dz), l)| l == FULL && dx * dx + dz * dz <= near * near)
            .count()
    };
    // Where the player was half a second ago or more (its motion gives the direction).
    let mut moved_from: Option<([f64; 3], Instant)> = None;
    // The direction turned since the plan was made (made again only while columns are due).
    let mut reorder = false;
    let budget = f64::from(cfg.client_budget_bytes_per_s);
    // Token bucket: at most one second of budget in advance.
    let mut tokens = budget;
    let mut last = Instant::now();
    // Each task gives back the bytes sent minus those reserved.
    let mut flight: JoinSet<anyhow::Result<f64>> = JoinSet::new();
    // Column of the player when its plan was last found complete: nothing to scan until it
    // moves to another column.
    let mut complete: Option<(i32, i32)> = None;
    // Column of the player and radius when the columns out of range were last forgotten.
    let mut pruned: Option<((i32, i32), u32)> = None;
    // Index in the plan below which every column is held at a level it keeps, around
    // `plan_at`: the scan resumes there instead of walking the whole plan for each column.
    // Only this task adds to `subs` or changes a level; the simulation and a resend remove
    // columns, and set `rescan`.
    let mut cursor = 0usize;
    let mut plan_at: Option<(i32, i32)> = None;
    // Send number of the last column sent: the client keeps the latest one of each column
    // (a full column and the far one replacing it travel on different streams).
    let mut seq = 0u64;
    let started = Instant::now();
    loop {
        flush_kept(&link);
        tokio::select! {
            _ = conn.closed() => return,
            Some(done) = flight.join_next(), if !flight.is_empty() => {
                match done {
                    Ok(Ok(n)) => tokens -= n,
                    Ok(Err(e)) => { crate::say_err!("column for player {}: {e:#}", link.id); return; }
                    Err(_) => return,
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
        // Entities came first out of the same budget.
        tokens -= link.entity_bytes.swap(0, Ordering::Relaxed) as f64;
        let now = Instant::now();
        tokens = (tokens + budget * (now - last).as_secs_f64()).min(budget);
        last = now;
        if !link.announced.load(Ordering::Relaxed)
            && started.elapsed() < Duration::from_millis(HAVE_WAIT_MS)
        {
            continue;
        }
        if link.rescan.swap(false, Ordering::Relaxed) {
            complete = None;
            plan_at = None;
            let r = link.radius_m.load(Ordering::Relaxed);
            if r != radius_m {
                (radius_m, keep, plan) = plan_of(r, steer.sector);
            }
        }
        let view = *link.view.lock().unwrap_or_else(|e| e.into_inner());
        let pos = view.pos;
        // The direction: the motion over the last half second, else the gaze.
        let at = Instant::now();
        let motion = match moved_from {
            Some((from, t)) if at - t >= Duration::from_millis(500) => {
                moved_from = Some((pos, at));
                let dt = (at - t).as_secs_f64();
                let v = (
                    torus::delta_f64(from[0], pos[0]) / dt,
                    torus::delta_f64(from[2], pos[2]) / dt,
                );
                Some(v)
            }
            Some(_) => None,
            None => {
                moved_from = Some((pos, at));
                None
            }
        };
        if cfg.ahead.weight > 0.0 {
            let turned = match motion {
                Some((vx, vz)) if vx.hypot(vz) >= cfg.ahead.moving_m_s => steer.follow(vx, vz),
                Some(_) => {
                    let (x, z) = nascio_core::ahead::yaw_dir(f64::from(view.yaw));
                    steer.follow(x, z)
                }
                None => false,
            };
            reorder |= turned;
        }
        let cs = f64::from(CHUNK_SIZE);
        let (pcx, pcz) = wrap_column(
            (pos[0].rem_euclid(WORLD_SIZE_F64) / cs).floor() as i32,
            (pos[2].rem_euclid(WORLD_SIZE_F64) / cs).floor() as i32,
        );
        if complete == Some((pcx, pcz)) {
            send_tiles(&conn, &link, &shared, &mut flight, &mut tokens);
            continue;
        }
        if reorder {
            reorder = false;
            (radius_m, keep, plan) = plan_of(radius_m, steer.sector);
            plan_at = None;
        }
        if plan_at != Some((pcx, pcz)) {
            plan_at = Some((pcx, pcz));
            cursor = 0;
        }
        // Forget what went out of range (only after a move or a new radius).
        let gone: Vec<[i32; 2]> = if pruned == Some(((pcx, pcz), radius_m)) {
            Vec::new()
        } else {
            pruned = Some(((pcx, pcz), radius_m));
            let mut subs = link.subs.lock().unwrap_or_else(|e| e.into_inner());
            let out: Vec<(i32, i32)> = subs
                .keys()
                .filter(|&&(cx, cz)| {
                    let (dx, dz) = (torus::delta_chunks(pcx, cx), torus::delta_chunks(pcz, cz));
                    dx * dx + dz * dz > keep * keep
                })
                .copied()
                .collect();
            for k in &out {
                subs.remove(k);
            }
            let mut have = link.have.lock().unwrap_or_else(|e| e.into_inner());
            if have.len() > MAX_HAVE_COLUMNS {
                // The farthest go first.
                let mut by_distance: Vec<(i64, (i32, i32, u8))> = have
                    .keys()
                    .map(|&(cx, cz, cell)| {
                        let (dx, dz) = (torus::delta_chunks(pcx, cx), torus::delta_chunks(pcz, cz));
                        (
                            -(i64::from(dx).pow(2) + i64::from(dz).pow(2)),
                            (cx, cz, cell),
                        )
                    })
                    .collect();
                by_distance.sort_unstable();
                for (_, k) in &by_distance[..have.len() - MAX_HAVE_COLUMNS * 3 / 4] {
                    have.remove(k);
                }
            }
            out.into_iter().map(|(x, z)| [x, z]).collect()
        };
        // In pieces, well under the control frame size (a teleport forgets a whole ring).
        for columns in gone.chunks(FORGET_BATCH) {
            let _ = link.out.send(ServerMsg::Forget {
                columns: columns.to_vec(),
            });
        }
        // The horizon tiles asked go once the ground around the player is sent (within
        // `tiles_after_m`), before the rest: the client shows its columns only once its
        // horizon, made of them, has a hole for them (after a teleport, a 4 096 m view would
        // wait for 20 s of columns).
        let near_held = {
            let t = cfg.tiles_after_m.div_ceil(CHUNK_SIZE as u32) as i32;
            let subs = link.subs.lock().unwrap_or_else(|e| e.into_inner());
            plan[..near_len(&plan)]
                .iter()
                .filter(|&&((dx, dz), _)| dx * dx + dz * dz <= t * t)
                .all(|&((dx, dz), _)| {
                    subs.get(&wrap_column(pcx + dx, pcz + dz))
                        .is_some_and(|&held| far::keeps(&cfg.rings, held, dx, dz, margin))
                })
        };
        if near_held {
            send_tiles(&conn, &link, &shared, &mut flight, &mut tokens);
        }
        // Next columns, in the plan's order.
        while tokens > 0.0 && flight.len() < cfg.columns_in_flight {
            let next = {
                let mut subs = link.subs.lock().unwrap_or_else(|e| e.into_inner());
                let found = plan[cursor..]
                    .iter()
                    .enumerate()
                    .map(|(i, &((dx, dz), level))| {
                        (i, wrap_column(pcx + dx, pcz + dz), level, (dx, dz))
                    })
                    .find(|&(_, k, _, (dx, dz))| {
                        !subs
                            .get(&k)
                            .is_some_and(|&held| far::keeps(&cfg.rings, held, dx, dz, margin))
                    });
                cursor = found.map_or(plan.len(), |(i, ..)| cursor + i + 1);
                // Subscribed before it is read: no block change of a full column can be
                // missed. A full column replaced by a far one gets no more changes.
                found.map(|(_, k, level, _)| {
                    subs.insert(k, level);
                    (k, level)
                })
            };
            let Some(((cx, cz), level)) = next else {
                complete = Some((pcx, pcz));
                break;
            };
            // The version the client's disk holds at this level, if any.
            let cached = link
                .have
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(cx, cz, level))
                .copied();
            let (conn, shared, link) = (conn.clone(), shared.clone(), link.clone());
            seq += 1;
            let reserve = match (cached, level) {
                (Some(_), _) => KEPT_RESERVE,
                (None, FULL) => COLUMN_RESERVE,
                (None, _) => FAR_RESERVE,
            };
            tokens -= reserve;
            flight.spawn(async move {
                if let Some(v) = cached {
                    // Read after the subscription, like the chunks of a column sent.
                    let cache = shared.cache.clone();
                    let now = tokio::task::spawn_blocking(move || cache.version(cx, cz)).await?;
                    if now == v {
                        let entry = CachedColumn {
                            column: [cx, cz],
                            cell: level,
                            version: v,
                        };
                        link.kept
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push((entry, seq));
                        shared.kept_columns.fetch_add(1, Ordering::Relaxed);
                        return Ok(0.0);
                    }
                }
                let built = if level == FULL {
                    shared.cache.get_built(cx, cz).await?
                } else {
                    shared.cache.get_far_built(cx, cz, level).await?
                };
                let kind = if level == FULL {
                    UniKind::Column
                } else {
                    UniKind::Far
                };
                send_uni(&conn, kind, seq, &built.bytes).await?;
                if link.keeps.load(Ordering::Relaxed) {
                    link.have
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert((cx, cz, level), built.version);
                }
                let counter = if level == FULL {
                    &shared.sent_columns
                } else {
                    &shared.sent_far
                };
                counter.fetch_add(1, Ordering::Relaxed);
                shared
                    .sent_bytes
                    .fetch_add(built.bytes.len() as u64, Ordering::Relaxed);
                Ok(built.bytes.len() as f64 - reserve)
            });
        }
        flush_kept(&link);
    }
}

/// Sends the `Kept` entries waiting, in batches of [`MAX_CACHED_PER_MSG`].
fn flush_kept(link: &PlayerLink) {
    let kept = std::mem::take(&mut *link.kept.lock().unwrap_or_else(|e| e.into_inner()));
    for columns in kept.chunks(MAX_CACHED_PER_MSG) {
        let _ = link.out.send(ServerMsg::Kept {
            columns: columns.to_vec(),
        });
    }
}

/// Sends a column or a far column on a new unidirectional stream: its kind, its send number
/// (varint, growing for each column sent to the client), then `bytes`.
async fn send_uni(
    conn: &quinn::Connection,
    kind: UniKind,
    seq: u64,
    bytes: &[u8],
) -> anyhow::Result<()> {
    let mut s = conn.open_uni().await?;
    let mut head = vec![kind as u8];
    nascio_protocol::varint::put(&mut head, seq);
    s.write_all(&head).await?;
    s.write_all(bytes).await?;
    s.finish()?;
    Ok(())
}

/// Sends the horizon tiles the client asked, oldest first, while the budget allows.
fn send_tiles(
    conn: &quinn::Connection,
    link: &PlayerLink,
    shared: &Arc<Shared>,
    flight: &mut JoinSet<anyhow::Result<f64>>,
    tokens: &mut f64,
) {
    while *tokens > 0.0 && flight.len() < shared.cfg.columns_in_flight {
        let Some(key) = link
            .tiles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
        else {
            break;
        };
        *tokens -= TILE_RESERVE;
        let conn = conn.clone();
        let shared = shared.clone();
        flight.spawn(async move {
            let bytes = shared.tiles.get(key).await?;
            let mut s = conn.open_uni().await?;
            // Below the columns: a column asked later still goes first.
            s.set_priority(-1)?;
            s.write_all(&[UniKind::Tile as u8]).await?;
            s.write_all(&bytes).await?;
            s.finish()?;
            shared
                .sent_bytes
                .fetch_add(bytes.len() as u64, Ordering::Relaxed);
            shared.sent_tiles.fetch_add(1, Ordering::Relaxed);
            Ok(bytes.len() as f64 - TILE_RESERVE)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_day_are_parsed_and_printed() {
        assert_eq!(parse_time_of_day(&["12"]), Some(0.5));
        assert_eq!(parse_time_of_day(&["6", "30"]), Some(6.5 / 24.0));
        assert_eq!(
            hhmmss(parse_time_of_day(&["23", "59", "59"]).unwrap()),
            "23:59:59"
        );
        assert_eq!(
            hhmmss(parse_time_of_day(&["0", "0", "1"]).unwrap()),
            "00:00:01"
        );
        for bad in [
            &[][..],
            &["24"],
            &["12", "60"],
            &["12", "0", "60"],
            &["-1"],
            &["midi"],
            &["1", "2", "3", "4"],
        ] {
            assert_eq!(parse_time_of_day(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn offsets_are_closest_first_and_round() {
        let o = offsets(16);
        assert_eq!(o[0], (0, 0));
        assert!(o.windows(2).all(|w| {
            let d = |p: (i32, i32)| p.0 * p.0 + p.1 * p.1;
            d(w[0]) <= d(w[1])
        }));
        // About π·16² columns.
        assert!((780..830).contains(&o.len()), "{}", o.len());
    }

    #[test]
    fn the_plan_sends_the_ground_then_the_far_view_then_the_rest() {
        let rings = [
            Ring {
                until_m: 256,
                cell: FULL,
            },
            Ring {
                until_m: 512,
                cell: 4,
            },
        ];
        let plan = send_plan(20, &rings, 128, None, &Ahead::default());
        assert_eq!(
            plan.len(),
            offsets(16).len(),
            "nothing beyond the last ring"
        );
        let d2 = |o: (i32, i32)| o.0 * o.0 + o.1 * o.1;
        let near = plan.iter().take_while(|e| e.1 == FULL).count();
        assert_eq!(near, offsets(4).len());
        let far = plan[near..].iter().take_while(|e| e.1 == 4).count();
        assert_eq!(far, offsets(16).len() - offsets(8).len());
        assert!(
            plan[near + far..]
                .iter()
                .all(|e| e.1 == FULL && d2(e.0) > 16)
        );
        for part in [&plan[..near], &plan[near..near + far], &plan[near + far..]] {
            assert!(part.windows(2).all(|w| d2(w[0].0) <= d2(w[1].0)));
        }
    }

    #[test]
    fn a_plan_with_a_direction_sends_ahead_first_in_each_part() {
        let rings = [
            Ring {
                until_m: 256,
                cell: FULL,
            },
            Ring {
                until_m: 512,
                cell: 4,
            },
        ];
        let around = send_plan(20, &rings, 128, None, &Ahead::default());
        // Sector 4 points to +z.
        let plan = send_plan(20, &rings, 128, Some(4), &Ahead::default());
        // The same columns, the same parts.
        let set =
            |p: &[((i32, i32), u8)]| p.iter().copied().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(set(&plan), set(&around));
        let levels = |p: &[((i32, i32), u8)]| p.iter().map(|e| e.1).collect::<Vec<_>>();
        assert_eq!(levels(&plan), levels(&around));
        // In the far part, a column ahead goes before the one behind it.
        let rank = |o: (i32, i32)| plan.iter().position(|e| e.0 == o).unwrap();
        assert!(rank((0, 12)) < rank((12, 0)));
        assert!(rank((12, 0)) < rank((0, -12)));
    }
}
