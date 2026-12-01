//! Server settings (TOML, every field optional).

use std::net::SocketAddr;

use nascio_physics::PlayerParams;
use nascio_protocol::far::{FULL, Ring};
use serde::{Deserialize, Serialize};

/// The settings of the column caches and of the columns built ahead, as the start dialog
/// edits them (the same fields of [`ServerConfig`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheSettings {
    pub cache_mb: u64,
    pub cache_mb_per_player: u64,
    pub cache_max_mb: u64,
    pub disk_cache_mb: u64,
    pub prefetch_spawn_m: u32,
    pub prefetch_speed: f64,
    pub prefetch_ahead_s: f64,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self::of(&ServerConfig::default())
    }
}

impl CacheSettings {
    /// The settings of `cfg`.
    pub fn of(cfg: &ServerConfig) -> Self {
        Self {
            cache_mb: cfg.cache_mb,
            cache_mb_per_player: cfg.cache_mb_per_player,
            cache_max_mb: cfg.cache_max_mb,
            disk_cache_mb: cfg.disk_cache_mb,
            prefetch_spawn_m: cfg.prefetch_spawn_m,
            prefetch_speed: cfg.prefetch_speed,
            prefetch_ahead_s: cfg.prefetch_ahead_s,
        }
    }

    /// Writes them into `cfg`.
    pub fn apply(&self, cfg: &mut ServerConfig) {
        cfg.cache_mb = self.cache_mb;
        cfg.cache_mb_per_player = self.cache_mb_per_player;
        cfg.cache_max_mb = self.cache_max_mb;
        cfg.disk_cache_mb = self.disk_cache_mb;
        cfg.prefetch_spawn_m = self.prefetch_spawn_m;
        cfg.prefetch_speed = self.prefetch_speed;
        cfg.prefetch_ahead_s = self.prefetch_ahead_s;
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    /// UDP address to listen on.
    pub bind: SocketAddr,
    /// Simulation ticks per second.
    pub tick_hz: u32,
    /// The journal of the deltas is forced to the disk this often (group commit), ms.
    pub fsync_interval_ms: u64,
    /// Largest radius of the chunk columns sent around each player, metres; a client asks
    /// less with its view distance (`ClientMsg::ViewRadius`).
    pub chunk_radius_m: u32,
    /// Columns are dropped by a client beyond the radius plus this margin, metres; a column
    /// leaving a ring for a coarser one keeps its level within this margin too.
    pub forget_margin_m: u32,
    /// Bytes per second a client may receive: entities first, then edits, then columns.
    pub client_budget_bytes_per_s: u32,
    /// Entities within this distance of a player are replicated to them, metres.
    pub entity_radius_m: f64,
    /// Entities sent each tick by priority (the closest, the longest unsent).
    pub entity_fast: usize,
    /// Every entity in range is sent at least this often, Hz.
    pub entity_min_hz: u32,
    /// Size of an entity datagram at most, bytes (lowered to what the path allows).
    pub max_datagram_bytes: usize,
    /// Threads replicating the entities at the end of a tick (one client per task).
    pub replication_threads: usize,
    /// Columns being prepared or sent at once for one client.
    pub columns_in_flight: usize,
    /// Memory cache of the compressed columns (full and far), MB: `cache_mb_per_player`
    /// for each player online (about a view of 4 096 m), within `cache_mb` and
    /// `cache_max_mb`.
    pub cache_mb: u64,
    pub cache_mb_per_player: u64,
    pub cache_max_mb: u64,
    /// Disk cache of the compressed columns, MB (`<data>/column-cache/`; 0: none). The least
    /// recently used packs of 800 m go first beyond it.
    pub disk_cache_mb: u64,
    /// Columns are built ahead, when no player waits, around the spawn sites (this radius,
    /// metres; 0: none) and ahead of the players moving fast.
    pub prefetch_spawn_m: u32,
    /// Players moving faster than this get the columns ahead of them built in advance
    /// (where they will be in `prefetch_ahead_s`), m/s (0: none).
    pub prefetch_speed: f64,
    pub prefetch_ahead_s: f64,
    /// Compressed horizon tiles kept in memory (1 to 2 KB each; a horizon of the highest
    /// quality is about 9 000 tiles).
    pub cache_tiles: usize,
    /// Horizon tiles a client may have waiting; more requests are dropped (a whole horizon
    /// of the highest quality must fit).
    pub max_queued_tiles: usize,
    /// Threads generating columns (0: all cores but two).
    pub generation_threads: usize,
    /// Players at once.
    pub max_players: usize,
    /// One spawn point for every player (x, z in metres; tests, events), standing on the
    /// surface. Absent: each account gets its own point near a spawn site.
    pub spawn_xz: Option<[f64; 2]>,
    /// Spawn sites of the world, drawn from its seed at the first start
    /// (`<data>/server/spawn_sites.toml`).
    pub spawn_sites: usize,
    /// A new account's point lies within this distance of a site drawn at random (m).
    pub spawn_radius_m: f64,
    /// Sites and points stand lower than this (m); they are on dry land, outside the polar
    /// band.
    pub spawn_max_elevation_m: f64,
    /// An unknown name creates its account at login (otherwise accounts are made with the
    /// console's `adduser`). For development and tests; off by default.
    pub open_registration: bool,
    /// Who may log in with a secret: `admin` (administrators only), `all` or `none`. Players
    /// log in with a token from the site.
    pub secret_login: SecretLogin,
    /// The site's Ed25519 public key (base64url, from `site keygen`); empty: no tokens.
    pub site_public_key: String,
    /// This server's name in the tokens (their audience). `dev` is refused unless the server
    /// listens on a local address only: a public server needs its own name, or a token made
    /// for another `dev` server would open it.
    pub server_id: String,
    /// Argon2id cost of new accounts: memory (KiB) and passes.
    pub account_hash_kib: u32,
    pub account_hash_passes: u32,
    /// Secret hashes computed at once (0: half the cores). Logins beyond wait their turn
    /// instead of taking every core during a rush of connections.
    pub account_hash_concurrency: usize,
    /// Receive and send buffers asked for the UDP socket, bytes (0: the system default).
    /// On Linux the kernel caps them at `net.core.rmem_max` / `wmem_max`.
    pub udp_buffer_bytes: usize,
    /// Failed logins allowed per address and minute.
    pub login_failures_per_min: usize,
    /// Control messages a client may send per second, and in a burst.
    pub control_msgs_per_s: f64,
    pub control_burst: f64,
    /// Block edits a client may ask per second, and in a burst.
    pub edits_per_s: f64,
    pub edits_burst: f64,
    /// Chat lines a client may send per second, and in a burst (more are dropped).
    pub chat_per_s: f64,
    pub chat_burst: f64,
    /// UDP port answering the local network's scans (`nascio_protocol::discovery`), on the
    /// address of `bind` (0: no answer).
    pub discovery_port: u16,
    /// Refused messages (over a limit) after which a client is kicked.
    pub kick_after_violations: u32,
    /// Acks over the limit are dropped without counting as violations (a
    /// backlog after a stall of the link), but a client still over the limit after this
    /// many seconds, with no pause of `Overrun::GAP`, is kicked (0: never).
    pub overrun_kick_after_s: f64,
    /// Command datagrams (`nascio_protocol::player`) a client may send per second, and in a
    /// burst (more are dropped; the next ones repeat their commands).
    pub input_datagrams_per_s: f64,
    pub input_datagrams_burst: f64,
    /// Farthest cell a player may edit, from its eyes after the command it clicked at to
    /// the nearest point of the cell, m (0: not checked).
    pub edit_reach_m: f64,
    /// Columns the simulation keeps decoded to move the players (about; each holds tens to
    /// hundreds of KB).
    pub sim_columns: usize,
    /// The last position of the players online is kept with their account this often, s
    /// (also at departure and at a clean stop; 0: only then).
    pub position_save_s: u32,
    /// Journal size above which the modified regions are written to their files, bytes.
    pub checkpoint_bytes: u64,
    /// Levels of the columns sent, by distance (`[[rings]]`, `until_m` and `cell`): full
    /// columns (cell 1) near the player, then far columns in cells of 4 or 8 blocks; none
    /// beyond the last ring (and beyond `chunk_radius_m`).
    pub rings: Vec<Ring>,
    /// Full columns within this distance are sent before the far ones, metres: the ground
    /// around the player first, then the far view, then the other full columns (512: the
    /// whole full ring by default).
    pub near_first_m: u32,
    /// The horizon tiles asked go once the full columns within this distance are sent,
    /// before the other columns, metres (the client's chunks wait for its horizon).
    pub tiles_after_m: u32,
    /// Within each of these parts, the columns ahead of the player (its motion, or its gaze
    /// when it stands still) go before those on the sides and behind (`[ahead]`,
    /// `nascio_core::ahead`).
    pub ahead: nascio_core::ahead::Ahead,
    /// The physics of the players (`[player]`), sent to the clients at the handshake.
    pub player: PlayerParams,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7777".parse().expect("address"),
            tick_hz: 20,
            fsync_interval_ms: 50,
            chunk_radius_m: 4_160,
            forget_margin_m: 64,
            client_budget_bytes_per_s: 1 << 20,
            entity_radius_m: 256.0,
            entity_fast: 64,
            entity_min_hz: 5,
            max_datagram_bytes: 1_200,
            replication_threads: 4,
            columns_in_flight: 16,
            cache_mb: 256,
            cache_mb_per_player: 32,
            cache_max_mb: 4_096,
            disk_cache_mb: 8_192,
            prefetch_spawn_m: 1_024,
            prefetch_speed: 8.0,
            prefetch_ahead_s: 8.0,
            cache_tiles: 32_768,
            max_queued_tiles: 16_384,
            generation_threads: 0,
            max_players: 1_000,
            spawn_xz: None,
            spawn_sites: 10,
            spawn_radius_m: 300.0,
            spawn_max_elevation_m: 1_000.0,
            checkpoint_bytes: 16 << 20,
            open_registration: false,
            secret_login: SecretLogin::Admin,
            site_public_key: String::new(),
            server_id: DEV_SERVER_ID.to_owned(),
            account_hash_kib: 19 * 1024,
            account_hash_passes: 2,
            account_hash_concurrency: 0,
            udp_buffer_bytes: 4 << 20,
            login_failures_per_min: 5,
            control_msgs_per_s: 200.0,
            control_burst: 400.0,
            edits_per_s: 20.0,
            edits_burst: 40.0,
            chat_per_s: 1.0,
            chat_burst: 5.0,
            discovery_port: nascio_protocol::discovery::DISCOVERY_PORT,
            kick_after_violations: 500,
            overrun_kick_after_s: 10.0,
            input_datagrams_per_s: 40.0,
            input_datagrams_burst: 40.0,
            edit_reach_m: 5.0,
            sim_columns: 2_048,
            position_save_s: 60,
            rings: vec![
                // Full columns where the client draws full resolution
                // (`FULL_DETAIL_MAX_M`); cells of 2 beyond, as it draws them (author's
                // decision, 2026-11-30).
                Ring {
                    until_m: 512,
                    cell: FULL,
                },
                Ring {
                    until_m: 1_024,
                    cell: 2,
                },
                Ring {
                    until_m: 2_048,
                    cell: 4,
                },
                Ring {
                    until_m: 4_096,
                    cell: 8,
                },
            ],
            near_first_m: 512,
            tiles_after_m: 128,
            ahead: nascio_core::ahead::Ahead::default(),
            player: PlayerParams::default(),
        }
    }
}

/// Who may log in with a secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretLogin {
    /// Administrators only (`admin <name> on`, or `adduser … admin`).
    Admin,
    /// Every account (development; `open_registration` then creates accounts).
    All,
    /// Nobody: tokens only.
    None,
}

/// The default `server_id`, for servers on this machine only.
pub const DEV_SERVER_ID: &str = "dev";

impl ServerConfig {
    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }

    /// Settings the server refuses to start with.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (0.0..=10.0).contains(&self.ahead.weight)
                && self.ahead.near_m >= 0.0
                && self.ahead.moving_m_s >= 0.0,
            "[ahead]: weight within 0..=10, near_m and moving_m_s not negative"
        );
        anyhow::ensure!(!self.server_id.trim().is_empty(), "server_id is empty");
        anyhow::ensure!(
            self.server_id != DEV_SERVER_ID || self.bind.ip().is_loopback(),
            "server_id \"{DEV_SERVER_ID}\" is for local servers: give this server its own server_id (or --server-id) to listen on {}",
            self.bind
        );
        anyhow::ensure!(
            (1..=1_000).contains(&self.spawn_sites),
            "spawn_sites is between 1 and 1000"
        );
        anyhow::ensure!(
            self.spawn_radius_m >= 0.0 && self.spawn_radius_m <= 10_000.0,
            "spawn_radius_m is between 0 and 10000"
        );
        nascio_protocol::far::check_rings(&self.rings)?;
        anyhow::ensure!(
            self.cache_mb <= self.cache_max_mb,
            "cache_mb is at most cache_max_mb"
        );
        anyhow::ensure!(
            self.prefetch_speed >= 0.0 && (0.0..=60.0).contains(&self.prefetch_ahead_s),
            "prefetch_speed is positive and prefetch_ahead_s between 0 and 60"
        );
        self.player
            .validate(self.tick_hz)
            .map_err(anyhow::Error::msg)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_unknown_keys_fail() {
        let c = ServerConfig::default();
        assert_eq!(
            toml::from_str::<ServerConfig>(&toml::to_string(&c).unwrap()).unwrap(),
            c
        );
        assert_eq!(
            toml::from_str::<ServerConfig>("tick_hz = 10")
                .unwrap()
                .tick_hz,
            10
        );
        assert!(toml::from_str::<ServerConfig>("tick = 10").is_err());
        // The cache settings go in and out whole.
        let mut c = ServerConfig::default();
        let s = CacheSettings {
            disk_cache_mb: 1,
            prefetch_ahead_s: 3.5,
            ..CacheSettings::default()
        };
        s.apply(&mut c);
        assert_eq!(CacheSettings::of(&c), s);
        assert_eq!((c.disk_cache_mb, c.prefetch_ahead_s), (1, 3.5));
        let r = toml::from_str::<ServerConfig>(
            "[[rings]]\nuntil_m = 512\ncell = 1\n[[rings]]\nuntil_m = 1024\ncell = 8\n",
        )
        .unwrap();
        assert_eq!(r.rings.len(), 2);
        assert!(r.validate().is_ok());
        assert_eq!(
            toml::from_str::<ServerConfig>("secret_login = \"none\"")
                .unwrap()
                .secret_login,
            SecretLogin::None
        );
    }

    #[test]
    fn a_public_server_needs_its_own_id() {
        let mut c = ServerConfig::default();
        assert!(c.validate().is_ok(), "local by default");
        for bind in ["0.0.0.0:7777", "192.168.1.128:7777", "[::]:7777"] {
            c.bind = bind.parse().unwrap();
            assert!(c.validate().is_err(), "{bind}");
        }
        c.server_id = "eu-1".into();
        assert!(c.validate().is_ok());
        c.server_id = " ".into();
        assert!(c.validate().is_err());
        c.server_id = DEV_SERVER_ID.into();
        c.bind = "[::1]:7777".parse().unwrap();
        assert!(c.validate().is_ok());
    }
}
