use crate::opt_env_var;
use crate::service::state::StateHandle;
use chrono::Utc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

/// Liveness signals the supervisor tracks. Each is a heartbeat that a healthy
/// subsystem bumps regularly; if any one goes stale while the others may still
/// look alive (the exact shape of the bug in `CLAUDE.md` / issue #227) the
/// supervisor restarts the process so the container comes back clean.
///
/// `MqttLoop` and `ServeHeartbeat` are deliberately independent and must not be
/// collapsed into one: `MqttLoop` alone would miss a stuck serve/publish loop,
/// and `ServeHeartbeat` alone would miss a wedged receive/dispatch path. Both
/// are kept fresh even on an otherwise-idle bridge (no HA commands) by the
/// supervisor's own periodic heartbeat below, so neither starves in normal
/// operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// A publish to the Home Assistant MQTT broker last succeeded. Fed by every
    /// real publish plus the supervisor's own periodic heartbeat publish, so it
    /// proves the serve/publish path independent of external MQTT traffic.
    ServeHeartbeat,
    /// The periodic device state-poll loop last completed an iteration.
    PollLoop,
    /// The MQTT client's receive/dispatch loop last observed an event (message,
    /// disconnect, or (re)connect). The supervisor's heartbeat publish targets a
    /// topic the bridge subscribes to, so it round-trips back as a real inbound
    /// message and keeps this fresh even with zero external MQTT traffic —
    /// while a genuinely wedged receive/dispatch path still starves it.
    MqttLoop,
}

impl Signal {
    const ALL: [Signal; 3] = [Signal::ServeHeartbeat, Signal::PollLoop, Signal::MqttLoop];

    fn index(self) -> usize {
        match self {
            Signal::ServeHeartbeat => 0,
            Signal::PollLoop => 1,
            Signal::MqttLoop => 2,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Signal::ServeHeartbeat => "serve-heartbeat",
            Signal::PollLoop => "poll-loop",
            Signal::MqttLoop => "mqtt-loop",
        }
    }
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Tracks the last time each [`Signal`] was observed and decides when the
/// process has stalled.
pub struct Watchdog {
    last_seen: [AtomicI64; 3],
    /// A signal not seen within this window is considered wedged. `None`
    /// disables the supervisor entirely (`GOVEE_WATCHDOG_TIMEOUT=0`).
    timeout: Option<Duration>,
}

impl Default for Watchdog {
    fn default() -> Self {
        Self::new(Some(Duration::from_secs(300)))
    }
}

impl Watchdog {
    pub fn new(timeout: Option<Duration>) -> Self {
        let start = now_ms();
        Self {
            last_seen: std::array::from_fn(|_| AtomicI64::new(start)),
            timeout,
        }
    }

    /// Build from the `GOVEE_WATCHDOG_TIMEOUT` environment variable (seconds).
    /// Unset -> 300s default. `0` -> disabled.
    pub fn from_env() -> anyhow::Result<Self> {
        let timeout = match opt_env_var::<u64>("GOVEE_WATCHDOG_TIMEOUT")? {
            None => Some(Duration::from_secs(300)),
            Some(0) => None,
            Some(secs) => Some(Duration::from_secs(secs)),
        };
        Ok(Self::new(timeout))
    }

    pub fn is_enabled(&self) -> bool {
        self.timeout.is_some()
    }

    /// Record that `signal` was just observed alive.
    pub fn note(&self, signal: Signal) {
        self.last_seen[signal.index()].store(now_ms(), Ordering::Relaxed);
    }

    fn age(&self, signal: Signal) -> Duration {
        let millis =
            now_ms().saturating_sub(self.last_seen[signal.index()].load(Ordering::Relaxed));
        Duration::from_millis(millis.max(0) as u64)
    }

    /// Signals whose last observation is older than the configured timeout,
    /// together with their age. Empty when healthy or disabled.
    pub fn stale_signals(&self) -> Vec<(Signal, Duration)> {
        let Some(timeout) = self.timeout else {
            return vec![];
        };
        Signal::ALL
            .into_iter()
            .filter_map(|signal| {
                let age = self.age(signal);
                (age > timeout).then_some((signal, age))
            })
            .collect()
    }
}

/// Supervisor task: periodically checks the [`Watchdog`] heartbeats and actively
/// re-asserts availability on the MQTT broker, plus publishes a loopback
/// heartbeat that proves the receive/dispatch path is alive (see [`Signal::MqttLoop`]).
/// If a heartbeat goes stale, or either publish fails, it logs loudly and exits
/// the process so the container/add-on restart policy brings the bridge back in
/// a clean state.
pub async fn run_supervisor(state: StateHandle) {
    const STARTUP_GRACE: Duration = Duration::from_secs(120);
    const CHECK_INTERVAL: Duration = Duration::from_secs(30);
    const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);

    if !state.watchdog().is_enabled() {
        log::info!("watchdog supervisor disabled (GOVEE_WATCHDOG_TIMEOUT=0)");
        return;
    }

    log::info!("watchdog supervisor started");
    tokio::time::sleep(STARTUP_GRACE).await;

    let mut last_probe = std::time::Instant::now();
    loop {
        tokio::time::sleep(CHECK_INTERVAL).await;

        let stale = state.watchdog().stale_signals();
        if !stale.is_empty() {
            for (signal, age) in &stale {
                log::error!(
                    "WATCHDOG: liveness signal '{}' has been stale for {age:?}; \
                     the bridge is wedged",
                    signal.label()
                );
            }
            log::error!("WATCHDOG: restarting the process so it can recover cleanly");
            std::process::exit(1);
        }

        if last_probe.elapsed() >= HEARTBEAT_INTERVAL {
            last_probe = std::time::Instant::now();
            if let Some(hass) = state.get_hass_client().await {
                match hass
                    .publish(crate::service::hass::availability_topic(), "online")
                    .await
                {
                    Ok(()) => log::trace!("watchdog: re-asserted availability"),
                    Err(err) => {
                        log::error!(
                            "WATCHDOG: active probe publish failed ({err:#}); \
                             restarting the process so it can recover cleanly"
                        );
                        std::process::exit(1);
                    }
                }

                // Loopback: the bridge subscribes to this topic (see
                // `build_router` in `service::hass`), so publishing here comes
                // back as a real inbound event and proves the receive/dispatch
                // path is alive, not just assumed idle-healthy.
                match hass
                    .publish(
                        crate::service::hass::watchdog_heartbeat_topic(),
                        now_ms().to_string(),
                    )
                    .await
                {
                    Ok(()) => log::trace!("watchdog: published loopback heartbeat"),
                    Err(err) => {
                        log::error!(
                            "WATCHDOG: loopback heartbeat publish failed ({err:#}); \
                             restarting the process so it can recover cleanly"
                        );
                        std::process::exit(1);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_signals_are_not_stale() {
        let wd = Watchdog::new(Some(Duration::from_secs(60)));
        wd.note(Signal::ServeHeartbeat);
        wd.note(Signal::PollLoop);
        wd.note(Signal::MqttLoop);
        assert!(wd.stale_signals().is_empty());
    }

    #[test]
    fn stale_signal_is_detected() {
        let wd = Watchdog::new(Some(Duration::from_millis(1)));
        // Backdate one signal well past the threshold.
        wd.last_seen[Signal::PollLoop.index()].store(now_ms() - 5_000, Ordering::Relaxed);
        wd.note(Signal::ServeHeartbeat);
        wd.note(Signal::MqttLoop);

        let stale = wd.stale_signals();
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].0, Signal::PollLoop);
    }

    #[test]
    fn disabled_watchdog_never_reports_stale() {
        let wd = Watchdog::new(None);
        wd.last_seen[Signal::PollLoop.index()].store(0, Ordering::Relaxed);
        assert!(!wd.is_enabled());
        assert!(wd.stale_signals().is_empty());
    }

    /// Regression test for the false-positive restart loop: on an idle bridge
    /// (no HA commands) the only periodic source for `MqttLoop`/`ServeHeartbeat`
    /// is the supervisor's own ~60s heartbeat. As long as every signal was last
    /// pinged within one heartbeat interval, none should read as stale — even
    /// across many simulated cycles with no other inbound traffic.
    ///
    /// `Watchdog` timestamps via `chrono::Utc::now()` (wall clock), which
    /// `tokio::time::pause`/`advance` cannot mock, so cycles are simulated by
    /// backdating `last_seen` directly rather than by sleeping.
    #[test]
    fn idle_bridge_stays_healthy_via_heartbeat() {
        let timeout = Duration::from_secs(300);
        let wd = Watchdog::new(Some(timeout));
        let heartbeat_interval_ms = Duration::from_secs(60).as_millis() as i64;

        for step in 1..=7 {
            let ping_ms = now_ms() - heartbeat_interval_ms;
            for signal in [Signal::ServeHeartbeat, Signal::MqttLoop, Signal::PollLoop] {
                wd.last_seen[signal.index()].store(ping_ms, Ordering::Relaxed);
            }
            assert!(
                wd.stale_signals().is_empty(),
                "step {step}: signal went stale despite regular heartbeat pings"
            );
        }
    }

    /// A signal that stops being pinged (a genuine wedge) must still be caught
    /// even while the others stay healthy — this is what the heartbeat fix
    /// above must not paper over.
    #[test]
    fn genuinely_stalled_signal_is_still_caught() {
        let timeout = Duration::from_secs(300);
        let wd = Watchdog::new(Some(timeout));

        wd.note(Signal::ServeHeartbeat);
        wd.note(Signal::PollLoop);
        // Simulate a wedged receive/dispatch path: MqttLoop hasn't been
        // pinged in longer than the timeout, unlike the other two signals.
        wd.last_seen[Signal::MqttLoop.index()].store(
            now_ms() - (timeout.as_millis() as i64 + 5_000),
            Ordering::Relaxed,
        );

        let stale = wd.stale_signals();
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].0, Signal::MqttLoop);
    }
}
