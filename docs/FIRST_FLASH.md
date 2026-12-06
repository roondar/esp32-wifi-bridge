# RustBridge first alpha — experimental, unsigned

**Not hardware validated. Not a production release.** Target: WT32-ETH01,
classic ESP32, LAN8720, physical flash of at least 4 MiB. Confirm the
actual board, chip, flash capacity and absence of incompatible secure
boot/flash encryption settings before flashing. Back up the entire
original flash twice and compare the SHA-256 hashes. Keep backups private.

## Windows / Chrome (ESPConnect)

1. Use a 3.3 V logic USB-UART adapter and suitable board power supply.
2. Enter the board's serial bootloader (GPIO0 low during reset).
3. Open https://thelastoutpostworkshop.github.io/ESPConnect/ in Chrome.
4. Connect to the serial port, verify flash capacity and save a full backup.
5. In the flash writer, select **rustbridge-esp32-4mb-full.bin** at **0x0**.
   Check SHA256SUMS before writing. This image replaces the first 4 MiB,
   including existing partitions and credentials. Do not select the
   unsigned application-only file for initial installation.
6. Release GPIO0 and reset in normal boot mode.
7. Join the open RustBridge-XXXXXX network within ten minutes of boot.
   No serial console is required. Configure only in a private location.
8. Open http://192.168.4.1 and choose your administrator password, Wi-Fi,
   reserved static management IP and optional MQTT. Rejoin your normal Wi-Fi,
   attach the printer and confirm at the new management IP within 180 seconds.

The full image contains bootloader, partition table, OTA_0 application and
blank data/OTA_1. It is not signed. Signed OTA is intentionally disabled
in this build. The management dashboard uses HTTP; use only an isolated
trusted test network. Do not expose it to the Internet. Initial hardware,
printing, scanning, recovery and MQTT validation remain outstanding.

Restore your original full backup at offset 0x0 on the same board if needed.
The separate unsigned application file is for development inspection, not
an OTA update. Never publish personalized builds or flash backups.
