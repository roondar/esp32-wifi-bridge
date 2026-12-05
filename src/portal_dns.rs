//! Small DNS responder for an isolated setup access point, with no upstream forwarding.
pub const PORTAL_IP: [u8; 4] = [192, 168, 4, 1];

pub fn reply(query: &[u8], out: &mut [u8; 512]) -> Option<usize> {
    if query.len() < 17
        || query.len() > out.len() - 16
        || query[2] & 0xf8 != 0
        || query[4..6] != [0, 1]
        || query[6..10] != [0; 4]
    {
        return None;
    }
    let mut pos = 12;
    loop {
        let length = usize::from(*query.get(pos)?);
        pos += 1;
        if length == 0 {
            break;
        }
        if length > 63 || pos + length >= query.len() || pos + length > 267 {
            return None;
        }
        pos += length;
    }
    let question = query.get(pos..pos + 4)?;
    if question[2..4] != [0, 1] {
        return None;
    }
    let end = pos + 4;
    let answer = question[..2] == [0, 1];
    out[..end].copy_from_slice(&query[..end]);
    out[2..4].copy_from_slice(&[0x81, 0x80]);
    out[6..12].copy_from_slice(&[0, u8::from(answer), 0, 0, 0, 0]);
    if !answer {
        return Some(end);
    }
    out[end..end + 16].copy_from_slice(&[
        0xc0,
        0x0c,
        0,
        1,
        0,
        1,
        0,
        0,
        0,
        0,
        0,
        4,
        PORTAL_IP[0],
        PORTAL_IP[1],
        PORTAL_IP[2],
        PORTAL_IP[3],
    ]);
    Some(end + 16)
}

#[cfg(all(test, not(target_os = "espidf")))]
mod tests {
    use super::*;
    const A: &[u8] = &[
        0, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 3, b'w', b'w', b'w', 0, 0, 1, 0, 1,
    ];

    #[test]
    fn answers_a_and_not_aaaa() {
        let mut out = [0; 512];
        let n = reply(A, &mut out).unwrap();
        assert_eq!(&out[n - 4..n], &PORTAL_IP);
        let mut aaaa = A.to_vec();
        aaaa[18] = 28;
        assert_eq!(reply(&aaaa, &mut out), Some(A.len()));
        assert_eq!(out[7], 0);
    }
    #[test]
    fn rejects_bad_queries() {
        let mut out = [0; 512];
        assert!(reply(&A[..15], &mut out).is_none());
        let mut bad = A.to_vec();
        bad[12] = 0xc0;
        assert!(reply(&bad, &mut out).is_none());
        assert!(reply(&[0; 512], &mut out).is_none());
    }
}
