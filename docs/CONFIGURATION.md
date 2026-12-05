# Web configuration (experimental)

Use the authenticated management dashboard after the initial private firmware
has connected to Wi-Fi. The Configuration section edits the SSID, WPA2
passphrase, static management IPv4/netmask/gateway, MQTT broker URI, username
and password. Home Assistant discovery is automatic when the broker connects.
The existing printer remains a separate DHCP client behind the raw bridge.

The GET endpoint returns only non-secret fields. Blank password inputs preserve
the current password; changing MQTT broker or username does not reuse an old
broker password. Empty MQTT URI disables MQTT. Use numeric broker IPs while DNS
setup is pending. TLS requires a trusted CA compiled into the firmware and
appropriate time/certificate configuration. The admin token is not editable.

## Apply and recover

1. Save settings to the inactive configuration slot in NVS.
2. Reboot explicitly. Reconnect using the new management IP.
3. Test printing, scanning and MQTT. Confirm the configuration within 180 s.
4. If the device is unreachable, wait for the trial deadline or power-cycle.
   The one-shot pending marker is consumed before attempting the candidate.
   A subsequent boot loads the previously confirmed slot or original defaults.
5. The active slot is only changed when the user confirms the trial.

The OTA firmware trial and configuration trial cannot intentionally overlap.
The timer is started before Ethernet MAC learning, so a missing printer should
not leave a configuration trial running indefinitely. A real device must verify
this and test flash interruption, failed association, invalid IP and NVS full.

## Limitations

This is HTTP over an isolated trusted maintenance network; credentials are not
encrypted on the wire or at rest unless platform flash/NVS encryption is enabled.
Do not expose the dashboard to the internet or use production secrets in this
experimental build. The initial setup still requires private bootstrap Wi-Fi,
management IP and token at build time. There is no first-boot captive portal or
Improv Serial yet. No runtime changes to WPA3, CA, or admin token. No physical
board validation or production deployment is claimed.

## Generic first boot

Management builds can omit all WIFI_* and RB_* variables. The ESP32 generates a per-device admin token in NVS and a new 128-bit WPA2 setup password before the radio starts, using the SDK hardware entropy source. Open the serial console at the firmware log baud rate to read them. Join RustBridge-XXXXXX and open http://192.168.4.1 if the captive prompt does not appear. The setup AP runs without Ethernet or the printer attached. The portal uses DHCP and local wildcard DNS, with no forwarding or Internet access. Save settings, rejoin the regular Wi-Fi, connect the printer, then confirm the trial using the serial admin token. If initial association fails for 120 seconds on a confirmed configuration, the bridge reboots into a one-shot recovery AP. A failed trial reverts instead. The recovery AP is not active alongside normal bridging. The management dashboard remains HTTP; use only a trusted isolated network. USB serial token retrieval, AP operation, NVS persistence, captive detection and recovery remain unvalidated on hardware.
