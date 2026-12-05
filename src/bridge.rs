//! Wi-Fi to Ethernet Bridge State Machine

extern crate alloc;
use alloc::{format, string::String};
use core::{
    ffi::c_void,
    sync::atomic::{AtomicBool, AtomicPtr, Ordering},
    time::Duration,
};

use esp_idf_svc::{
    eth::{EthDriver, RmiiClockConfig, RmiiEth, RmiiEthChipset},
    eventloop::{EspSystemEventLoop, EspSystemSubscription},
    hal::{delay::FreeRtos, modem::Modem, peripherals::Peripherals},
    handle::RawHandle,
    nvs::EspDefaultNvsPartition,
    sys::{self, esp, esp_err_t, ESP_OK},
    timer::EspTaskTimerService,
    wifi::{AuthMethod, ClientConfiguration, Configuration, WifiDeviceId, WifiDriver, WifiEvent},
};

use once_cell::sync::OnceCell;

use crate::callback_gate::CallbackGate;
use crate::tx_diagnostics::{EthernetTxCounters, WifiTxCounters};
use crate::wifi_reconnect::{StationLink, WifiReconnect};

// ESP-IDF Wi-Fi and Peripherals::take() are singletons. Callbacks use static
// state and the C Ethernet handle, independent of the Rust driver values.
static TO_WIFI: CallbackGate = CallbackGate::new();
static TO_ETH: CallbackGate = CallbackGate::new();
static ETH_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
static CLIENT_MAC: OnceCell<[u8; 6]> = OnceCell::new();
static ETH_TX: EthernetTxCounters = EthernetTxCounters::new();
static WIFI_TX: WifiTxCounters = WifiTxCounters::new();
static STATION_LINK: StationLink = StationLink::new();

#[cfg(not(feature = "management"))]
const SSID: &str = env!("WIFI_SSID");
#[cfg(not(feature = "management"))]
const PASS: &str = env!("WIFI_PASS");
const AUTH: AuthMethod = AuthMethod::WPA2Personal;

fn wifi_credentials() -> (&'static str, &'static str) {
    #[cfg(feature = "management")]
    {
        let config = crate::config_store::current();
        (&config.ssid, &config.wifi_password)
    }
    #[cfg(not(feature = "management"))]
    {
        (SSID, PASS)
    }
}

/// Wi-Fi to Ethernet Bridge State Machine
pub struct Bridge<S> {
    state: S,
}

/// Idle State
///
/// In this state, `peripherals`, `sysloop`, and `nvs` are initialized,
/// but no action is being performed.
pub struct Idle {
    peripherals: Peripherals,
    sysloop: EspSystemEventLoop,
    nvs: Option<EspDefaultNvsPartition>,
}

/// Ethernet Ready State
///
/// In this state, [Ethernet](esp_idf_svc::eth::EthDriver) is ready to be transitioned into the
/// [`Running`] state. Additionally, `nvs`, `modem`, and `client_mac` have been initialized and are
/// ready to be used to bring Wi-Fi up.
/// Notably, `client_mac` is sniffed from the source MAC of the first Ethernet frame we catch.
/// At some point after we have sniffed `client_mac` (not necessarily immediately), we stop
/// sniffing future frames.
pub struct EthReady {
    modem: Modem<'static>,
    sysloop: EspSystemEventLoop,
    nvs: Option<EspDefaultNvsPartition>,
    eth: EthDriver<'static, RmiiEth>,
    client_mac: [u8; 6],
}

/// Wi-Fi Ready State
///
/// In this state, Wi-Fi is ready to be transitioned into the [`Running`] state.
/// Notably, the Wi-Fi `Sta` MAC has been set to `client_mac`.
pub struct WifiReady {
    wifi_events: EspSystemSubscription<'static>,
    eth: EthDriver<'static, RmiiEth>,
    wifi: WifiDriver<'static>,
}

/// Running State
///
/// Owns both drivers. Drop closes and drains forwarding before destroying Wi-Fi,
/// then Ethernet (field order). See `SAFETY.md` for the callback/ESP-IDF contracts.
pub struct Running {
    // Unregister the station event observer before WifiDriver drops.
    _wifi_events: EspSystemSubscription<'static>,
    wifi: WifiDriver<'static>,
    eth: EthDriver<'static, RmiiEth>,
    reconnect: WifiReconnect,
}

impl Drop for Running {
    fn drop(&mut self) {
        TO_WIFI.close();
        TO_ETH.close();
        // Only the owner waits. Packet callbacks never wait for a gate or owner.
        while !TO_WIFI.is_idle() || !TO_ETH.is_idle() {
            FreeRtos::delay_ms(1);
        }
        // SAFETY: Wi-Fi is still initialized. In the pinned ESP32 library,
        // RX registration runs synchronously on the Wi-Fi task via ioctl.
        // This also finishes an RX callback paused before gate admission,
        // including its driver-owned buffer release, before Wi-Fi destruction.
        esp!(unsafe { sys::esp_wifi_internal_reg_rxcb(WifiDeviceId::Sta.into(), None) })
            .expect("Failed to unregister Wi-Fi RX callback!");
        ETH_HANDLE.store(core::ptr::null_mut(), Ordering::Relaxed);
        stop_ethernet(&mut self.eth);
        // Late RMII RX dispatch uses the static mediator after driver uninstall.
    }
}

impl Bridge<Idle> {
    /// Construct a `Bridge` in the `Idle` state.
    ///
    /// # Examples
    ///
    /// ```rust
    /// # use sm::*;
    ///
    /// let idle_bridge = Bridge::new();
    /// ```
    ///
    /// # Panics
    ///
    /// This function calls `take()` on
    /// [`Peripherals`], [`EspSystemEventLoop`], and [`EspDefaultNvsPartition`], and will panic if
    /// any of them return `Err`. Therefore, only one instance of `Bridge` should exist at any given
    /// time, and you shouldn't be using them elsewhere.
    pub fn new() -> Self {
        let peripherals = Peripherals::take().expect("Failed to take peripherals!");
        let sysloop = EspSystemEventLoop::take().expect("Failed to take sysloop!");
        let nvs = EspDefaultNvsPartition::take().ok();
        #[cfg(feature = "management")]
        crate::config_store::init(nvs.as_ref());

        #[cfg(feature = "management")]
        if crate::config_store::needs_setup() {
            crate::provisioning::run(peripherals.modem, sysloop, nvs);
        }

        Self {
            state: Idle {
                peripherals,
                sysloop,
                nvs,
            },
        }
    }
}

/// Transition from [`Idle`] to [`EthReady`].
impl From<Bridge<Idle>> for Bridge<EthReady> {
    fn from(val: Bridge<Idle>) -> Self {
        let pins = val.state.peripherals.pins;
        let mut eth = EthDriver::new_rmii(
            val.state.peripherals.mac,
            pins.gpio25,                        // RMII RDX0
            pins.gpio26,                        // RMII RDX1
            pins.gpio27,                        // RMII CRS DV
            pins.gpio23,                        // WT32-ETH01 SMI MDC
            pins.gpio22,                        // EMII TXD1
            pins.gpio21,                        // RMII TX EN
            pins.gpio19,                        // RMII TXD0
            pins.gpio18,                        // WT32-ETH01 SMI MDIO
            RmiiClockConfig::Input(pins.gpio0), // WT32-ETH01 external clock
            Some(pins.gpio16),                  // WT32-ETH01 PHY reset
            RmiiEthChipset::LAN87XX,
            Some(1), // WT32-ETH01 PHY address
            val.state.sysloop.clone(),
        )
        .expect("Failed to init EthDriver!");

        // SAFETY: initialized ESP32 RMII, never started, no low-level hooks.
        // A static input function alone is insufficient: the default dispatcher
        // dereferences a driver-owned mediator before calling it. The RX task
        // outlives driver uninstall in esp-idf-svc 0.53.0. See SAFETY.md.
        esp!(unsafe { crate::ethernet_rx::install(eth.handle()) })
            .expect("Failed to set Ethernet RX callback!");

        log::warn!("Waiting to sniff client MAC...");
        eth.start().expect("Failed to start Ethernet!");
        let client_mac = *CLIENT_MAC.wait();
        log::warn!("Sniffed client MAC: {}", mac2str(client_mac));

        stop_ethernet(&mut eth);

        log::warn!("Setting Ethernet promiscuous...");
        eth.set_promiscuous(true)
            .expect("Failed to set Ethernet promiscuous!");
        log::warn!("Ethernet promiscuous success!");

        Self {
            state: EthReady {
                modem: val.state.peripherals.modem,
                sysloop: val.state.sysloop,
                nvs: val.state.nvs,
                eth,
                client_mac,
            },
        }
    }
}

/// Transition from [`EthReady`] to [`WifiReady`].
// Retain fatal credential validation, matching the Running transition below.
#[allow(clippy::fallible_impl_from)]
impl From<Bridge<EthReady>> for Bridge<WifiReady> {
    fn from(val: Bridge<EthReady>) -> Self {
        let mut wifi = WifiDriver::new(val.state.modem, val.state.sysloop.clone(), val.state.nvs)
            .expect("Failed to init WifiDriver!");

        let (ssid, password) = wifi_credentials();
        let wifi_config = Configuration::Client(ClientConfiguration {
            ssid: ssid.try_into().unwrap(),
            auth_method: AUTH,
            password: password.try_into().unwrap(),
            ..Default::default()
        });

        wifi.set_configuration(&wifi_config)
            .expect("Failed to set Wi-Fi configuration!");
        log::warn!("Wi-Fi configuration set!");

        wifi.set_mac(WifiDeviceId::Sta, val.state.client_mac)
            .expect("Failed to set Wi-Fi MAC!");

        let wifi_events = val
            .state
            .sysloop
            .subscribe::<WifiEvent, _>(|event| match event {
                WifiEvent::StaConnected(_) => STATION_LINK.set_associated(true),
                WifiEvent::StaDisconnected(_) => STATION_LINK.set_associated(false),
                WifiEvent::StaStopped => STATION_LINK.disable(),
                _ => (),
            })
            .expect("Failed to subscribe to Wi-Fi station events!");

        Self {
            state: WifiReady {
                wifi_events,
                eth: val.state.eth,
                wifi,
            },
        }
    }
}

/// Transition from [`WifiReady`] to [`Running`].
// Retain the existing fatal initialization policy for state transitions.
#[allow(clippy::fallible_impl_from)]
impl From<Bridge<WifiReady>> for Bridge<Running> {
    fn from(val: Bridge<WifiReady>) -> Self {
        // Establish teardown ownership before registration or any fallible start.
        // Gates stay closed throughout fallible driver initialization.
        let mut running = Running {
            _wifi_events: val.state.wifi_events,
            wifi: val.state.wifi,
            eth: val.state.eth,
            reconnect: WifiReconnect::new(),
        };

        let (ssid, password) = wifi_credentials();
        let wifi_config = Configuration::Client(ClientConfiguration {
            ssid: ssid.try_into().unwrap(),
            auth_method: AUTH,
            password: password.try_into().unwrap(),
            ..Default::default()
        });

        running
            .wifi
            .set_configuration(&wifi_config)
            .expect("Failed to set Wi-Fi configuration!");
        log::warn!("Wi-Fi configuration set!");

        ETH_HANDLE.store(running.eth.handle(), Ordering::Relaxed);

        // SAFETY: Client-only Wi-Fi is initialized and stopped. The callback is a
        // static function with no borrowed environment. Running owns teardown.
        // Deliberately register RX only: esp-idf-svc 0.53.0's TX wrapper creates
        // an invalid slice even with an empty callback; we never install it.
        esp!(unsafe {
            sys::esp_wifi_internal_reg_rxcb(WifiDeviceId::Sta.into(), Some(forward_to_eth))
        })
        .expect("Failed to set Wi-Fi RX callback!");

        running.wifi.start().expect("Failed to start Wi-Fi!");
        running.eth.start().expect("Failed to start Ethernet!");

        // Release/acquire admission publishes the handle only after both drivers
        // are owned and started. Neither callback accesses the Rust driver values.
        TO_WIFI.open();
        TO_ETH.open();

        Self { state: running }
    }
}

impl Bridge<Running> {
    #[cfg(feature = "management")]
    pub fn client_mac() -> [u8; 6] {
        *CLIENT_MAC.get().expect("Client MAC learned")
    }

    #[cfg(feature = "management")]
    pub fn management_status(&self) -> crate::management::Status {
        let connected = STATION_LINK.state() == crate::wifi_reconnect::StationState::Connected;
        let mut ap = sys::wifi_ap_record_t::default();
        // SAFETY: the live Wi-Fi driver is owned by Running; ap is writable.
        let rssi = if connected && unsafe { sys::esp_wifi_sta_get_ap_info(&raw mut ap) } == ESP_OK {
            Some(ap.rssi)
        } else {
            None
        };
        crate::management::Status {
            connected,
            ethernet: self.state.eth.is_connected().unwrap_or(false),
            rssi,
        }
    }

    pub fn poll_wifi(&mut self, clock: &EspTaskTimerService) {
        if !self
            .state
            .reconnect
            .begin_attempt(&STATION_LINK, clock.now())
        {
            return;
        }

        let result = self.state.wifi.connect();
        self.state.reconnect.attempt_returned(clock.now());
        if let Err(error) = result {
            match error.code() {
                sys::ESP_ERR_WIFI_NOT_INIT
                | sys::ESP_ERR_WIFI_NOT_STARTED
                | sys::ESP_ERR_WIFI_MODE
                | sys::ESP_ERR_WIFI_SSID => {
                    STATION_LINK.disable();
                    log::warn!("Wi-Fi connect unavailable: {error}");
                }
                _ => {
                    STATION_LINK.connect_rejected();
                    log::warn!("Wi-Fi connect request failed: {error}");
                }
            }
        }
    }

    pub fn report_tx_diagnostics(&self) {
        let link = match self.state.eth.is_connected() {
            Ok(true) => "up",
            Ok(false) => "down",
            Err(_) => "unknown",
        };
        let eth = ETH_TX.take_interval();
        let wifi = WIFI_TX.take_interval();
        let station = STATION_LINK.state();
        log::warn!(
            target: "bridge.tx",
            "eth link={link} attempts={} ok={} no_mem={} link_down={} other={} gate={} \
             no_mem_len_buckets={:?} no_mem_len_min_max={:?} | wifi sta={station:?} attempts={} ok={} failed={} gate={}",
            eth.attempts(), eth.ok, eth.no_mem(), eth.link_down, eth.other, eth.gate,
            eth.no_mem_len_buckets, ETH_TX.no_mem_len_range(),
            wifi.attempts(), wifi.ok, wifi.failed, wifi.gate,
        );
    }
}

pub unsafe extern "C" fn forward_to_wifi(
    _mediator: *mut sys::esp_eth_mediator_t,
    buf: *mut u8,
    len: u32,
    _info: *mut c_void,
) -> esp_err_t {
    if CLIENT_MAC.get().is_none() && len >= 12 {
        let mut mac = [0; 6];
        // SAFETY: ESP-IDF supplies a readable RX buffer of len bytes. The checked
        // source-MAC range is within it and the local destination cannot overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(buf.add(6), mac.as_mut_ptr(), mac.len());
        }
        let _ = CLIENT_MAC.set(mac);
    }

    let guard = TO_WIFI.try_enter();
    if guard.is_some() {
        if let Ok(len) = u16::try_from(len) {
            // SAFETY: the gate keeps Wi-Fi initialized until return and
            // serializes transmitters. ESP-IDF v6.1.1 copies the valid Ethernet
            // buffer synchronously, without retaining it. Not-ready/disconnected
            // states are handled by the transmit API's error return.
            let result =
                unsafe { sys::esp_wifi_internal_tx(WifiDeviceId::Sta.into(), buf.cast(), len) };
            WIFI_TX.record(result);
        }
    } else {
        WIFI_TX.reject();
    }
    // SAFETY: Ethernet transfers ownership of this malloc-allocated RX buffer to
    // the input callback. Free exactly once, also on closed/failed transmit.
    unsafe {
        sys::free(buf.cast());
    }
    ESP_OK
}

unsafe extern "C" fn forward_to_eth(buf: *mut c_void, len: u16, eb: *mut c_void) -> esp_err_t {
    #[cfg(feature = "management")]
    if let Some(ip) = crate::management::management_ip() {
        if !buf.is_null() && len >= 14 {
            // SAFETY: the SDK supplies a readable buffer for the callback lifetime.
            let frame = unsafe { core::slice::from_raw_parts(buf.cast::<u8>(), usize::from(len)) };
            if crate::management_demux::is_management(frame, ip) {
                // SAFETY: the adapter copies the data before returning. Release eb exactly once.
                unsafe {
                    crate::management::enqueue_rx(buf, usize::from(len));
                    sys::esp_wifi_internal_free_rx_buffer(eb);
                }
                return ESP_OK;
            }
        }
    }
    let guard = TO_ETH.try_enter();
    if guard.is_some() {
        // SAFETY: ESP-IDF supplies a valid RX buffer of len bytes. Admission
        // publishes a live C handle and prevents its destruction until return.
        // Only one sender enters this direction; RMII transmit copies into DMA
        // buffers before returning and does not retain buf. No Rust driver
        // reference (mutable or shared) is constructed.
        let result = unsafe {
            sys::esp_eth_transmit(ETH_HANDLE.load(Ordering::Relaxed), buf, usize::from(len))
        };
        ETH_TX.record(result, len);
    } else {
        ETH_TX.reject();
    }
    // SAFETY: RX ownership transfers to this callback. Free eb exactly once,
    // after synchronous transmit (also when closed or transmit fails). The STA
    // dispatch paths leave recycling to this callback. No slice or TX callback.
    unsafe {
        sys::esp_wifi_internal_free_rx_buffer(eb);
    }
    ESP_OK
}

/// Stop Ethernet and wait for any outstanding SDK link check on the timer task.
fn stop_ethernet(eth: &mut EthDriver<'_, RmiiEth>) {
    static LINK_TIMER_DRAINED: AtomicBool = AtomicBool::new(false);

    eth.stop().expect("Failed to stop Ethernet!");

    // Only the bridge owner calls this. ESP-IDF disarms the link timer in
    // stop() without joining a check already dispatched on the timer task.
    // A one-shot on the same serialized task runs after that check returns.
    LINK_TIMER_DRAINED.store(false, Ordering::Relaxed);
    let timer = EspTaskTimerService::new()
        .and_then(|service| service.timer(|| LINK_TIMER_DRAINED.store(true, Ordering::Release)))
        .expect("Failed to create Ethernet link-check barrier!");
    timer
        .after(Duration::from_micros(1))
        .expect("Failed to schedule Ethernet link-check barrier!");
    while !LINK_TIMER_DRAINED.load(Ordering::Acquire) {
        FreeRtos::delay_ms(1);
    }

    // SAFETY: the timer is live and this owner runs outside the timer task.
    // Join the one-shot itself before dropping its callback storage.
    esp!(unsafe { sys::esp_timer_stop_blocking(timer.handle(), u32::MAX) })
        .expect("Failed to join Ethernet link-check barrier!");
}

/// Format MAC bytes as a hex string.
///
/// E.g. `02:aa:bb:cc:12:34`
#[inline]
fn mac2str(mac: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

#[cfg(feature = "management")]
#[no_mangle]
/// Serialize management traffic with the existing raw station TX callback.
/// SAFETY: ESP-NETIF passes a readable frame for this synchronous call.
pub unsafe extern "C" fn rustbridge_management_tx(buf: *mut c_void, len: usize) -> esp_err_t {
    let Ok(len) = u16::try_from(len) else {
        return sys::ESP_ERR_INVALID_ARG;
    };
    if buf.is_null() || len < 14 {
        return sys::ESP_ERR_INVALID_ARG;
    }
    let Some(_guard) = TO_WIFI.try_enter() else {
        return sys::ESP_ERR_INVALID_STATE;
    };
    // SAFETY: the forwarding gate ensures a live Wi-Fi driver and serialized TX.
    unsafe { sys::esp_wifi_internal_tx(WifiDeviceId::Sta.into(), buf, len) }
}

#[cfg(not(feature = "management"))]
#[no_mangle]
/// Link-safe disabled-management stub. No network service can transmit through it.
pub extern "C" fn rustbridge_management_tx(_buf: *mut c_void, _len: usize) -> esp_err_t {
    sys::ESP_ERR_NOT_SUPPORTED
}
