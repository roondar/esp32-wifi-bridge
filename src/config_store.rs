//! Two NVS slots: consume an armed trial before use; commit only after confirmation.
use core::sync::atomic::{AtomicBool, Ordering};
use esp_idf_svc::{
    nvs::{EspDefaultNvs, EspDefaultNvsPartition},
    sys,
};
use once_cell::sync::OnceCell;
use std::{string::String, sync::Mutex, thread, time::Duration};

use crate::config_model::{valid_admin_password, Settings, MAX_RECORD};

static SETTINGS: OnceCell<Settings> = OnceCell::new();
static ADMIN: OnceCell<String> = OnceCell::new();
static RECOVERY: AtomicBool = AtomicBool::new(false);
static STORE: OnceCell<Mutex<Store>> = OnceCell::new();
static TRIAL: AtomicBool = AtomicBool::new(false);
static STAGED: AtomicBool = AtomicBool::new(false);

struct Store {
    nvs: EspDefaultNvs,
    active: u8,
    running: u8,
}
const fn slot(index: u8) -> &'static str {
    if index == 0 {
        "slot_a"
    } else {
        "slot_b"
    }
}
fn read(nvs: &EspDefaultNvs, index: u8) -> Option<Settings> {
    let mut buf = [0; MAX_RECORD];
    Settings::decode(nvs.get_blob(slot(index), &mut buf).ok()??)
}
fn defaults() -> Settings {
    Settings {
        ssid: option_env!("WIFI_SSID").unwrap_or("").into(),
        wifi_password: option_env!("WIFI_PASS").unwrap_or("").into(),
        ip: option_env!("RB_IP").unwrap_or("").into(),
        mask: option_env!("RB_MASK").unwrap_or("").into(),
        gateway: option_env!("RB_GATEWAY").unwrap_or("").into(),
        mqtt_uri: option_env!("RB_MQTT_URI").unwrap_or("").into(),
        mqtt_user: option_env!("RB_MQTT_USER").unwrap_or("").into(),
        mqtt_password: option_env!("RB_MQTT_PASSWORD").unwrap_or("").into(),
    }
}
extern "C" {
    fn rustbridge_boot_random(buffer: *mut u8, len: usize);
}

/// Called only before any radio or ADC is initialized.
pub fn boot_secret() -> String {
    let mut random = [0u8; 16];
    // SAFETY: the C adapter enables the hardware entropy source before RF
    // starts and writes exactly the length of the supplied buffer.
    unsafe {
        rustbridge_boot_random(random.as_mut_ptr(), random.len());
    }
    random.iter().fold(String::new(), |mut out, byte| {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
        out
    })
}
fn load_admin(nvs: &EspDefaultNvs) -> Option<String> {
    let mut buf = [0; 129];
    if let Some(token) = nvs.get_str("admin", &mut buf).ok()? {
        if valid_admin_password(token) {
            return Some(token.into());
        }
    }
    let token = option_env!("RB_ADMIN_TOKEN")
        .filter(|v| valid_admin_password(v))
        .map_or_else(boot_secret, String::from);
    nvs.set_str("admin", &token).ok()?;
    Some(token)
}
pub fn admin() -> Option<&'static str> {
    ADMIN.get().map(String::as_str)
}
pub fn needs_setup() -> bool {
    RECOVERY.load(Ordering::Acquire) || !current().valid()
}
pub fn initial_setup() -> bool {
    STORE.get().is_some() && !current().valid() && !trial()
}
pub fn request_recovery() -> Result<(), ()> {
    let store = STORE.get().ok_or(())?.lock().map_err(|_| ())?;
    if trial() || staged() {
        return Err(());
    }
    store.nvs.set_u8("recovery", 1).map_err(|_| ())
}
pub fn init(partition: Option<&EspDefaultNvsPartition>) {
    let mut config = defaults();
    if let Some(nvs) = partition.and_then(|p| EspDefaultNvs::new(p.clone(), "rbconfig", true).ok())
    {
        if nvs.get_u8("recovery").ok().flatten() == Some(1) && nvs.set_u8("recovery", 0).is_ok() {
            RECOVERY.store(true, Ordering::Release);
        }
        let active = nvs
            .get_u8("active")
            .ok()
            .flatten()
            .filter(|v| *v <= 1)
            .unwrap_or(0);
        if let Some(saved) = read(&nvs, active) {
            config = saved;
        }
        let mut running = active;
        let pending = nvs.get_u8("pending").ok().flatten().unwrap_or(0);
        if (1..=2).contains(&pending) {
            // Clear the one-shot marker before starting the candidate. A reset
            // or power loss then boots the old active slot, not the failed trial.
            if nvs.set_u8("pending", 0).is_ok() {
                let candidate = pending - 1;
                if candidate != active {
                    if let Some(saved) = read(&nvs, candidate) {
                        config = saved;
                        running = candidate;
                        TRIAL.store(true, Ordering::Release);
                    }
                }
            }
        }
        if config.valid() {
            if let Some(token) = load_admin(&nvs) {
                let _ = ADMIN.set(token);
            }
        }
        let _ = STORE.set(Mutex::new(Store {
            nvs,
            active,
            running,
        }));
    }
    let _ = SETTINGS.set(config);
    if trial() {
        let result = thread::Builder::new()
            .name("config-trial".into())
            .stack_size(4096)
            .spawn(|| {
                thread::sleep(Duration::from_mins(3));
                if let Some(store) = STORE.get() {
                    if let Ok(_guard) = store.lock() {
                        if trial() {
                            restart();
                        }
                    }
                }
            });
        if result.is_err() {
            restart();
        }
    }
}
fn restart() {
    // SAFETY: the SDK restart function accepts no arguments.
    unsafe { sys::esp_restart() }
}
pub fn current() -> &'static Settings {
    SETTINGS
        .get()
        .expect("Configuration initialized before Wi-Fi")
}
pub fn trial() -> bool {
    TRIAL.load(Ordering::Acquire)
}
pub fn staged() -> bool {
    STAGED.load(Ordering::Acquire)
}
pub fn stage(next: &Settings) -> Result<(), ()> {
    stage_with_admin(next, None)
}
pub fn stage_initial(next: &Settings, password: &str) -> Result<(), ()> {
    if !initial_setup() || !valid_admin_password(password) {
        return Err(());
    }
    stage_with_admin(next, Some(password))
}
fn stage_with_admin(next: &Settings, password: Option<&str>) -> Result<(), ()> {
    let mut store = STORE.get().ok_or(())?.lock().map_err(|_| ())?;
    if trial() || staged() || !next.valid() {
        return Err(());
    }
    let target = 1 - store.active;
    // The active record remains untouched until the candidate is confirmed.
    store
        .nvs
        .set_blob(slot(target), &next.encode())
        .map_err(|_| ())?;
    if let Some(password) = password {
        // Commit the chosen credential before arming the initial trial.
        // No confirmed settings exist at this point.
        store.nvs.set_str("admin", password).map_err(|_| ())?;
    }
    store.nvs.set_u8("pending", target + 1).map_err(|_| ())?;
    store.running = target;
    STAGED.store(true, Ordering::Release);
    drop(store);
    Ok(())
}
pub fn confirm() -> Result<(), ()> {
    let mut store = STORE.get().ok_or(())?.lock().map_err(|_| ())?;
    if !trial() {
        return Err(());
    }
    let running = store.running;
    store.nvs.set_u8("active", running).map_err(|_| ())?;
    store.active = running;
    TRIAL.store(false, Ordering::Release);
    drop(store);
    Ok(())
}
