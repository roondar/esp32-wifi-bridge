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
    string::{String, ToString},
    sync::{Arc, Mutex},
    thread,
};

use crate::{
    config_model::{valid_admin_password, MAX_FORM},
    config_store,
    ha_discovery::{self, ENTITIES},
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
    let ip = management_ip().map_or_else(String::new, |ip| Ipv4Addr::from(ip).to_string());
    format!(
        r#"{{"version":"{VERSION}","management_ip":"{ip}","wifi_connected":{},"ethernet_link":{},"rssi_dbm":{rssi},"free_heap_bytes":{heap},"uptime_seconds":{uptime},"ota_enabled":{},"update_staged":{},"pending_verify":{},"config_trial":{},"config_staged":{}}}"#,
        status.connected,
        status.ethernet,
        ota_policy(),
        UPDATE_STAGED.load(Ordering::Acquire),
        ota_pending(),
        config_store::trial(),
        config_store::staged()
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
#[allow(clippy::too_many_lines)] // Registers independent, authenticated HTTP routes.
fn http_server(
    token: &'static str,
    shared: Arc<Mutex<Status>>,
) -> Result<EspHttpServer<'static>, String> {
    let mut server = EspHttpServer::new(&Configuration {
        stack_size: 12288,
        max_open_sockets: 3,
        max_uri_handlers: 12,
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
            if !ota_policy() || ota_pending() || config_store::trial() || config_store::staged() {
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
    register_config(&mut server, Some(token))?;
    Ok(server)
}

pub fn register_config(
    server: &mut EspHttpServer<'static>,
    token: Option<&'static str>,
) -> Result<(), String> {
    server
        .fn_handler("/api/config", Method::Get, move |req| {
            if token.is_none_or(|t| !auth(req.header("Authorization"), t)) {
                req.into_status_response(401)?.write_all(b"Unauthorized")?;
                return Ok::<(), esp_idf_svc::io::EspIOError>(());
            }
            req.into_response(
                200,
                Some("OK"),
                &[
                    ("Content-Type", "application/x-www-form-urlencoded"),
                    ("Cache-Control", "no-store"),
                ],
            )?
            .write_all(config_store::current().public_form().as_bytes())?;
            Ok(())
        })
        .map_err(|e| format!("{e:?}"))?;
    server
        .fn_handler(if token.is_some() { "/api/config" } else { "/api/setup" }, Method::Post, move |mut req| {
            let initial_password = if let Some(token) = token {
                if !auth(req.header("Authorization"), token) {
                    req.into_status_response(401)?.write_all(b"Unauthorized")?;
                    return Ok::<(), esp_idf_svc::io::EspIOError>(());
                }
                None
            } else {
                let password = req.header("Authorization").and_then(|v| v.strip_prefix("Bearer "));
                if !config_store::initial_setup() || req.header("Host") != Some("192.168.4.1") || !password.is_some_and(valid_admin_password) {
                    req.into_status_response(400)?.write_all(b"Initial setup requires a new 16-128 character password and the local portal")?;
                    return Ok(());
                }
                password.map(String::from)
            };
            if ota_pending() || UPDATE_STAGED.load(Ordering::Acquire) || config_store::trial() || config_store::staged() {
                req.into_status_response(409)?.write_all(b"Finish the current firmware or configuration trial first")?;
                return Ok(());
            }
            let len = req.header("Content-Length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            if len == 0
                || len > MAX_FORM
                || req.header("Content-Type") != Some("application/x-www-form-urlencoded")
            {
                req.into_status_response(400)?.write_all(b"Invalid form")?;
                return Ok(());
            }
            let mut bytes = std::vec![0u8; len];
            let mut read = 0;
            let deadline = monotonic_us() + 10_000_000;
            while read < len {
                let count = req.read(&mut bytes[read..])?;
                if count == 0 || monotonic_us() > deadline {
                    req.into_status_response(400)?.write_all(b"Incomplete form")?;
                    return Ok(());
                }
                read += count;
            }
            let Some(next) = config_store::current().apply_form(&bytes) else {
                req.into_status_response(400)?.write_all(b"Invalid Wi-Fi, network or MQTT settings")?;
                return Ok(());
            };
            if next.mqtt_uri.starts_with("mqtts://") && option_env!("RB_MQTT_CA_PEM").is_none() {
                req.into_status_response(400)?.write_all(b"TLS requires a trusted CA in this build")?;
                return Ok(());
            }
            let result = match initial_password {
                Some(password) => config_store::stage_initial(&next, &password),
                None => config_store::stage(&next),
            };
            if result.is_err() {
                req.into_status_response(500)?.write_all(b"Could not stage configuration in NVS")?;
                return Ok(());
            }
            req.into_ok_response()?.write_all(b"Settings staged. Reboot, reconnect to the configured IP and confirm within 180 seconds.")?;
            Ok(())
        })
        .map_err(|e| format!("{e:?}"))?;
    server
        .fn_handler("/api/config/confirm", Method::Post, move |req| {
            if token.is_none_or(|t| !auth(req.header("Authorization"), t)) {
                req.into_status_response(401)?.write_all(b"Unauthorized")?;
                return Ok::<(), esp_idf_svc::io::EspIOError>(());
            }
            if !config_store::trial() {
                req.into_status_response(409)?
                    .write_all(b"No configuration trial running")?;
            } else if config_store::confirm().is_err() {
                req.into_status_response(500)?
                    .write_all(b"Could not confirm settings")?;
            } else {
                req.into_ok_response()?
                    .write_all(b"Configuration confirmed and saved")?;
            }
            Ok(())
        })
        .map_err(|e| format!("{e:?}"))?;
    Ok(())
}
struct Mqtt {
    client: EspMqttClient<'static>,
    connected: Arc<AtomicBool>,
    refresh: Arc<AtomicBool>,
    reconnect: Arc<AtomicBool>,
    discovery_cursor: usize,
    subscribed: bool,
    state_countdown: u8,
    id: String,
}
impl Mqtt {
    fn start() -> Option<Self> {
        let settings = config_store::current();
        let uri = settings.mqtt_uri.as_str();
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
        let id = ha_discovery::device_id(mac);
        let availability = ha_discovery::availability_topic(&id);
        let connected = Arc::new(AtomicBool::new(false));
        let refresh = Arc::new(AtomicBool::new(true));
        let state = Arc::clone(&connected);
        let refresh_event = Arc::clone(&refresh);
        let reconnect = Arc::new(AtomicBool::new(true));
        let reconnect_event = Arc::clone(&reconnect);
        let config = MqttClientConfiguration {
            client_id: Some(&id),
            username: (!settings.mqtt_user.is_empty()).then_some(settings.mqtt_user.as_str()),
            password: (!settings.mqtt_password.is_empty())
                .then_some(settings.mqtt_password.as_str()),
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
            EventPayload::Connected(_) => {
                reconnect_event.store(true, Ordering::Release);
                refresh_event.store(true, Ordering::Release);
                state.store(true, Ordering::Release);
            }
            EventPayload::Disconnected | EventPayload::Error(_) => {
                state.store(false, Ordering::Release);
            }
            EventPayload::Received {
                topic: Some(ha_discovery::BIRTH_TOPIC),
                data: b"online",
                ..
            } => refresh_event.store(true, Ordering::Release),
            _ => {}
        })
        .ok()?;
        Some(Self {
            client,
            connected,
            refresh,
            reconnect,
            discovery_cursor: 0,
            subscribed: false,
            state_countdown: 0,
            id,
        })
    }
    fn poll(&mut self, status: Status) {
        if !self.connected.load(Ordering::Acquire) {
            self.subscribed = false;
            return;
        }
        if self.reconnect.swap(false, Ordering::AcqRel) {
            self.subscribed = false;
        }
        if self.refresh.swap(false, Ordering::AcqRel) {
            self.discovery_cursor = 0;
            self.state_countdown = 0;
        }
        if !self.subscribed {
            if self
                .client
                .subscribe(ha_discovery::BIRTH_TOPIC, QoS::AtLeastOnce)
                .is_err()
            {
                return;
            }
            self.subscribed = true;
        }

        // At most one discovery message per main-loop iteration. This avoids
        // filling the bounded MQTT outbox when the broker is slow.
        let ip = management_ip().map_or_else(String::new, |ip| Ipv4Addr::from(ip).to_string());
        if let Some(entity) = ENTITIES.get(self.discovery_cursor) {
            let (topic, payload) = entity.discovery(&self.id, VERSION, &ip);
            if self
                .client
                .enqueue(&topic, QoS::AtLeastOnce, true, payload.as_bytes())
                .is_ok()
            {
                self.discovery_cursor += 1;
            }
            return;
        }
        if self.discovery_cursor == ENTITIES.len() {
            // Remove the previous draft's Ethernet sensor before using the
            // binary_sensor version. Empty retained discovery deletes an entity.
            let legacy = ha_discovery::legacy_ethernet_topic(&self.id);
            if self
                .client
                .enqueue(&legacy, QoS::AtLeastOnce, true, b"")
                .is_ok()
            {
                self.discovery_cursor += 1;
            }
            return;
        }
        if self.discovery_cursor == ENTITIES.len() + 1 {
            let topic = ha_discovery::availability_topic(&self.id);
            if self
                .client
                .enqueue(&topic, QoS::AtLeastOnce, true, b"online")
                .is_ok()
            {
                self.discovery_cursor += 1;
            }
            return;
        }
        if self.state_countdown > 0 {
            self.state_countdown -= 1;
            return;
        }
        let topic = ha_discovery::state_topic(&self.id);
        let payload = status_json(status);
        if self
            .client
            .enqueue(&topic, QoS::AtMostOnce, false, payload.as_bytes())
            .is_ok()
        {
            self.state_countdown = ha_discovery::STATE_INTERVAL - 1;
        }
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
        // A provisioned configuration explicitly enables the isolated-LAN dashboard.
        let token = config_store::admin()?;
        if token.len() < 32 {
            return None;
        }
        let settings = config_store::current();
        let ip = settings.ip.parse::<Ipv4Addr>().ok()?.octets();
        let mask = settings.mask.parse::<Ipv4Addr>().ok()?.octets();
        let gateway = settings.gateway.parse::<Ipv4Addr>().ok()?.octets();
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
            if let Some(mqtt) = &mut self.mqtt {
                mqtt.poll(status);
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
