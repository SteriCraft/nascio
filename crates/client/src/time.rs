//! The game time as the server runs it: its [`TimeFlow`] (real time, or set by its
//! administrator) read on the server's UTC, which the client estimates from its own clock
//! and the offset measured by `Ping`/`Pong` ([`ClockSync`]). No internal clock (invariant 6).

use std::sync::Mutex;

use nascio_core::time::{GameClock, GameTime, TimeFlow};
use nascio_protocol::clock::{ClockSync, Probe};

/// The client's UTC time, ms since the Unix epoch.
pub fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// The server's time flow and the offset of the client's clock.
#[derive(Debug, Default)]
pub struct ServerTime {
    inner: Mutex<(TimeFlow, ClockSync)>,
}

impl ServerTime {
    /// From the hello: its flow, and the handshake as the first clock probe.
    pub fn new(flow: TimeFlow, probe: Probe) -> Self {
        let mut sync = ClockSync::default();
        sync.add(probe);
        Self {
            inner: Mutex::new((flow, sync)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (TimeFlow, ClockSync)> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The server set the time (`ServerMsg::Time`).
    pub fn set_flow(&self, flow: TimeFlow) {
        self.lock().0 = flow;
    }

    pub fn flow(&self) -> TimeFlow {
        self.lock().0
    }

    /// A `Pong` came back.
    pub fn probe(&self, p: Probe) {
        self.lock().1.add(p);
    }

    /// Offset of the client's clock from the server's, ms (to add to the client's).
    pub fn offset_ms(&self) -> i64 {
        self.lock().1.offset()
    }

    /// The server's UTC time now, as estimated, ms since the Unix epoch.
    pub fn server_unix_ms(&self) -> i64 {
        unix_ms() + self.offset_ms()
    }

    /// The game time now, as the server runs it.
    pub fn now(&self, clock: &GameClock) -> GameTime {
        let (flow, sync) = *self.lock();
        flow.at(clock, unix_ms() + sync.offset())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_server_flow_and_clock() {
        let clock = GameClock::default();
        // The client's clock runs 10 s behind the server's.
        let now = unix_ms();
        let t = ServerTime::new(
            TimeFlow::Real,
            Probe {
                sent_ms: now - 20,
                received_ms: now,
                server_ms: now - 10 + 10_000,
            },
        );
        assert_eq!(t.offset_ms(), 10_000);
        let real = t.now(&clock).seconds();
        let expected = TimeFlow::Real.at(&clock, unix_ms() + 10_000).seconds();
        assert!((real - expected).abs() < 1.0, "{real} {expected}");
        // Paused at game second 42 by the server.
        t.set_flow(TimeFlow::set(GameTime::from_seconds(42.0), now, 0.0));
        assert_eq!(t.now(&clock).seconds(), 42.0);
    }
}
