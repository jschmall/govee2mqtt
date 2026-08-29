use crate::opt_env_var;
use crate::service::state::StateHandle;
use chrono::Utc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

/// Liveness signals the supervisor tracks. Each is a heartbeat that a healthy
/// subsystem bumps regularly; if any one goes stale while the others may still
/// look alive (the exact shape of the bug in `CLAUDE.md` / issue #227) the
/// supervisor restarts the process so the container comes back clean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// A publish to the Home Assistant MQTT broker last succeeded.
    MqttPublish,
    /// The periodic device state-poll loop last completed an iteration.
    PollLoop,
    /// The Home Assistant MQTT event loop last received an event.
    MqttEvent,
}

impl Signal {
    const ALL: [Signal; 3] = [Signal::MqttPublish, Signal::PollLoop, Signal::MqttEvent];

    fn index(self) -> usize {
        match self {
            Signal::MqttPublish => 0,
            Signal::PollLoop => 1,
            Signal::MqttEvent => 2,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Signal::MqttPublish => "mqtt-publish",
            Signal::PollLoop => "poll-loop",
            Signal::MqttEvent => "mqtt-event",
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
/// re-asserts availability on the MQTT broker. If a heartbeat goes stale, or the
/// active probe publish times out, it logs loudly and exits the process so the
/// container/add-on restart policy brings the bridge back in a clean state.
pub async fn run_supervisor(state: StateHandle) {
    const STARTUP_GRACE: Duration = Duration::from_secs(120);
    const CHECK_INTERVAL: Duration = Duration::from_secs(30);
    const PROBE_INTERVAL: Duration = Duration::from_secs(60);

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

        if last_probe.elapsed() >= PROBE_INTERVAL {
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
        wd.note(Signal::MqttPublish);
        wd.note(Signal::PollLoop);
        wd.note(Signal::MqttEvent);
        assert!(wd.stale_signals().is_empty());
    }

    #[test]
    fn stale_signal_is_detected() {
        let wd = Watchdog::new(Some(Duration::from_millis(1)));
        // Backdate one signal well past the threshold.
        wd.last_seen[Signal::PollLoop.index()].store(now_ms() - 5_000, Ordering::Relaxed);
        wd.note(Signal::MqttPublish);
        wd.note(Signal::MqttEvent);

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
}
