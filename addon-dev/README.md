# Govee to MQTT Bridge (dev) — local HAOS add-on

Test build of the `fix/mqtt-stall-selfheal` branch on a production HAOS box,
without touching the installed stable add-on. It compiles the `govee` binary
from source during the image build (amd64, ~3–5 min) and runs it on the
standard Home Assistant Debian base.

## Install

1. Install **Settings → Add-ons → Add-on Store → Samba share** (or the
   **Advanced SSH & Web Terminal** add-on) so you can reach `/addons`.
2. Copy this whole `addon-dev/` folder to `/addons/govee2mqtt-dev/` on the box
   (via the `addons` Samba share, or `git clone` in the SSH add-on).
3. **Settings → Add-ons → ⋮ (top right) → Check for updates**, then reload the
   page. "Govee to MQTT Bridge (dev)" appears under **Local add-ons**.
4. Open it → **Install** (this triggers the source build; watch the build log).
5. **Configuration** tab: copy the values from your existing Govee add-on
   (`govee_api_key`, `govee_email`/`govee_password` if used, `scan`,
   `temperature_scale`, and any `mqtt_*` overrides). Optionally set
   `watchdog_timeout` (seconds; default 300, `0` disables the supervisor).
6. **Stop the stable Govee add-on**, then **Start** this one. Watch the Log tab.
   Both use the same MQTT topics / discovery, so only run one at a time.

## Updating to a newer commit

Push new commits to the branch, then in the add-on: **⋮ → Rebuild**. If a
rebuild reuses a stale clone, bump `version:` in `config.yaml` (e.g. `dev-2`)
and reload first.

## Rolling back

Stop this add-on, start the stable one again. To remove: **Uninstall**, then
delete `/addons/govee2mqtt-dev/`.

## Notes

- Keep the `automation.govee2mqtt_watchdog` HA automation in place as a backstop
  while testing.
- A clean self-heal looks like: `WATCHDOG: liveness signal '…' has been stale …`
  then the add-on restarts itself and recovers in ~40s.
- Point `GOVEE_REF` / `GOVEE_REPO` build args elsewhere by editing `Dockerfile`
  if you rename the branch or fork.
