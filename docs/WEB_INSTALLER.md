# Browser installation (experimental)

ESP Web Tools uses the browser Web Serial API to flash the ESP32 via USB UART.
This installer is a **private local package**, not a public release or a working
Wi-Fi provisioning flow. RustBridge still embeds credentials at build time.
Never upload a personalized image, signing key, or generated installer to GitHub.

## Prepare a complete image

Read [MANAGEMENT.md](MANAGEMENT.md) first. Use a matched bootloader,
partition-table and application from the same reviewed build, with the 4 MiB OTA
layout. Verify the chip and actual flash capacity and make a full serial backup.
The application must be signed for production OTA; do not use the unsigned CI
artifact or its dummy Wi-Fi credentials. Consult the SDK flasher_args.json to
confirm all offsets, flash mode and frequency. For this layout the bootloader
is at 0x1000, the partition table at 0x8000 and OTA_0 at 0x20000.
If the SDK requires any additional initial flash data, include those parts too.
Example for a confirmed matching layout (esptool 5):

```sh
python -m esptool --chip esp32 merge-bin --flash-mode dio --flash-freq 40m \
  --flash-size 4MB -o rustbridge-merged.bin \
  0x1000 bootloader.bin 0x8000 partition-table.bin 0x20000 signed-app.bin
```

ESP Web Tools requires a merged image for ESP-IDF 4+. Do not pass an app-only
OTA file. The package script checks basic headers, not signatures.

## Package locally

Obtain the trusted ESP Web Tools 10.4.0 npm distribution and verify its integrity.
Copy the entire dist/web directory, including its chunks, so scripts are local.
For example, after downloading the package with npm:

```sh
npm pack esp-web-tools@10.4.0
tar -xzf esp-web-tools-10.4.0.tgz
python3 scripts/package_web_installer.py \
  --merged-image rustbridge-merged.bin --vendor-dir package/dist/web \
  --output /tmp/rustbridge-private-installer --version 0.1.0-dev \
  --private-image-confirmed
python3 -m http.server 8000 --bind 127.0.0.1 --directory /tmp/rustbridge-private-installer
```

Open http://localhost:8000 in desktop Chrome or Edge. Localhost is a secure
context for Web Serial; on another host use HTTPS with appropriate access
controls. Connect your UART adapter, check the backup acknowledgement, and
select the port. No firmware is bundled in this repository.

## Public one-click installer is a future milestone

Before GitHub Pages distribution, implement runtime Wi-Fi and MQTT provisioning
(Improv Serial or a secure configuration workflow), persistent NVS, per-device
admin credentials, hardware validation, secure OTA signing/recovery, and
secret-free public artifacts. No GitHub Pages deployment has been enabled.

A generic management build without embedded Wi-Fi/MQTT credentials is now supported in source. After flashing, use the protected setup AP and serial console as described in [CONFIGURATION.md](CONFIGURATION.md). Public GitHub Pages distribution remains disabled pending CI, hardware verification, and signed OTA readiness. Do not publish personalized firmware.

For alpha.2, initial setup uses an open, ten-minute AP and a user-selected administrator password. The recovery AP for a configured device remains protected. See [CONFIGURATION.md](CONFIGURATION.md).
