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

## Generic first boot

A generic management build starts an open, isolated RustBridge-XXXXXX setup AP
only while no valid configuration exists. Connect using a phone or PC and open
http://192.168.4.1. Choose an administrator password (16–128 printable ASCII
characters, no spaces), confirm it, and enter network and optional MQTT settings.
No serial console is needed for first setup. The AP stops after ten minutes
without successful submission and requires a power cycle to reopen.
The initial API cannot read existing settings or confirm a trial.

The selected password is stored in NVS before the first configuration trial is
armed. Rejoin the normal Wi-Fi, attach the printer and confirm at the configured
IP within 180 seconds. On failure, a device without confirmed settings returns
to initial setup. Existing configured devices retain their administrator
credential, and recovery remains WPA2-protected using a new serial-only
recovery AP password; the existing administrator credential is required.
A confirmed device with failed initial association may enter protected recovery.

## Limitations

Open AP traffic and HTTP are not encrypted; a nearby attacker can eavesdrop
or claim an unconfigured device. Configure in a private location and use a
separate test network and non-production credentials. The normal management
dashboard uses HTTP on a trusted isolated network. No production deployment
or physical validation is claimed. Improv Serial and HTTPS remain future work.
