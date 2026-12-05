//! Experimental management plane. No services are started without explicit configuration.
//! Plain HTTP is only supported on an isolated, trusted maintenance network.
use core::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use esp_idf_svc::io::Write;
use esp_idf_svc::{
    http::{
        server::{Configuration, EspHttpServer},
        Method,
    },
    mqtt::client::{EspMqttClient, EventPayload, LwtConfiguration, MqttClientConfiguration, QoS},
    ota::{EspOta, EspOtaUpdateFinished},
    sys,
    tls::X509,
};
use once_cell::sync::OnceCell;
use std::{
    format,
    net::Ipv4Addr,
    string::String,
    sync::{Arc, Mutex},
    thread,
};

static IP: OnceCell<[u8; 4]> = OnceCell::new();
static UPDATE_STAGED: AtomicBool = AtomicBool::new(false);
static REBOOT: AtomicBool = AtomicBool::new(false);
static VERSION: &str = env!("CARGO_PKG_VERSION");
extern "C" {
    fn rustbridge_netif_init(
        mac: *const u8,
        ip: *const u8,
        mask: *const u8,
        gateway: *const u8,
    ) -> i32;
    fn rustbridge_netif_link(connected: bool);
    fn rustbridge_netif_enqueue(buffer: *const c_void, len: usize);
    fn rustbridge_ota_policy() -> bool;
    fn rustbridge_ota_capacity() -> usize;
    fn rustbridge_ota_pending() -> bool;
}
fn ota_policy() -> bool {
    // SAFETY: the C adapter reads build policy without accepting pointers.
    unsafe { rustbridge_ota_policy() }
}
fn ota_pending() -> bool {
    // SAFETY: the C adapter reads the running partition state.
    unsafe { rustbridge_ota_pending() }
}
fn ota_capacity() -> usize {
    // SAFETY: the C adapter reads partition metadata and handles null.
    unsafe { rustbridge_ota_capacity() }
}
fn monotonic_us() -> i64 {
    // SAFETY: this SDK function returns the monotonic timer value.
    unsafe { sys::esp_timer_get_time() }
}
fn restart() {
    // SAFETY: the SDK restart function accepts no arguments.
    unsafe { sys::esp_restart() }
}
pub fn management_ip() -> Option<[u8; 4]> {
    IP.get().copied()
}
/// SAFETY: the caller supplies readable bytes; the adapter copies them synchronously.
pub unsafe fn enqueue_rx(buffer: *const c_void, len: usize) {
    // SAFETY: the caller guarantees readable bytes for the duration of this call.
    unsafe {
        rustbridge_netif_enqueue(buffer, len);
    }
}
#[derive(Clone, Copy, Default)]
pub struct Status {
    pub connected: bool,
    pub ethernet: bool,
    pub rssi: Option<i8>,
}
fn status_json(status: Status) -> String {
    // SAFETY: these SDK functions return process-wide scalar diagnostics.
    let (heap, uptime) = unsafe {
        (
            sys::esp_get_free_heap_size(),
            sys::esp_timer_get_time() / 1_000_000,
        )
    };
    let rssi = status
        .rssi
        .map_or_else(|| String::from("null"), |v| format!("{v}"));
    format!(
        r#"{{"version":"{VERSION}","wifi_connected":{},"ethernet_link":{},"rssi_dbm":{rssi},"free_heap_bytes":{heap},"uptime_seconds":{uptime},"ota_enabled":{},"update_staged":{},"pending_verify":{}}}"#,
        status.connected,
        status.ethernet,
        ota_policy(),
        UPDATE_STAGED.load(Ordering::Acquire),
        ota_pending()
    )
}
fn auth(value: Option<&str>, token: &str) -> bool {
    let Some(provided) = value.and_then(|v| v.strip_prefix("Bearer ")) else {
        return false;
    };
    let a = provided.as_bytes();
    let b = token.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
}
pub fn start_rollback_deadline() {
    // SAFETY: the C wrapper only reads the running partition state.
    if !ota_pending() {
        return;
    }
    let spawn = thread::Builder::new()
        .name("ota-check".into())
        .stack_size(4096)
        .spawn(|| {
            thread::sleep(Duration::from_mins(3));
            // SAFETY: only restart if the bootloader still considers this image pending.
            if ota_pending() {
                restart();
            }
        });
    if spawn.is_err() {
        restart();
    }
}
fn http_server(
    token: &'static str,
    shared: Arc<Mutex<Status>>,
) -> Result<EspHttpServer<'static>, String> {
    let mut server = EspHttpServer::new(&Configuration {
        stack_size: 12288,
        max_open_sockets: 3,
        max_uri_handlers: 8,
        ..Default::default()
    })
    .map_err(|e| format!("{e:?}"))?;
    server
        .fn_handler("/", Method::Get, |req| {
            req.into_response(
                200,
                Some("OK"),
                &[
                    ("Content-Type", "text/html; charset=utf-8"),
                    ("Cache-Control", "no-store"),
                    ("X-Content-Type-Options", "nosniff"),
                    ("X-Frame-Options", "DENY"),
                ],
            )?
            .write_all(include_bytes!("../web/index.html"))?;
            Ok::<(), esp_idf_svc::io::EspIOError>(())
        })
        .map_err(|e| format!("{e:?}"))?;
    server
        .fn_handler("/api/status", Method::Get, move |req| {
            if !auth(req.header("Authorization"), token) {
                req.into_status_response(401)?.write_all(b"Unauthorized")?;
                return Ok::<(), esp_idf_svc::io::EspIOError>(());
            }
            let status = shared.lock().map(|s| *s).unwrap_or_default();
            req.into_response(
                200,
                Some("OK"),
                &[
                    ("Content-Type", "application/json"),
                    ("Cache-Control", "no-store"),
                ],
            )?
            .write_all(status_json(status).as_bytes())?;
            Ok(())
        })
        .map_err(|e| format!("{e:?}"))?;
    server
        .fn_handler("/api/ota", Method::Post, move |mut req| {
            if !auth(req.header("Authorization"), token) {
                req.into_status_response(401)?.write_all(b"Unauthorized")?;
                return Ok::<(), esp_idf_svc::io::EspIOError>(());
            }
            // SAFETY: policy and capacity wrappers only read build/partition metadata.
            if !ota_policy() || ota_pending() {
                req.into_status_response(403)?.write_all(
                    b"Signed OTA and rollback must be enabled; confirm the running image first",
                )?;
                return Ok(());
            }
            if UPDATE_STAGED.load(Ordering::Acquire) {
                req.into_status_response(409)?
                    .write_all(b"An image is already staged; reboot first")?;
                return Ok(());
            }
            let length = req
                .header("Content-Length")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            if length == 0
                || length > ota_capacity()
                || req.header("Content-Type") != Some("application/octet-stream")
            {
                req.into_status_response(400)?
                    .write_all(b"Invalid firmware length or content type")?;
                return Ok(());
            }
            let result = (|| -> Result<(), String> {
                let mut ota = EspOta::new().map_err(|e| format!("{e:?}"))?;
                let mut update = ota
                    .initiate_update_with_known_size(length)
                    .map_err(|e| format!("{e:?}"))?;
                let mut buffer = [0u8; 2048];
                let mut remaining = length;
                // SAFETY: esp_timer_get_time returns a monotonic scalar timestamp.
                let deadline = monotonic_us() + 180_000_000;
                while remaining != 0 {
                    // The SDK also bounds individual socket reads.
                    if monotonic_us() >= deadline {
                        return Err(String::from("Firmware upload deadline exceeded"));
                    }
                    let count = remaining.min(buffer.len());
                    let read = req
                        .read(&mut buffer[..count])
                        .map_err(|e| format!("{e:?}"))?;
                    if read == 0 {
                        return Err(String::from("Truncated firmware"));
                    }
                    update
                        .write(&buffer[..read])
                        .map_err(|e| format!("{e:?}"))?;
                    remaining -= read;
                }
                // esp_ota_end validates the image and, with signed-on-update policy,
                // verifies its signature before activation. Drop aborts partial writes.
                update
                    .finish()
                    .and_then(EspOtaUpdateFinished::activate)
                    .map_err(|e| format!("{e:?}"))?;
                UPDATE_STAGED.store(true, Ordering::Release);
                Ok(())
            })();
            if result.is_ok() {
                req.into_ok_response()?
                    .write_all(b"Image verified and staged; reboot explicitly")?;
            } else {
                log::warn!("OTA upload rejected");
                req.into_status_response(422)?
                    .write_all(b"Firmware rejected or interrupted")?;
            }
            Ok(())
        })
        .map_err(|e| format!("{e:?}"))?;
    server
        .fn_handler("/api/reboot", Method::Post, move |req| {
            if !auth(req.header("Authorization"), token) {
                req.into_status_response(401)?.write_all(b"Unauthorized")?;
                return Ok::<(), esp_idf_svc::io::EspIOError>(());
            }
            req.into_ok_response()?.write_all(b"Reboot requested")?;
            REBOOT.store(true, Ordering::Release);
            Ok(())
        })
        .map_err(|e| format!("{e:?}"))?;
    server
        .fn_handler("/api/ota/confirm", Method::Post, move |req| {
            if !auth(req.header("Authorization"), token) {
                req.into_status_response(401)?.write_all(b"Unauthorized")?;
                return Ok::<(), esp_idf_svc::io::EspIOError>(());
            }
            if !ota_pending() {
                req.into_status_response(409)?
                    .write_all(b"No pending image")?;
                return Ok(());
            }
            match EspOta::new().and_then(|mut ota| ota.mark_running_slot_valid()) {
                Ok(()) => req
                    .into_ok_response()?
                    .write_all(b"Running image confirmed")?,
                Err(_) => req
                    .into_status_response(500)?
                    .write_all(b"Could not confirm image")?,
            }
            Ok(())
        })
        .map_err(|e| format!("{e:?}"))?;
    Ok(server)
}
struct Mqtt {
    client: EspMqttClient<'static>,
    connected: Arc<AtomicBool>,
    announced: bool,
    id: String,
}
impl Mqtt {
    fn start() -> Option<Self> {
        let uri = option_env!("RB_MQTT_URI")?;
        if !uri.starts_with("mqtts://") && !uri.starts_with("mqtt://") {
            return None;
        }
        // Certificate validation is mandatory for mqtts. A private CA is supplied
        // via a build-time PEM with a trailing NUL added here.
        let cert = if uri.starts_with("mqtts://") {
            let pem = option_env!("RB_MQTT_CA_PEM")?;
            let bytes = std::boxed::Box::leak(format!("{pem}\0").into_bytes().into_boxed_slice());
            Some(X509::pem_until_nul(bytes))
        } else {
            None
        };
        let mut mac = [0u8; 6];
        // SAFETY: mac is a writable six-byte array for the factory MAC.
        if unsafe { sys::esp_efuse_mac_get_default(mac.as_mut_ptr()) } != sys::ESP_OK {
            return None;
        }
        let id = format!(
            "rustbridge_{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
        );
        let availability = format!("rustbridge/{id}/availability");
        let connected = Arc::new(AtomicBool::new(false));
        let state = Arc::clone(&connected);
        let config = MqttClientConfiguration {
            client_id: Some(&id),
            username: option_env!("RB_MQTT_USER"),
            password: option_env!("RB_MQTT_PASSWORD"),
            server_certificate: cert,
            skip_cert_common_name_check: false,
            reconnect_timeout: Some(Duration::from_secs(10)),
            network_timeout: Duration::from_secs(5),
            buffer_size: 1024,
            out_buffer_size: 1024,
            outbox_limit: Some(4096),
            lwt: Some(LwtConfiguration {
                topic: &availability,
                payload: b"offline",
                qos: QoS::AtLeastOnce,
                retain: true,
            }),
            ..Default::default()
        };
        let client = EspMqttClient::new_cb(uri, &config, move |event| match event.payload() {
            EventPayload::Connected(_) => state.store(true, Ordering::Release),
            EventPayload::Disconnected | EventPayload::Error(_) => {
                state.store(false, Ordering::Release)
            }
            _ => {}
        })
        .ok()?;
        Some(Self {
            client,
            connected,
            announced: false,
            id,
        })
    }
    fn publish(&mut self, status: Status) {
        if !self.connected.load(Ordering::Acquire) {
            self.announced = false;
            return;
        }
        let base = format!("rustbridge/{}", self.id);
        let state = format!("{base}/state");
        let avail = format!("{base}/availability");
        if !self.announced {
            for (key, name, unit) in [
                ("rssi_dbm", "Wi-Fi RSSI", "dBm"),
                ("uptime_seconds", "Uptime", "s"),
                ("free_heap_bytes", "Free heap", "B"),
                ("ethernet_link", "Ethernet link", ""),
                ("version", "Firmware version", ""),
            ] {
                let topic = format!("homeassistant/sensor/{}/{key}/config", self.id);
                let unit_json = if unit.is_empty() {
                    String::new()
                } else {
                    format!(",\"unit_of_measurement\":\"{unit}\"")
                };
                let payload = format!(
                    r#"{{"name":"{name}","unique_id":"{}_{key}","state_topic":"{state}","availability_topic":"{avail}","value_template":"{{{{ value_json.{key} }}}}","device":{{"identifiers":["{}"],"name":"RustBridge","manufacturer":"RustBridge","model":"WT32-ETH01"}}{unit_json}}}"#,
                    self.id, self.id
                );
                if self
                    .client
                    .enqueue(&topic, QoS::AtLeastOnce, true, payload.as_bytes())
                    .is_err()
                {
                    return;
                }
            }
            if self
                .client
                .enqueue(&avail, QoS::AtLeastOnce, true, b"online")
                .is_err()
            {
                return;
            }
            self.announced = true;
        }
        let payload = status_json(status);
        let _ = self
            .client
            .enqueue(&state, QoS::AtMostOnce, false, payload.as_bytes());
    }
}
pub struct Services {
    _server: EspHttpServer<'static>,
    status: Arc<Mutex<Status>>,
    mqtt: Option<Mqtt>,
    link: bool,
    ticks: u8,
}
impl Services {
    pub fn start(mac: [u8; 6]) -> Option<Self> {
        if option_env!("RB_ALLOW_ISOLATED_HTTP") != Some("yes") {
            return None;
        }
        let token = option_env!("RB_ADMIN_TOKEN")?;
        if token.len() < 32 {
            return None;
        }
        let ip = option_env!("RB_IP")?.parse::<Ipv4Addr>().ok()?.octets();
        let mask = option_env!("RB_MASK")?.parse::<Ipv4Addr>().ok()?.octets();
        let gateway = option_env!("RB_GATEWAY")?
            .parse::<Ipv4Addr>()
            .ok()?
            .octets();
        if ip == [0; 4] || ip == gateway || ip[0] >= 224 {
            return None;
        }
        // SAFETY: fixed-size arrays remain readable throughout initialization.
        if unsafe {
            rustbridge_netif_init(mac.as_ptr(), ip.as_ptr(), mask.as_ptr(), gateway.as_ptr())
        } != sys::ESP_OK
        {
            log::warn!("Management network initialization failed");
            return None;
        }
        IP.set(ip).ok()?;
        let status = Arc::new(Mutex::new(Status::default()));
        let server = http_server(token, Arc::clone(&status)).ok()?;
        log::warn!("Experimental management enabled; use an isolated network");
        Some(Self {
            _server: server,
            status,
            mqtt: None,
            link: false,
            ticks: 0,
        })
    }
    pub fn poll(&mut self, status: Status) {
        if let Ok(mut shared) = self.status.lock() {
            *shared = status;
        }
        if self.link != status.connected {
            // SAFETY: adapter initialized once and lives until device reset.
            unsafe {
                rustbridge_netif_link(status.connected);
            }
            self.link = status.connected;
        }
        if self.link {
            if self.mqtt.is_none() && self.ticks == 0 {
                self.mqtt = Mqtt::start();
            }
            if self.ticks == 0 {
                if let Some(mqtt) = &mut self.mqtt {
                    mqtt.publish(status);
                }
            }
            self.ticks = (self.ticks + 1) % 30;
        }
        if REBOOT.swap(false, Ordering::AcqRel) {
            thread::sleep(Duration::from_millis(300));
            // SAFETY: reboot is explicitly requested via the authenticated endpoint.
            restart();
        }
    }
}
