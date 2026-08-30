## The bug we're fixing                                                                                                                                                                                                               13:50:10 [0/1351]

  **Symptom:** Every so often, all Govee entities in Home Assistant go `unavailable` and stay that
  way for hours/days. Restarting the bridge process fixes it 100% of the time.

  **This is a stall/deadlock in the bridge, not a network or device fault.** Evidence gathered
  2026-08-29 from a live deployment (HA add-on `2026.03.25-ab9deb66`, one device: Govee H7075
  "Outdoor Wall Light", LAN API + cloud API, external MQTT broker on another subnet):

  - During the outage the cloud-API poll (`Querying platform API for device list`) kept firing
    every 10 min, on schedule — the process was alive and one task loop was healthy.
  - **Zero** disconnect / reconnect / error lines in the log. Not a dropped MQTT connection —
    nothing tried to reconnect because nothing detected a problem.
  - The bridge ignored HA's MQTT birth message (`homeassistant/status: online`) across two HA
    restarts — it never re-announced discovery/state. So its MQTT read path was dead while its
    cloud-poll path was fine.
  - Restart → immediate full recovery (`Devices returned from Govee's APIs` → `Connected to mqtt
    broker` → `hass to settle on 10 entity configs`), ~40s.

  **Known upstream, unfixed:**
  - https://github.com/wez/govee2mqtt/issues/227 — "G2M devices show as unavailable until G2M
    restart". Reporter's logs tie the trigger to `timed out waiting for status` on the LAN API
    when a device is briefly unreachable (e.g. powered off at a switch). Maintainer/commenters
    suspect a deadlock when handling that timeout concurrently with state changes. OPEN.
  - https://github.com/wez/govee2mqtt/issues/174 — "lightstrips keep becoming unavailable". OPEN.
  - https://github.com/wez/govee2mqtt/issues/572 — "Lights Unavailable After Restart". OPEN.
  - No upstream release since 2026-03-25 as of 2026-08-29 — project is quiet.

  ## Hypothesis to confirm in the code

  A LAN-API status request that times out (device slow/unreachable) leaves a lock held or a task
  blocked, wedging the MQTT publish/subscribe side while the cloud-poll task keeps running.

  Look for:
  - `Mutex` / `RwLock` / `tokio::sync` guard held across an `.await` (esp. around LAN status
    request/response, device state cache updates, and the MQTT publish path).
  - A bounded `mpsc`/channel that can fill and block a producer forever if the consumer stalls.
  - LAN status waits without a hard `tokio::time::timeout` wrapper, or with a timeout that still
    holds a lock while waiting.
  - The MQTT client task: does it `select!` on incoming packets + a keepalive, and does a stalled
    handler block the whole task? Does it survive the cloud-poll task stalling and vice versa?
  - Any `.unwrap()` / silent task panic that would kill one subsystem without exiting the process.

  Repro is hard (timing-dependent). Consider a test harness that injects LAN status timeouts.

  ## Two fix paths

  1. **Targeted safety net (recommended first, small, high-confidence, plausible upstream PR):**
     add an internal supervisor task — track the timestamp of the last successful MQTT publish
     *and* the last completed main-loop iteration; if either is older than ~3–5 min, log loudly and
     `std::process::exit(1)` so the container restart policy brings it back clean. Turns a hard
     deadlock hunt into automatic self-heal for everyone.
  2. **Actual fix:** find and remove the lock-across-await / blocking wait per the hypothesis
     above. Wrap every LAN request in `tokio::time::timeout`, never hold a state-cache lock across
     an await, make the MQTT and cloud-poll tasks fully independent. Verify by running the patched
     build for weeks against real network flakiness.

  ## Build / deploy notes

  - Bridge is Rust. This fork's HA add-on (`addon/`) has **no `image:` key** — HA Supervisor
    builds it from source on the box: `addon/Dockerfile` does a multi-stage `cargo build` of the
    fork's `main` branch (`ARG GOVEE_REF`) onto the standard HA Debian base. `ARG BUILD_VERSION`
    (fed from `addon/config.yaml` `version:`) busts the git-clone layer cache.
  - Deploy flow: add `https://github.com/jschmall/govee2mqtt` as a custom add-on repository in HA,
    install "Govee to MQTT Bridge" (it builds, ~5 min on amd64). To ship new commits: push to
    `main`, bump `version:` in `addon/config.yaml`, then Update/Rebuild the add-on in HA.
  - Container CI (`.github/workflows/build.yml`, cosign, ghcr publishing) was removed — this fork
    builds on-device. `.github/workflows/pr.yml` still runs `cargo build`/`test`/`fmt`.
  - `GOVEE_WATCHDOG_TIMEOUT` (add-on option `watchdog_timeout`, seconds; default 300, `0` disables)
    controls the liveness supervisor added in this fork.
  - Env vars the deployment uses: `GOVEE_MQTT_HOST/PORT/USER/PASSWORD`, `GOVEE_LAN_SCAN` (device
    IP), `GOVEE_API_KEY`, `GOVEE_LAN_BROADCAST_ALL=true`, `GOVEE_TEMPERATURE_SCALE`.
  - `RUST_LOG=govee=debug` (or `trace`) for the MQTT/LAN internals while diagnosing.

  ## Current mitigation already in place (HA side — don't remove without telling the user)

  `automation.govee2mqtt_watchdog` in `/homeassistant/automations.yaml` on the production HA:
  `light.front_porch_light` unavailable for 3 min → `hassio.addon_restart` add-on
  `836f3fbe_govee2mqtt` → notify if a restart doesn't recover it → 15-min cooldown. This caps
  outages at ~5 min. The fork's goal is to make the watchdog unnecessary.

  ## Deployment specifics (production instance this came from)

  - Add-on slug `836f3fbe_govee2mqtt`, version `2026.03.25-ab9deb66`, `host_network: true`.
  - MQTT broker `10.0.50.21:1883` (user `iot`) — external, on a different subnet from the device.
  - Device: H7075 "Outdoor Wall Light", id `1C65D65086460555`, LAN IP `10.0.15.51`.
  - Cross-subnet MQTT path is a candidate aggravator (idle-flow drops), but the lack of any
    reconnect attempt in the logs still points at the bridge not noticing/handling it.
