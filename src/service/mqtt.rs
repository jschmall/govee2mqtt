use mosquitto_rs::{Client, QoS};
use std::time::Duration;

/// Maximum time we will wait for a single MQTT publish to complete.
///
/// `mosquitto_rs::Client::publish` resolves only when libmosquitto invokes its
/// `on_publish` callback. If the broker TCP connection has silently half-opened
/// (e.g. an idle NAT/conntrack drop on a cross-subnet path) libmosquitto will
/// queue the packet and the callback never fires, so the future hangs forever.
/// Because virtually every task in the bridge eventually publishes something,
/// one hung publish wedges the whole integration until the process is
/// restarted. See `CLAUDE.md` and <https://github.com/wez/govee2mqtt/issues/227>.
pub const PUBLISH_TIMEOUT: Duration = Duration::from_secs(10);

/// Publish to `topic`, failing with an error rather than hanging indefinitely if
/// the broker connection is wedged.
pub async fn publish_with_timeout<T, P>(
    client: &Client,
    topic: T,
    payload: P,
    qos: QoS,
    retain: bool,
) -> anyhow::Result<()>
where
    T: AsRef<str> + std::fmt::Display,
    P: AsRef<[u8]>,
{
    guard_publish(&topic, async {
        client
            .publish(&topic, &payload, qos, retain)
            .await
            .map(|_mid| ())
            .map_err(|err| anyhow::anyhow!("publishing to mqtt topic {topic}: {err:#}"))
    })
    .await
}

/// Apply [`PUBLISH_TIMEOUT`] to an arbitrary publish future, turning an infinite
/// hang into an error. Factored out so it can be tested without a live broker.
async fn guard_publish<F>(topic: &(impl std::fmt::Display + ?Sized), fut: F) -> anyhow::Result<()>
where
    F: std::future::Future<Output = anyhow::Result<()>>,
{
    match tokio::time::timeout(PUBLISH_TIMEOUT, fut).await {
        Ok(result) => result,
        Err(_) => anyhow::bail!(
            "timed out after {PUBLISH_TIMEOUT:?} publishing to mqtt topic {topic}; \
             the broker connection appears to be wedged"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn guard_publish_times_out_on_a_stalled_publish() {
        let result =
            guard_publish("test/topic", std::future::pending::<anyhow::Result<()>>()).await;
        let err = result.expect_err("a never-resolving publish must time out");
        assert!(err.to_string().contains("timed out"), "{err:#}");
    }

    #[tokio::test(start_paused = true)]
    async fn guard_publish_passes_through_success() {
        guard_publish("test/topic", async { Ok(()) })
            .await
            .expect("a prompt publish should succeed");
    }
}
