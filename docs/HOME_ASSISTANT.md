# Home Assistant MQTT discovery

RustBridge is an automatically discovered MQTT device, not a custom HACS
integration. Enable Home Assistant's MQTT integration and connect it to the same
broker as the bridge. No manual entity YAML is needed.

## Configure the experimental firmware

Use a private build with the management feature and a reserved static IPv4
address. See [MANAGEMENT.md](MANAGEMENT.md) and [WEB_INSTALLER.md](WEB_INSTALLER.md).

Set RB_MQTT_URI to mqtt://BROKER_IP:1883 on a trusted isolated lab network,
or mqtts://BROKER_HOST:8883 with RB_MQTT_CA_PEM and verified certificate
hostname/time. Set RB_MQTT_USER and RB_MQTT_PASSWORD to a dedicated broker
account. Initial credentials can be compiled in; never publish the personalized firmware or commit secrets. Subsequent MQTT changes are supported by the authenticated Web configuration and persisted in NVS. Flash encryption is pending. See [CONFIGURATION.md](CONFIGURATION.md).
Home Assistant's discovery prefix and birth topic must use the defaults.

## Entities

One device, stable identifier based on the ESP32 factory MAC (not the printer):

| Entity | Type |
| --- | --- |
| Wi-Fi RSSI | Signal strength (dBm) |
| Uptime | Duration (s) |
| Free heap | Data size (B) |
| Firmware version | Sensor |
| Management IP | Sensor |
| Ethernet link | Connectivity binary sensor |
| Wi-Fi connection | Connectivity binary sensor |
| Signed OTA enabled | Binary sensor |
| OTA image staged | Binary sensor |
| OTA verification pending | Problem binary sensor |

All are diagnostic entities. The device includes a link to the management
dashboard. Availability is retained online/offline with a Last Will, while
telemetry is non-retained, sent about every 30 seconds, and expires after 90
seconds. Discovery configurations are retained and republished on broker
reconnection and Home Assistant's online birth message. An unavailable Wi-Fi
connection may also make the MQTT device unavailable rather than showing OFF.

## MQTT topics

Replace DEVICE_ID with rustbridge_ followed by the factory MAC in lowercase hex.

- rustbridge/DEVICE_ID/state — JSON telemetry
- rustbridge/DEVICE_ID/availability — retained online/offline
- homeassistant/sensor/DEVICE_ID/+/config — retained discovery
- homeassistant/binary_sensor/DEVICE_ID/+/config — retained discovery
- homeassistant/status — read-only birth notification

Restrict the bridge account to writing its own state, availability and discovery
topics and reading homeassistant/status. It does not subscribe to command
topics; firmware updates and reboot remain explicit authenticated Web actions.
This avoids introducing a remote control channel through the broker.

## Acceptance checks

1. Confirm all ten entities appear under one device.
2. Restart Home Assistant and check discovery and state recover.
3. Restart the MQTT broker; confirm reconnect and LWT behavior.
4. Disconnect Ethernet; check the sensor updates and reconnect it.
5. Interrupt Wi-Fi, then restore it; confirm availability recovery.
6. Verify printing, scanning, heap headroom and no packet-loss regression.
7. Test a malformed/oversized MQTT message and confirm it cannot execute
   commands or alter configuration.

The discovery payload unit tests run in CI. Broker and physical board tests
remain required; this is not yet a production release.
