//! Home Assistant MQTT discovery, independent of the ESP-IDF runtime.
use std::{format, string::String};

pub const BIRTH_TOPIC: &str = "homeassistant/status";
pub const STATE_INTERVAL: u8 = 30;
const EXPIRE_AFTER: u8 = 90;

#[derive(Clone, Copy)]
pub struct Entity {
    component: &'static str,
    key: &'static str,
    name: &'static str,
    options: &'static str,
}

pub const ENTITIES: [Entity; 10] = [
    Entity {
        component: "sensor",
        key: "rssi_dbm",
        name: "Wi-Fi RSSI",
        options: r#","device_class":"signal_strength","unit_of_measurement":"dBm","state_class":"measurement""#,
    },
    Entity {
        component: "sensor",
        key: "uptime_seconds",
        name: "Uptime",
        options: r#","device_class":"duration","unit_of_measurement":"s""#,
    },
    Entity {
        component: "sensor",
        key: "free_heap_bytes",
        name: "Free heap",
        options: r#","device_class":"data_size","unit_of_measurement":"B","state_class":"measurement""#,
    },
    Entity {
        component: "sensor",
        key: "version",
        name: "Firmware version",
        options: r#","icon":"mdi:chip""#,
    },
    Entity {
        component: "sensor",
        key: "management_ip",
        name: "Management IP",
        options: r#","icon":"mdi:ip-network""#,
    },
    Entity {
        component: "binary_sensor",
        key: "ethernet_link",
        name: "Ethernet link",
        options: r#","device_class":"connectivity""#,
    },
    Entity {
        component: "binary_sensor",
        key: "wifi_connected",
        name: "Wi-Fi connection",
        options: r#","device_class":"connectivity""#,
    },
    Entity {
        component: "binary_sensor",
        key: "ota_enabled",
        name: "Signed OTA enabled",
        options: r#","icon":"mdi:shield-check""#,
    },
    Entity {
        component: "binary_sensor",
        key: "update_staged",
        name: "OTA image staged",
        options: r#","icon":"mdi:update""#,
    },
    Entity {
        component: "binary_sensor",
        key: "pending_verify",
        name: "OTA verification pending",
        options: r#","device_class":"problem""#,
    },
];

/// The ID is derived only from the device's factory MAC, never the printer MAC.
pub fn device_id(mac: [u8; 6]) -> String {
    format!(
        "rustbridge_{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

pub fn state_topic(id: &str) -> String {
    format!("rustbridge/{id}/state")
}

pub fn availability_topic(id: &str) -> String {
    format!("rustbridge/{id}/availability")
}

pub fn legacy_ethernet_topic(id: &str) -> String {
    format!("homeassistant/sensor/{id}/ethernet_link/config")
}

impl Entity {
    pub fn discovery(self, id: &str, version: &str, ip: &str) -> (String, String) {
        let Self {
            component,
            key,
            name,
            options,
        } = self;
        let topic = format!("homeassistant/{component}/{id}/{key}/config");
        let state = state_topic(id);
        let avail = availability_topic(id);
        let (template, binary) = if component == "binary_sensor" {
            (
                format!("{{{{ 'ON' if value_json.{key} else 'OFF' }}}}"),
                r#","payload_on":"ON","payload_off":"OFF""#,
            )
        } else {
            (format!("{{{{ value_json.{key} }}}}"), "")
        };
        // All interpolated values are fixed metadata, a hex MAC-based ID,
        // a numeric IPv4 address, or a compile-time Cargo package version.
        let payload = format!(
            r#"{{"name":"{name}","unique_id":"{id}_{key}","state_topic":"{state}","availability_topic":"{avail}","payload_available":"online","payload_not_available":"offline","expire_after":{EXPIRE_AFTER},"value_template":"{template}","entity_category":"diagnostic","device":{{"identifiers":["{id}"],"name":"RustBridge {id}","manufacturer":"RustBridge","model":"WT32-ETH01","sw_version":"{version}","configuration_url":"http://{ip}/"}}{binary}{options}}}"#
        );
        (topic, payload)
    }
}

#[cfg(all(test, not(target_os = "espidf")))]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn stable_identity() {
        assert_eq!(device_id([0, 1, 2, 3, 4, 255]), "rustbridge_0001020304ff");
    }

    #[test]
    fn unique_discovery_topics_and_bounded_payloads() {
        let id = device_id([0, 1, 2, 3, 4, 255]);
        let mut topics = BTreeSet::new();
        for entity in ENTITIES {
            let (topic, payload) = entity.discovery(&id, "0.1.0", "192.0.2.10");
            assert!(topics.insert(topic));
            assert!(payload.len() < 1024);
            assert!(payload.contains(&format!("rustbridge/{id}/state")));
            assert!(payload.contains(&format!("rustbridge/{id}/availability")));
            assert!(payload.contains("\"expire_after\":90"));
            assert!(payload.contains("\"entity_category\":\"diagnostic\""));
            assert!(payload.contains("\"configuration_url\":\"http://192.0.2.10/\""));
        }
        assert_eq!(topics.len(), 10);
        assert!(!topics.contains(&legacy_ethernet_topic(&id)));
    }

    #[test]
    fn binary_payload_matches_home_assistant() {
        let (topic, payload) = ENTITIES[5].discovery("rustbridge_01", "0.1.0", "192.0.2.10");
        assert!(topic.starts_with("homeassistant/binary_sensor/"));
        assert!(payload.contains("{{ 'ON' if value_json.ethernet_link else 'OFF' }}"));
        assert!(payload.contains("\"payload_on\":\"ON\""));
        assert!(payload.contains("\"device_class\":\"connectivity\""));
    }
}
