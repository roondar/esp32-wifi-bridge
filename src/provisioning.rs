//! First boot/recovery portal. Runs instead of the transparent bridge, never alongside it.
use crate::{config_store, management, portal_dns};
use esp_idf_svc::{
    eventloop::EspSystemEventLoop,
    hal::modem::Modem,
    http::{
        server::{Configuration as HttpConfig, EspHttpServer},
        Method,
    },
    io::Write,
    ipv4,
    netif::{EspNetif, NetifConfiguration, NetifStack},
    nvs::EspDefaultNvsPartition,
    sys,
    wifi::{AccessPointConfiguration, AuthMethod, Configuration, EspWifi, WifiDriver},
};
use std::{
    format,
    net::{Ipv4Addr, UdpSocket},
    thread,
    time::{Duration, Instant},
};

pub fn restart() -> ! {
    // SAFETY: the ESP-IDF restart API takes no arguments.
    unsafe { sys::esp_restart() }
}

fn dns_loop() {
    let Ok(socket) = UdpSocket::bind(("192.168.4.1", 53)) else {
        log::warn!("Setup DNS unavailable; open http://192.168.4.1 manually");
        return;
    };
    let mut query = [0u8; 512];
    let mut response = [0u8; 512];
    loop {
        match socket.recv_from(&mut query) {
            Ok((length, sender)) => {
                if let Some(n) = portal_dns::reply(&query[..length], &mut response) {
                    let _ = socket.send_to(&response[..n], sender);
                }
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

pub fn run(
    modem: Modem<'static>,
    events: EspSystemEventLoop,
    _nvs: Option<EspDefaultNvsPartition>,
) -> ! {
    let initial = config_store::initial_setup();
    let token = config_store::admin();
    if !initial && token.is_none() {
        // Never expose an existing configuration when persistent storage failed.
        std::println!("RustBridge setup unavailable: NVS initialization failed");
        loop {
            thread::sleep(Duration::from_secs(1));
        }
    }
    let password = if initial {
        std::string::String::new()
    } else {
        config_store::boot_secret()
    };
    let mut mac = [0u8; 6];
    // SAFETY: the SDK writes six bytes to the supplied factory-MAC buffer.
    let result = unsafe { sys::esp_efuse_mac_get_default(mac.as_mut_ptr()) };
    assert!(result == sys::ESP_OK, "Cannot read device identity");
    let ssid = format!("RustBridge-{:02X}{:02X}{:02X}", mac[3], mac[4], mac[5]);
    let driver = WifiDriver::new(modem, events, None).expect("Setup Wi-Fi init failed");
    let mut ap = NetifConfiguration::wifi_default_router();
    let address = Ipv4Addr::from(portal_dns::PORTAL_IP);
    ap.ip_configuration = Some(ipv4::Configuration::Router(ipv4::RouterConfiguration {
        subnet: ipv4::Subnet {
            gateway: address,
            mask: ipv4::Mask(24),
        },
        dhcp_enabled: true,
        dns: Some(address),
        secondary_dns: None,
    }));
    let mut wifi = EspWifi::wrap_all(
        driver,
        EspNetif::new(NetifStack::Sta).expect("Setup STA netif failed"),
        EspNetif::new_with_conf(&ap).expect("Setup AP netif failed"),
    )
    .expect("Setup netif attach failed");
    wifi.set_configuration(&Configuration::AccessPoint(AccessPointConfiguration {
        ssid: ssid.as_str().try_into().expect("Setup SSID fits"),
        password: password.as_str().try_into().expect("Setup password fits"),
        auth_method: if initial {
            AuthMethod::None
        } else {
            AuthMethod::WPA2Personal
        },
        max_connections: 1,
        ..Default::default()
    }))
    .expect("Setup AP configuration failed");
    wifi.start().expect("Setup AP start failed");

    std::println!("RustBridge setup Wi-Fi: {ssid}");
    if initial {
        std::println!("Open initial setup: expires after 10 minutes");
    } else {
        // Recovery remains protected; never print the existing admin password.
        std::println!("Recovery Wi-Fi password: {password}");
    }
    std::println!("Open http://192.168.4.1/ after joining the setup Wi-Fi");

    let _dns = thread::Builder::new()
        .name("portal-dns".into())
        .stack_size(4096)
        .spawn(dns_loop);
    let mut server = EspHttpServer::new(&HttpConfig {
        uri_match_wildcard: true,
        max_uri_handlers: 8,
        max_open_sockets: 3,
        stack_size: 12288,
        ..Default::default()
    })
    .expect("Setup HTTP start failed");
    server
        .fn_handler("/", Method::Get, move |req| {
            req.into_response(
                200,
                Some("OK"),
                &[
                    ("Content-Type", "text/html; charset=utf-8"),
                    ("Cache-Control", "no-store"),
                    ("X-Frame-Options", "DENY"),
                ],
            )?
            .write_all(if initial {
                include_bytes!("../web/setup.html").as_slice()
            } else {
                include_bytes!("../web/recovery.html").as_slice()
            })?;
            Ok::<(), esp_idf_svc::io::EspIOError>(())
        })
        .expect("Setup route failed");
    management::register_config(&mut server, token).expect("Setup config routes failed");
    server
        .fn_handler("/*", Method::Get, |req| {
            req.into_response(
                302,
                Some("Found"),
                &[
                    ("Location", "http://192.168.4.1/"),
                    ("Cache-Control", "no-store"),
                ],
            )?
            .write_all(b"Open the RustBridge setup portal")?;
            Ok::<(), esp_idf_svc::io::EspIOError>(())
        })
        .expect("Setup redirect route failed");
    // Save stages a one-shot candidate; reboot only after the HTTP reply.
    let started = Instant::now();
    loop {
        thread::sleep(Duration::from_secs(1));
        if config_store::staged() {
            thread::sleep(Duration::from_secs(2));
            restart();
        }
        if initial && started.elapsed() >= Duration::from_mins(10) {
            let _ = wifi.stop();
            drop(server);
            std::println!("Setup expired. Power-cycle to open a new setup window.");
            loop {
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
}
