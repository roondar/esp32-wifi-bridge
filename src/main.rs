//! ESP32 Wi-Fi to Ethernet Transparent Bridge

#![warn(clippy::undocumented_unsafe_blocks, clippy::pedantic, clippy::nursery)]
#![no_std]

#[cfg(feature = "management")]
extern crate std;
#[cfg(feature = "management")]
mod config_model;
#[cfg(feature = "management")]
mod config_store;
#[cfg(feature = "management")]
mod ha_discovery;
#[cfg(feature = "management")]
mod management;
#[cfg(feature = "management")]
mod management_demux;
#[cfg(feature = "management")]
mod portal_dns;
#[cfg(feature = "management")]
mod provisioning;

use esp_idf_svc::{hal::delay, timer::EspTaskTimerService};

mod bridge;
mod callback_gate;
mod ethernet_rx;
mod tx_diagnostics;
mod wifi_reconnect;
#[allow(clippy::wildcard_imports)]
use bridge::*;

fn main() {
    // It is necessary to call this function once. Otherwise some patches to the runtime
    // implemented by esp-idf-sys might not link properly. See https://github.com/esp-rs/esp-idf-template/issues/71
    esp_idf_svc::sys::link_patches();

    // Bind the log crate to the ESP Logging facilities
    esp_idf_svc::log::EspLogger::initialize_default();

    #[cfg(feature = "management")]
    management::start_rollback_deadline();
    let idle = Bridge::new();
    let ethup = Bridge::<EthReady>::from(idle);
    let wifiup = Bridge::<WifiReady>::from(ethup);
    let mut running = Bridge::<Running>::from(wifiup);
    let clock = EspTaskTimerService::new().expect("Failed to initialize monotonic clock!");

    #[cfg(feature = "management")]
    let mut management = management::Services::start(Bridge::<Running>::client_mac());

    #[cfg(feature = "management")]
    let mut ever_connected = false;
    #[cfg(feature = "management")]
    let boot_time = clock.now();

    loop {
        running.poll_wifi(&clock);
        #[cfg(feature = "management")]
        {
            let status = running.management_status();
            if let Some(services) = management.as_mut() {
                services.poll(status);
            }
            ever_connected |= status.connected;
            if !ever_connected
                && !config_store::trial()
                && clock.now().saturating_sub(boot_time) >= core::time::Duration::from_secs(120)
                && config_store::request_recovery().is_ok()
            {
                log::warn!("Initial Wi-Fi association failed; entering protected recovery");
                provisioning::restart();
            }
        }
        delay::FreeRtos::delay_ms(1000);
        running.report_tx_diagnostics();
    }
}
