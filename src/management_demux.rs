//! Allocate no memory while classifying frames on the Wi-Fi RX path.
pub fn is_management(frame: &[u8], ip: [u8; 4]) -> bool {
    if frame.len() < 14 || ip == [0; 4] {
        return false;
    }
    let payload = &frame[14..];
    match u16::from_be_bytes([frame[12], frame[13]]) {
        0x0800 => {
            if payload.len() < 20 || payload[0] >> 4 != 4 {
                return false;
            }
            let ihl = usize::from(payload[0] & 15) * 4;
            let length = usize::from(u16::from_be_bytes([payload[2], payload[3]]));
            ihl >= 20 && length >= ihl && length <= payload.len() && payload[16..20] == ip
        }
        0x0806 => {
            payload.len() >= 28
                && payload[..6] == [0, 1, 8, 0, 6, 4]
                && matches!(u16::from_be_bytes([payload[6], payload[7]]), 1 | 2)
                && payload[24..28] == ip
        }
        _ => false,
    }
}

#[cfg(all(test, not(target_os = "espidf")))]
mod tests {
    use super::*;
    const IP: [u8; 4] = [192, 168, 1, 60];
    fn ipv4(dst: [u8; 4]) -> [u8; 34] {
        let mut f = [0; 34];
        f[12..14].copy_from_slice(&[8, 0]);
        f[14] = 0x45;
        f[16..18].copy_from_slice(&20u16.to_be_bytes());
        f[30..34].copy_from_slice(&dst);
        f
    }
    fn arp(target: [u8; 4]) -> [u8; 42] {
        let mut f = [0; 42];
        f[12..14].copy_from_slice(&[8, 6]);
        f[14..22].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1]);
        f[38..42].copy_from_slice(&target);
        f
    }
    #[test]
    fn management_only() {
        assert!(is_management(&ipv4(IP), IP));
        assert!(is_management(&arp(IP), IP));
        assert!(!is_management(&ipv4([192, 168, 1, 61]), IP));
        assert!(!is_management(&arp([192, 168, 1, 61]), IP));
    }
    #[test]
    fn preserves_broadcast_and_multicast() {
        assert!(!is_management(&ipv4([255; 4]), IP));
        assert!(!is_management(&ipv4([224, 0, 0, 251]), IP));
    }
    #[test]
    fn rejects_malformed() {
        assert!(!is_management(&[0; 13], IP));
        assert!(!is_management(&ipv4(IP)[..33], IP));
        let mut f = ipv4(IP);
        f[14] = 0x4f;
        assert!(!is_management(&f, IP));
        assert!(!is_management(&ipv4(IP), [0; 4]));
    }
}
