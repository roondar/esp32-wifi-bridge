//! Bounded configuration codec shared by the device and host tests.
use std::{fmt::Write as _, net::Ipv4Addr, string::String, vec::Vec};

pub const MAX_RECORD: usize = 1024;
pub const MAX_FORM: usize = 3072;

pub fn valid_admin_password(password: &str) -> bool {
    (16..=128).contains(&password.len()) && password.bytes().all(|b| (33..=126).contains(&b))
}

#[derive(Clone)]
pub struct Settings {
    pub ssid: String,
    pub wifi_password: String,
    pub ip: String,
    pub mask: String,
    pub gateway: String,
    pub mqtt_uri: String,
    pub mqtt_user: String,
    pub mqtt_password: String,
}

impl Settings {
    pub fn valid(&self) -> bool {
        let printable = |s: &str| !s.chars().any(char::is_control);
        if self.ssid.is_empty()
            || self.ssid.len() > 32
            || !printable(&self.ssid)
            || !(8..=63).contains(&self.wifi_password.len())
            || !self.wifi_password.bytes().all(|b| (32..=126).contains(&b))
            || self.mqtt_user.len() > 128
            || self.mqtt_password.len() > 128
            || !printable(&self.mqtt_user)
            || !printable(&self.mqtt_password)
            || !valid_broker(&self.mqtt_uri)
        {
            return false;
        }
        let (Ok(ip), Ok(mask), Ok(gateway)) = (
            self.ip.parse::<Ipv4Addr>(),
            self.mask.parse::<Ipv4Addr>(),
            self.gateway.parse::<Ipv4Addr>(),
        ) else {
            return false;
        };
        let (ip, mask, gateway) = (u32::from(ip), u32::from(mask), u32::from(gateway));
        let host = !mask;
        let ip_host = ip & host;
        let gw_host = gateway & host;
        mask != 0
            && host >= 3
            && host & host.wrapping_add(1) == 0
            && ip >> 24 != 0
            && ip >> 24 < 224
            && ip >> 24 != 127
            && ip_host != 0
            && ip_host != host
            && gw_host != 0
            && gw_host != host
            && ip != gateway
            && ip & mask == gateway & mask
    }

    pub fn encode(&self) -> Vec<u8> {
        [
            "RB1",
            &self.ssid,
            &self.wifi_password,
            &self.ip,
            &self.mask,
            &self.gateway,
            &self.mqtt_uri,
            &self.mqtt_user,
            &self.mqtt_password,
        ]
        .join("\0")
        .into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_RECORD {
            return None;
        }
        let mut fields = core::str::from_utf8(bytes).ok()?.split('\0');
        if fields.next()? != "RB1" {
            return None;
        }
        let config = Self {
            ssid: fields.next()?.into(),
            wifi_password: fields.next()?.into(),
            ip: fields.next()?.into(),
            mask: fields.next()?.into(),
            gateway: fields.next()?.into(),
            mqtt_uri: fields.next()?.into(),
            mqtt_user: fields.next()?.into(),
            mqtt_password: fields.next()?.into(),
        };
        (fields.next().is_none() && config.valid()).then_some(config)
    }

    pub fn public_form(&self) -> String {
        let mut out = String::new();
        for (key, value) in [
            ("ssid", &self.ssid),
            ("ip", &self.ip),
            ("mask", &self.mask),
            ("gateway", &self.gateway),
            ("mqtt_uri", &self.mqtt_uri),
            ("mqtt_user", &self.mqtt_user),
        ] {
            if !out.is_empty() {
                out.push('&');
            }
            out.push_str(key);
            out.push('=');
            for b in value.bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        }
        out
    }

    pub fn apply_form(&self, bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_FORM {
            return None;
        }
        let text = core::str::from_utf8(bytes).ok()?;
        let mut next = self.clone();
        let mut seen = 0u16;
        let mut clear_mqtt = false;
        let mut replacement_mqtt = None;
        for pair in text.split('&') {
            let (key, raw) = pair.split_once('=')?;
            let value = decode_form(raw)?;
            let bit = match key {
                "ssid" => {
                    next.ssid = value;
                    0
                }
                "wifi_password" => {
                    if !value.is_empty() {
                        next.wifi_password = value;
                    }
                    1
                }
                "ip" => {
                    next.ip = value;
                    2
                }
                "mask" => {
                    next.mask = value;
                    3
                }
                "gateway" => {
                    next.gateway = value;
                    4
                }
                "mqtt_uri" => {
                    next.mqtt_uri = value;
                    5
                }
                "mqtt_user" => {
                    next.mqtt_user = value;
                    6
                }
                "mqtt_password" => {
                    replacement_mqtt = Some(value);
                    7
                }
                "clear_mqtt_password" => {
                    clear_mqtt = value == "yes";
                    8
                }
                _ => return None,
            };
            let flag = 1 << bit;
            if seen & flag != 0 {
                return None;
            }
            seen |= flag;
        }
        if seen & 0xff != 0xff {
            return None;
        }
        if clear_mqtt {
            next.mqtt_password.clear();
        } else if let Some(password) = replacement_mqtt.filter(|v| !v.is_empty()) {
            next.mqtt_password = password;
        } else if next.mqtt_uri != self.mqtt_uri || next.mqtt_user != self.mqtt_user {
            // Do not silently send a previous broker's password to a new broker.
            next.mqtt_password.clear();
        }
        if next.mqtt_uri.is_empty() {
            next.mqtt_user.clear();
            next.mqtt_password.clear();
        }
        (next.valid() && next.encode().len() <= MAX_RECORD).then_some(next)
    }
}

fn valid_broker(uri: &str) -> bool {
    if uri.is_empty() {
        return true;
    }
    if uri.len() > 160 {
        return false;
    }
    let Some(address) = uri
        .strip_prefix("mqtt://")
        .or_else(|| uri.strip_prefix("mqtts://"))
    else {
        return false;
    };
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()),
        None => (address, Some(1883)),
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && port.is_some_and(|p| p != 0)
}

fn decode_form(raw: &str) -> Option<String> {
    let mut bytes = raw.bytes();
    let mut out = Vec::new();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'+' => b' ',
            b'%' => {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                u8::try_from(high * 16 + low).ok()?
            }
            _ => b,
        });
    }
    String::from_utf8(out).ok()
}

#[cfg(all(test, not(target_os = "espidf")))]
mod tests {
    use super::*;
    fn sample() -> Settings {
        Settings {
            ssid: "Old Wi-Fi".into(),
            wifi_password: "12345678".into(),
            ip: "192.0.2.10".into(),
            mask: "255.255.255.0".into(),
            gateway: "192.0.2.1".into(),
            mqtt_uri: "mqtt://192.0.2.2:1883".into(),
            mqtt_user: "bridge".into(),
            mqtt_password: "secret".into(),
        }
    }
    const FORM: &str = "ssid=New+Wi-Fi&wifi_password=&ip=192.0.2.10&mask=255.255.255.0&gateway=192.0.2.1&mqtt_uri=mqtt%3A%2F%2F192.0.2.2%3A1883&mqtt_user=bridge&mqtt_password=";
    #[test]
    fn validates_admin_password() {
        assert!(valid_admin_password("a-unique-password!"));
        assert!(!valid_admin_password("short"));
        assert!(!valid_admin_password("contains whitespace"));
        assert!(!valid_admin_password("abcdefghijklmnop\n"));
        assert!(!valid_admin_password(&"a".repeat(129)));
    }
    #[test]
    fn record_round_trip() {
        let original = sample();
        let decoded = Settings::decode(&original.encode()).unwrap();
        assert_eq!(decoded.encode(), original.encode());
        assert!(!decoded.public_form().contains("secret"));
        assert!(!decoded.public_form().contains("wifi_password"));
        assert!(!decoded.public_form().contains("mqtt_password"));
    }
    #[test]
    fn update_preserves_unchanged_secrets() {
        let changed = sample().apply_form(FORM.as_bytes()).unwrap();
        assert_eq!(changed.ssid, "New Wi-Fi");
        assert_eq!(changed.wifi_password, "12345678");
        assert_eq!(changed.mqtt_password, "secret");
    }
    #[test]
    fn changed_broker_does_not_inherit_secret() {
        let form = FORM.replace("192.0.2.2%3A1883", "192.0.2.3%3A1883");
        assert!(sample()
            .apply_form(form.as_bytes())
            .unwrap()
            .mqtt_password
            .is_empty());
    }
    #[test]
    fn rejects_invalid_input() {
        assert!(sample()
            .apply_form(FORM.replace("255.255.255.0", "255.0.255.0").as_bytes())
            .is_none());
        assert!(sample()
            .apply_form(FORM.replace("New+Wi-Fi", "%00").as_bytes())
            .is_none());
        assert!(sample()
            .apply_form(format!("{FORM}&ssid=duplicate").as_bytes())
            .is_none());
        assert!(sample()
            .apply_form(FORM.replace("New+Wi-Fi", "%ZZ").as_bytes())
            .is_none());
    }
}
