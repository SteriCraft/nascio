//! Nascio network protocol (`docs/world-spec.md` §8).
//!
//! Pure data, no networking: the chunk codec v2 and column batches ([`chunk`]), the far ring's
//! coarse columns ([`far`]), framed
//! control messages ([`messages`], [`frame`]), quantized entity states ([`entity`]), horizon
//! tiles ([`horizon`]), the sky and far ground ([`sky`]), the player's commands and state
//! ([`player`]) and the clock offset estimate of the client ([`clock`]). The transport (QUIC) lives in the server and the client.

pub mod chunk;
pub mod clock;
pub mod discovery;
pub mod entity;
pub mod far;
pub mod frame;
pub mod horizon;
pub mod inventory;
pub mod messages;
pub mod player;
pub mod sky;
pub mod store;
pub mod varint;

/// Version of the protocol, checked at the handshake. Any change of a message or a codec
/// increments it. v5: the block table (definitions, not only names) in `ServerHello`. v6: `ClientHello.auth`, a
/// secret or a token signed by the site. v7: chat (`ClientMsg::Chat`, `ServerMsg::Chat`). v8: horizon
/// tiles and `WorldSky` ([`ClientMsg::Tiles`], [`ClientMsg::Sky`]), a [`UniKind`] byte before
/// every unidirectional stream. v9: authoritative movement: numbered commands and the player's
/// state in datagrams ([`player`]), a [`ServerDatagram`] or [`ClientDatagram`] byte before every
/// datagram, `PlayerParams` in `ServerHello`; `Move` and `Correct` removed. v10: the server simulates the players:
/// `ServerMsg::Died` / `Respawned`, `ClientMsg::Respawn` and `Fly`, `SetBlock.cmd`. v11:
/// `ClientMsg::Resend` (the client's prediction, chantier 5.4). v12: `ServerHello.admin` (only
/// administrators ask to fly). v13: god mode and the inventory (`ClientMsg::God`,
/// `SetBlock.slot`, `ServerMsg::God` and `Inventory`). v14: `ClientMsg::ViewRadius` (the client's
/// view distance bounds the columns it gets). v15: `BlockDef.render` (L3: foliage declared by
/// the world's block table, not deduced from block names). v16: teleportation
/// (`ServerMsg::Teleported`, `Chat::Teleported`, `Chat::Command`). v17: the air's drag on a fall
/// (`PlayerParams.terminal_speed`, `drag_pressure_hpa`, `atmosphere`). v18: the game time
/// set by the server (`ServerHello.time`, `ServerMsg::Time`). v19: the far view sent by the
/// server: coarse far columns ([`UniKind::Far`], [`far::FarColumn`]) by rings
/// (`ServerHello.rings`); a send number (varint) after the kind of a column or far column
/// stream. v20: columns kept by the client's disk cache (`ServerHello.column_cache`,
/// `ClientMsg::Have`, `ServerMsg::Kept`); a column's version is the last edit of its 3 × 3
/// columns. v21: the commands a player may write in the chat (`Chat::Commands`, `/help`).
/// v22: horizon tile level 0 is of 4 m (it was 16 m): level `L` of before is level `L + 2`.
/// v23: the reduced climate of `WorldSky` also carries the precipitation and the wind.
/// v24: `WorldSky` carries the weather's key, settings and calibration.
///
/// [`ClientMsg::Tiles`]: messages::ClientMsg::Tiles
/// [`ClientMsg::Sky`]: messages::ClientMsg::Sky
pub const PROTOCOL_VERSION: u32 = 24;

/// First byte of a unidirectional stream from the server: what follows. A column or a far
/// column is then preceded by its send number (varint), growing over the connection: the
/// client keeps the latest of each column, whatever the order the streams arrive in (a far
/// column replacing a full one, or the reverse after a move).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum UniKind {
    /// A column batch ([`chunk::Column`]).
    Column = 0,
    /// A horizon tile ([`horizon::decode_tile`]).
    Tile = 1,
    /// The sky and far ground ([`sky::WorldSky`]).
    Sky = 2,
    /// A coarse far column ([`far::FarColumn`]).
    Far = 3,
}

impl UniKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Column),
            1 => Some(Self::Tile),
            2 => Some(Self::Sky),
            3 => Some(Self::Far),
            _ => None,
        }
    }
}

/// First byte of a datagram from the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ServerDatagram {
    /// Entity states ([`entity`]).
    Entities = 0,
    /// The player's own state ([`player::PlayerState`]).
    PlayerState = 1,
}

impl ServerDatagram {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Entities),
            1 => Some(Self::PlayerState),
            _ => None,
        }
    }
}

/// First byte of a datagram from the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ClientDatagram {
    /// Numbered commands ([`player::Commands`]).
    Input = 0,
}
