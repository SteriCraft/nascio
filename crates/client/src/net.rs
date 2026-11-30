//! Connection to a server over QUIC: a control stream (framed `postcard` messages) and one
//! unidirectional stream per column, far column, horizon tile or `WorldSky` sent by the
//! server (a [`UniKind`] byte first).

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use nascio_chunk::horizon::HorizonTile;
use nascio_chunk::{BlockRegistry, Blocks};
use nascio_protocol::chunk::{Column, MAX_COLUMN_BYTES};
use nascio_protocol::clock::Probe;
use nascio_protocol::far::FULL;
use nascio_protocol::far::{FarColumn, MAX_FAR_BYTES};
use nascio_protocol::frame::{Deframer, MAX_CONTROL_FRAME, frame};
use nascio_protocol::horizon::{MAX_TILE_BYTES, decode_tile};
use nascio_protocol::messages::{
    Auth, CachedColumn, ClientHello, ClientMsg, MAX_CACHED_PER_MSG, ServerHello, ServerMsg,
    from_bytes, to_bytes,
};
use nascio_protocol::player::{Commands, PlayerState, server_datagram_kind};
use nascio_protocol::sky::{MAX_SKY_BYTES, WorldSky};
use nascio_protocol::{ServerDatagram, UniKind};
use quinn::rustls::RootCertStore;
use quinn::rustls::pki_types::CertificateDer;
use tokio::sync::mpsc;

use crate::time::{ServerTime, unix_ms};
use nascio_protocol::store::{ColumnStore, Evict, PACK, pack_of, packs_around};

/// Where the client keeps what it received (`client-cache/`, spec §8.3), and how many bytes
/// of columns at most.
#[derive(Clone, Debug)]
pub struct CacheOptions {
    pub root: PathBuf,
    pub column_bytes: u64,
}

/// Cache folder of a world under `root`: `g<generator_version>-<fingerprint>`. `None` if the
/// server's fingerprint is not plain hexadecimal (it becomes a path).
pub fn world_cache_dir(root: &Path, generator_version: u32, fingerprint: &str) -> Option<PathBuf> {
    is_hex(fingerprint).then(|| root.join(format!("g{generator_version}-{fingerprint}")))
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The disk cache of a connection, shared by its tasks.
type Store = Arc<Mutex<ColumnStore>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Packs announced to the server, and the pack of the player when they last were.
#[derive(Default)]
struct Announced {
    packs: BTreeSet<(i32, i32)>,
    at: Option<(i32, i32)>,
}

/// Statistics of the disk cache of a connection.
#[derive(Debug, Default)]
pub struct CacheStats {
    /// Columns announced (`Have`), taken from the disk (`Kept`) and their bytes, and those
    /// missing from it (asked again).
    pub announced: AtomicU64,
    pub hits: AtomicU64,
    pub hit_bytes: AtomicU64,
    pub misses: AtomicU64,
}

/// Clock probes sent one second apart after the handshake, then one every
/// [`PROBE_EVERY`].
const FIRST_PROBES: u32 = 8;
const PROBE_EVERY: Duration = Duration::from_secs(30);

/// What the server sends after the handshake.
#[derive(Debug)]
pub enum Event {
    Msg(ServerMsg),
    Column(Box<Column>),
    /// A coarse far column (`ServerHello::rings`): it replaces the full column held there,
    /// if any.
    Far(Box<FarColumn>),
    /// A horizon tile asked with `ClientMsg::Tiles`, with its compressed bytes (for the disk
    /// cache).
    Tile(Box<HorizonTile>, Vec<u8>),
    /// The sky and far ground asked with `ClientMsg::Sky`, with its compressed bytes (for the
    /// disk cache).
    Sky(Box<WorldSky>, Vec<u8>),
    /// An entity datagram (decode with [`crate::Entities`], then acknowledge its seq).
    Entities(Vec<u8>),
    /// The authoritative state of the player (datagrams: may come late or out of order,
    /// keep the highest tick).
    Player(PlayerState),
    /// The connection ended (reason).
    Closed(String),
}

/// An open connection.
pub struct Connection {
    pub hello: ServerHello,
    /// The server's block table (from `hello.blocks`, validated), for meshing.
    pub blocks: Blocks,
    conn: quinn::Connection,
    out: mpsc::UnboundedSender<ClientMsg>,
    pub events: mpsc::UnboundedReceiver<Event>,
    /// Compressed column bytes received (statistics), full and far columns.
    pub column_bytes: Arc<AtomicU64>,
    pub far_bytes: Arc<AtomicU64>,
    /// The game time as the server runs it (kept up to date by the connection: `Time`
    /// messages, clock probes).
    pub time: Arc<ServerTime>,
    /// The disk cache of the columns, if the server and the caller allow one.
    store: Option<Store>,
    announced: Arc<Mutex<Announced>>,
    pub cache_stats: Arc<CacheStats>,
    rt: tokio::runtime::Handle,
    _endpoint: quinn::Endpoint,
}

impl Connection {
    /// Queues a message on the control stream.
    pub fn send(&self, m: ClientMsg) {
        let _ = self.out.send(m);
    }

    /// The next event, or `None` after `timeout`.
    pub async fn next(&mut self, timeout: Duration) -> Option<Event> {
        tokio::time::timeout(timeout, self.events.recv())
            .await
            .ok()
            .flatten()
    }

    /// Sends movement commands in a datagram (unreliable: the caller repeats the commands
    /// not acknowledged by [`Event::Player`]). A datagram the path cannot carry is dropped.
    pub fn send_commands(&self, c: &Commands) {
        let _ = self.conn.send_datagram(c.encode().into());
    }

    pub fn close(&self) {
        self.send(ClientMsg::Bye);
        self.conn.close(0u32.into(), b"bye");
    }

    /// Round trip time measured by QUIC.
    pub fn rtt(&self) -> Duration {
        self.conn.rtt()
    }

    /// Whether the columns received are kept on the disk.
    pub fn caches_columns(&self) -> bool {
        self.store.is_some()
    }

    /// Announces the columns of the disk cache within `radius_m` of `pos` not announced yet
    /// (`ClientMsg::Have`), when the player enters another pack. Cheap otherwise: call it
    /// as the player moves.
    pub fn announce(&self, pos: [f64; 3], radius_m: u32) {
        let Some(store) = &self.store else { return };
        let (cx, cz) = column_of(pos);
        let packs = {
            let mut a = lock(&self.announced);
            if a.at == Some(pack_of(cx, cz)) {
                return;
            }
            a.at = Some(pack_of(cx, cz));
            let radius = radius_columns(radius_m);
            let new: Vec<(i32, i32)> = packs_around(cx, cz, radius)
                .into_iter()
                .filter(|p| !a.packs.contains(p))
                .collect();
            a.packs.extend(new.iter().copied());
            new
        };
        if packs.is_empty() {
            return;
        }
        let (store, out, stats) = (store.clone(), self.out.clone(), self.cache_stats.clone());
        self.rt.spawn(async move {
            let held = tokio::task::spawn_blocking(move || {
                let mut s = lock(&store);
                packs
                    .into_iter()
                    .flat_map(|p| s.held(p))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            stats
                .announced
                .fetch_add(held.len() as u64, Ordering::Relaxed);
            for columns in held.chunks(MAX_CACHED_PER_MSG) {
                let _ = out.send(ClientMsg::Have {
                    columns: columns.to_vec(),
                    done: false,
                    keeps: true,
                });
            }
        });
    }
}

/// Column of a world position.
fn column_of(pos: [f64; 3]) -> (i32, i32) {
    let cs = f64::from(nascio_core::consts::CHUNK_SIZE);
    ((pos[0] / cs).floor() as i32, (pos[2] / cs).floor() as i32)
}

/// Columns within `radius_m` metres, plus a pack: the player moves before it announces more.
fn radius_columns(radius_m: u32) -> i32 {
    (radius_m.div_ceil(nascio_core::consts::CHUNK_SIZE as u32)) as i32 + PACK
}

/// Connects and logs in. `cert_der` is the server's certificate, trusted as is
/// (self-signed server certificate, pinned by the client).
pub async fn connect(
    addr: SocketAddr,
    cert_der: &[u8],
    name: &str,
    secret: &str,
) -> anyhow::Result<Connection> {
    connect_with(addr, cert_der, name, Auth::Secret(secret.to_owned())).await
}

/// Connects with a secret or a token from the site, without a disk cache.
pub async fn connect_with(
    addr: SocketAddr,
    cert_der: &[u8],
    name: &str,
    auth: Auth,
) -> anyhow::Result<Connection> {
    connect_cached(addr, cert_der, name, auth, None).await
}

/// Connects; with `cache`, keeps the columns received on the disk and announces those it
/// holds around the spawn point before returning (`ClientMsg::Have`).
pub async fn connect_cached(
    addr: SocketAddr,
    cert_der: &[u8],
    name: &str,
    auth: Auth,
    cache: Option<CacheOptions>,
) -> anyhow::Result<Connection> {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(cert_der.to_vec()))?;
    let mut cfg = quinn::ClientConfig::with_root_certificates(Arc::new(roots))?;
    let mut transport = quinn::TransportConfig::default();
    transport
        .max_concurrent_uni_streams(1024u32.into())
        .keep_alive_interval(Some(Duration::from_secs(5)));
    cfg.transport_config(Arc::new(transport));
    let bind: SocketAddr = if addr.is_ipv6() {
        "[::]:0".parse()?
    } else {
        "0.0.0.0:0".parse()?
    };
    let mut endpoint = quinn::Endpoint::client(bind)?;
    endpoint.set_default_client_config(cfg);
    let conn = endpoint
        .connect(addr, "localhost")?
        .await
        .context("connecting")?;
    let (mut send, mut recv) = conn.open_bi().await?;
    let hello = ClientMsg::Hello(ClientHello {
        protocol: nascio_protocol::PROTOCOL_VERSION,
        name: name.to_owned(),
        auth,
    });
    let sent_ms = unix_ms();
    send.write_all(&frame(&to_bytes(&hello)?)).await?;
    let mut de = Deframer::new(MAX_CONTROL_FRAME);
    let first = loop {
        if let Some(f) = de.next_frame()? {
            break f;
        }
        let mut buf = [0u8; 4096];
        let n = tokio::time::timeout(Duration::from_secs(10), recv.read(&mut buf))
            .await
            .context("handshake timed out")??
            .context("server closed the control stream")?;
        de.push(&buf[..n]);
    };
    let hello = match from_bytes::<ServerMsg>(&first)? {
        ServerMsg::Hello(h) => *h,
        ServerMsg::Refused { reason } => bail!("refused by the server: {reason}"),
        m => bail!("unexpected first message {m:?}"),
    };
    let time = Arc::new(ServerTime::new(
        hello.time,
        Probe {
            sent_ms,
            received_ms: unix_ms(),
            server_ms: hello.server_unix_ms,
        },
    ));
    let blocks = Blocks::new(BlockRegistry {
        blocks: hello.blocks.clone(),
    })
    .context("the server's block table")?;
    let max_id = u16::try_from(blocks.len().saturating_sub(1)).unwrap_or(u16::MAX);
    let (out, mut out_rx) = mpsc::unbounded_channel::<ClientMsg>();
    let (ev, events) = mpsc::unbounded_channel();
    // The disk cache: one folder per world and per server history.
    let dir = cache.as_ref().and_then(|c| {
        let id = hello.column_cache.as_deref().filter(|id| is_hex(id))?;
        let world = world_cache_dir(&c.root, hello.generator_version, &hello.fingerprint)?;
        Some((world.join(format!("columns-{id}")), c.column_bytes))
    });
    let store: Option<Store> = match dir {
        Some((dir, cap)) => {
            tokio::task::spawn_blocking(move || ColumnStore::open(&dir, cap, Evict::Farthest))
                .await?
                .ok()
                .map(|s| Arc::new(Mutex::new(s)))
        }
        None => None,
    };
    let cache_stats = Arc::new(CacheStats::default());
    let announced = Arc::new(Mutex::new(Announced::default()));
    // What the disk holds around the spawn point, before the server starts sending.
    let held = match &store {
        Some(store) => {
            let (cx, cz) = column_of(hello.spawn);
            let packs = packs_around(cx, cz, radius_columns(hello.chunk_radius_m));
            {
                let mut a = lock(&announced);
                a.at = Some(pack_of(cx, cz));
                a.packs.extend(packs.iter().copied());
            }
            let store = store.clone();
            tokio::task::spawn_blocking(move || {
                let mut s = lock(&store);
                packs
                    .into_iter()
                    .flat_map(|p| s.held(p))
                    .collect::<Vec<_>>()
            })
            .await?
        }
        None => Vec::new(),
    };
    cache_stats
        .announced
        .fetch_add(held.len() as u64, Ordering::Relaxed);
    let pieces: Vec<&[CachedColumn]> = if held.is_empty() {
        vec![&[]]
    } else {
        held.chunks(MAX_CACHED_PER_MSG).collect()
    };
    for (i, columns) in pieces.iter().enumerate() {
        let _ = out.send(ClientMsg::Have {
            columns: columns.to_vec(),
            done: i + 1 == pieces.len(),
            keeps: store.is_some(),
        });
    }
    // Writer of the control stream.
    tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            let Ok(b) = to_bytes(&m) else { break };
            if send.write_all(&frame(&b)).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    });
    // Clock probes (the answers go to `time`). A weak sender: dropping the connection still
    // ends the control stream.
    let pings = out.downgrade();
    tokio::spawn(async move {
        for k in 0.. {
            let client_ms = unix_ms();
            let Some(tx) = pings.upgrade() else { break };
            if tx.send(ClientMsg::Ping { client_ms }).is_err() {
                break;
            }
            drop(tx);
            let wait = if k < FIRST_PROBES {
                Duration::from_secs(1)
            } else {
                PROBE_EVERY
            };
            tokio::time::sleep(wait).await;
        }
    });
    let latest = Arc::new(Mutex::new(Latest::default()));
    // Reader of the control stream. The time and the clock probes are also read here, and
    // the columns to take from the disk cache (`Kept`).
    let (ev2, time2) = (ev.clone(), time.clone());
    let (store2, latest2, out2, stats2) = (
        store.clone(),
        latest.clone(),
        out.downgrade(),
        cache_stats.clone(),
    );
    tokio::spawn(async move {
        let mut buf = vec![0u8; 16 << 10];
        let reason = loop {
            loop {
                match de.next_frame() {
                    Ok(Some(f)) => match from_bytes::<ServerMsg>(&f) {
                        Ok(m) => {
                            match m {
                                ServerMsg::Pong {
                                    client_ms,
                                    server_unix_ms,
                                } => time2.probe(Probe {
                                    sent_ms: client_ms,
                                    received_ms: unix_ms(),
                                    server_ms: server_unix_ms,
                                }),
                                ServerMsg::Time(flow) => time2.set_flow(flow),
                                ServerMsg::Kept { columns } => {
                                    let Some(out) = out2.upgrade() else { continue };
                                    take_kept(
                                        columns,
                                        store2.clone(),
                                        max_id,
                                        ev2.clone(),
                                        out,
                                        latest2.clone(),
                                        stats2.clone(),
                                    );
                                    continue;
                                }
                                _ => {}
                            }
                            let _ = ev2.send(Event::Msg(m));
                        }
                        Err(e) => return drop(ev2.send(Event::Closed(format!("{e:#}")))),
                    },
                    Ok(None) => break,
                    Err(e) => return drop(ev2.send(Event::Closed(format!("{e:#}")))),
                }
            }
            match recv.read(&mut buf).await {
                Ok(Some(n)) => de.push(&buf[..n]),
                Ok(None) => break "control stream ended".to_owned(),
                Err(e) => break format!("{e}"),
            }
        };
        let _ = ev2.send(Event::Closed(reason));
    });
    // Datagrams: entities and the player's state. A bad one is dropped like a lost one.
    let (c3, ev3) = (conn.clone(), ev.clone());
    tokio::spawn(async move {
        while let Ok(d) = c3.read_datagram().await {
            let event = match server_datagram_kind(&d) {
                Ok(ServerDatagram::Entities) => Event::Entities(d.to_vec()),
                Ok(ServerDatagram::PlayerState) => match PlayerState::decode(&d) {
                    Ok(p) => Event::Player(p),
                    Err(_) => continue,
                },
                Err(_) => continue,
            };
            if ev3.send(event).is_err() {
                break;
            }
        }
    });
    // Columns, tiles and the sky, one unidirectional stream each.
    let c2 = conn.clone();
    let column_bytes = Arc::new(AtomicU64::new(0));
    let far_bytes = Arc::new(AtomicU64::new(0));
    let (cb, fb) = (column_bytes.clone(), far_bytes.clone());
    let store3 = store.clone();
    tokio::spawn(async move {
        while let Ok(mut s) = c2.accept_uni().await {
            let (ev, cb, fb, latest) = (ev.clone(), cb.clone(), fb.clone(), latest.clone());
            let store = store3.clone();
            tokio::spawn(async move {
                let mut kind = [0u8; 1];
                if s.read_exact(&mut kind).await.is_err() {
                    return;
                }
                let Some(kind) = UniKind::from_u8(kind[0]) else {
                    let _ = ev.send(Event::Closed(format!("unknown stream kind {}", kind[0])));
                    return;
                };
                let limit = match kind {
                    UniKind::Column => MAX_COLUMN_BYTES,
                    UniKind::Tile => MAX_TILE_BYTES,
                    UniKind::Sky => MAX_SKY_BYTES,
                    UniKind::Far => MAX_FAR_BYTES,
                };
                let Ok(bytes) = s.read_to_end(limit).await else {
                    return;
                };
                match kind {
                    UniKind::Column => cb.fetch_add(bytes.len() as u64 + 1, Ordering::Relaxed),
                    UniKind::Far => fb.fetch_add(bytes.len() as u64 + 1, Ordering::Relaxed),
                    UniKind::Tile | UniKind::Sky => 0,
                };
                // A column's send number, then the column.
                let (seq, mut bytes) = match kind {
                    UniKind::Column | UniKind::Far => {
                        let mut r = nascio_protocol::varint::Reader::new(&bytes);
                        let Ok(seq) = r.var() else {
                            let _ = ev.send(Event::Closed("bad column stream".into()));
                            return;
                        };
                        (seq, r.rest().to_vec())
                    }
                    UniKind::Tile | UniKind::Sky => (0, bytes),
                };
                let event = match kind {
                    UniKind::Column => Column::decompress(&bytes, max_id)
                        .map(|c| Event::Column(Box::new(c)))
                        .map_err(|e| format!("bad column: {e:#}")),
                    UniKind::Tile => {
                        let bytes = std::mem::take(&mut bytes);
                        decode_tile(&bytes)
                            .map(|t| Event::Tile(Box::new(t), bytes))
                            .map_err(|e| format!("bad horizon tile: {e:#}"))
                    }
                    UniKind::Sky => {
                        let bytes = std::mem::take(&mut bytes);
                        WorldSky::decompress(&bytes)
                            .map(|s| Event::Sky(Box::new(s), bytes))
                            .map_err(|e| format!("bad sky: {e:#}"))
                    }
                    UniKind::Far => FarColumn::decompress(&bytes, max_id)
                        .map(|c| Event::Far(Box::new(c)))
                        .map_err(|e| format!("bad far column: {e:#}")),
                };
                let column = match &event {
                    Ok(Event::Column(c)) => Some((c.cx, c.cz, FULL, c.version)),
                    Ok(Event::Far(c)) => Some((c.cx, c.cz, c.cell, c.version)),
                    _ => None,
                };
                match column {
                    // Under the lock: the events of a column leave in their send order.
                    Some((cx, cz, cell, version)) => {
                        let newer = lock(&latest).newer((cx, cz), seq);
                        if newer {
                            let _ = ev.send(event.unwrap_or_else(Event::Closed));
                            if let Some(store) = store {
                                tokio::task::spawn_blocking(move || {
                                    let _ = lock(&store).put(cx, cz, cell, version, &bytes);
                                });
                            }
                        }
                    }
                    None => {
                        let _ = ev.send(event.unwrap_or_else(Event::Closed));
                    }
                }
            });
        }
    });
    Ok(Connection {
        hello,
        blocks,
        conn,
        out,
        events,
        column_bytes,
        far_bytes,
        time,
        store,
        announced,
        cache_stats,
        rt: tokio::runtime::Handle::current(),
        _endpoint: endpoint,
    })
}

/// Columns read from the disk at a time.
const KEPT_PIECE: usize = 32;

/// Takes the columns of a `Kept` from the disk cache, as if they had been sent (with their
/// send number); asks again those missing or unreadable.
fn take_kept(
    columns: Vec<(CachedColumn, u64)>,
    store: Option<Store>,
    max_id: u16,
    ev: mpsc::UnboundedSender<Event>,
    out: mpsc::UnboundedSender<ClientMsg>,
    latest: Arc<Mutex<Latest>>,
    stats: Arc<CacheStats>,
) {
    for piece in columns.chunks(KEPT_PIECE) {
        let piece = piece.to_vec();
        let (store, ev, out, latest, stats) = (
            store.clone(),
            ev.clone(),
            out.clone(),
            latest.clone(),
            stats.clone(),
        );
        tokio::task::spawn_blocking(move || {
            for (c, seq) in piece {
                let [cx, cz] = c.column;
                let bytes = store
                    .as_ref()
                    .and_then(|s| lock(s).get(cx, cz, c.cell, c.version));
                let event = bytes.as_ref().and_then(|b| {
                    let e = if c.cell == FULL {
                        Column::decompress(b, max_id)
                            .ok()
                            .filter(|col| col.version == c.version)
                            .map(|col| Event::Column(Box::new(col)))
                    } else {
                        FarColumn::decompress(b, max_id)
                            .ok()
                            .filter(|col| col.version == c.version && col.cell == c.cell)
                            .map(|col| Event::Far(Box::new(col)))
                    };
                    e.map(|e| (e, b.len()))
                });
                match event {
                    Some((e, n)) => {
                        stats.hits.fetch_add(1, Ordering::Relaxed);
                        stats.hit_bytes.fetch_add(n as u64, Ordering::Relaxed);
                        if lock(&latest).newer((cx, cz), seq) {
                            let _ = ev.send(e);
                        }
                    }
                    None => {
                        stats.misses.fetch_add(1, Ordering::Relaxed);
                        let _ = out.send(ClientMsg::Resend { column: c.column });
                    }
                }
            }
        });
    }
}

/// Send number of the latest column received for each column (full or far).
#[derive(Default)]
struct Latest {
    seqs: std::collections::BTreeMap<(i32, i32), u64>,
    max: u64,
}

impl Latest {
    /// Entries kept at most before the old ones are dropped.
    const CAP: usize = 200_000;

    /// Whether send `seq` of column `k` is newer than the one received; records it if so.
    fn newer(&mut self, k: (i32, i32), seq: u64) -> bool {
        if self.seqs.get(&k).is_some_and(|&s| s >= seq) {
            return false;
        }
        self.seqs.insert(k, seq);
        self.max = self.max.max(seq);
        if self.seqs.len() > Self::CAP {
            // A stream left behind by this many later ones is long gone.
            let floor = self.max.saturating_sub(Self::CAP as u64 / 2);
            self.seqs.retain(|_, s| *s >= floor);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_send_of_a_column_is_dropped() {
        let mut l = Latest::default();
        assert!(l.newer((1, 2), 5));
        assert!(
            !l.newer((1, 2), 3),
            "the far column sent before the full one"
        );
        assert!(!l.newer((1, 2), 5));
        assert!(l.newer((1, 2), 6));
        assert!(l.newer((2, 2), 1), "another column");
        for k in 0..Latest::CAP as i32 + 10 {
            l.newer((k, 0), 100 + k as u64);
        }
        assert!(l.seqs.len() <= Latest::CAP);
    }
}
