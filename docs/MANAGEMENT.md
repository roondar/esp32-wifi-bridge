# RustBridge experimental management
**Draft: not built or hardware validated. Do not flash onto a production printer.**

Based on Hjalle7 commit 7b408d7 (automatic Wi-Fi reconnect). Original GPL license retained. The management feature is opt-in. The normal raw bridge is not intentionally changed when this feature is disabled. A small C adapter is used for ESP-NETIF APIs; management application logic is Rust.

## Experimental architecture
- Preserve the printer's station MAC and DHCP; static management IPv4 shares that MAC. Reserve an unused management IP outside the DHCP pool. Verify UniFi duplicate-MAC/IP behavior and ARP conflict handling before production.
- RX classification sends management IPv4/ARP only to a bounded 4-frame queue. Wi-Fi RX buffers are released by the existing callback, copied management buffers by the Ethernet lwIP adapter. TX shares the upstream callback gate. No second DHCP client or NAT.
- Management uses a separate task, local HTTP dashboard, bearer token, authenticated OTA upload and explicit reboot/confirmation.
- MQTT telemetry and retained Home Assistant discovery use the hardware MAC, a bounded outbox and LWT. No remote commands.
- Current build-time configuration: WIFI_SSID, WIFI_PASS, RB_IP, RB_MASK, RB_GATEWAY, RB_ADMIN_TOKEN (random at least 32 characters), RB_ALLOW_ISOLATED_HTTP=yes, optional RB_MQTT_URI, RB_MQTT_USER, RB_MQTT_PASSWORD, RB_MQTT_CA_PEM (mandatory for mqtts; certificate hostname verification remains enabled). Use a numeric broker address for now; DNS setup and certificate time synchronization are pending. Keep artifacts private because build-time credentials are embedded in the binary. Never commit secrets.
- HTTP is **not HTTPS**. Use only a physically/trusted isolated test LAN. No production use until HTTPS/provisioning and access controls are reviewed. Wi-Fi and MQTT Web configuration with versioned NVS, secure secret storage and recovery SSID remain unimplemented. Management startup currently requires the printer MAC to be learned.

## OTA
The provided 4 MiB partition CSV has two 1.875 MiB slots. Confirm actual flash geometry and back up the entire flash before serial migration. The normal factory-layout build is retained; a separate experimental CI job attempts a 4 MiB OTA build with unsigned dummy credentials. That CI job is not proof of signed OTA compatibility. Configure a separate SDK build using this partition table, matching flash size, CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE and signed-on-update verification. Configure a private signing key offline; never commit it. The HTTP upload returns 403 unless signed-on-update and rollback are enabled. ESP-IDF verifies the signed image before staging the inactive slot. Confirm the new image manually only after printing and scanner tests. A pending image is rebooted after 180 seconds to allow rollback even if the printer never sends a frame. Do not enable irreversible hardware secure boot or burn eFuses as part of this migration.
- First migration requires serial flashing of a matching bootloader and partition table.
- Measure the signed image size against both slots; a 4 MiB layout is a proposal, not proof the binary fits.
- Test invalid signatures, truncation, power loss, rollback, timeout and reboot. Do not publish a stable release before these tests.
- OTA HTTP handler is single-server-task serialized; review SDK socket/total upload timeout and CSRF protections before production.

## Validation
Host classifier tests, ESP-IDF build, SDK MQTT component resolution and lockfile, both image sizes and Clippy must pass. Test physical board with Ethernet DHCP, IPv4/ARP, scanner discovery, actual print and scan, Wi-Fi/AP restart, MQTT outage/recovery and simultaneous printing/telemetry. Review native callback lifetime, IP conflict handling, heap/stack headroom and TX fairness. No hardware or SDK compile has been completed for this branch at the time of writing. Review the current CI run before using any binary.

See [HOME_ASSISTANT.md](HOME_ASSISTANT.md) for automatic MQTT discovery, broker setup, entity definitions and acceptance tests.

## Web configuration trial

See [CONFIGURATION.md](CONFIGURATION.md). The initial bootstrap still needs private build-time settings. Subsequent Wi-Fi, IPv4 and MQTT changes can be staged from the authenticated dashboard, persisted in two NVS slots and confirmed after a test reboot. A consumed trial reverts on reset unless confirmed. Flash encryption and HTTPS remain pending.

First boot provisioning and one-shot recovery AP are implemented experimentally; see [CONFIGURATION.md](CONFIGURATION.md). Generic builds can omit credentials. Previous notes describing bootstrap as build-time-only are superseded by this addition. No production deployment is claimed.
