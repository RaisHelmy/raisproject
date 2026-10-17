//! OpenD wire framing: 44-byte little-endian header + protobuf body.
//! "FT" | protoID u32 | protoFmtType u8 | protoVer u8 | serialNo u32 | bodyLen u32 | SHA1(body) [20] | reserved [8]

use sha1::{Digest, Sha1};

pub const HEADER_LEN: usize = 44;
/// Bodies above this are treated as a corrupt stream (largest real responses are a few MB).
pub const MAX_BODY: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Frame { pub proto_id: u32, pub serial: u32, pub body: Vec<u8> }

#[derive(Debug, PartialEq)]
pub enum FrameError { BadMagic, BadFormat(u8), TooLarge(usize), BadSha1 { proto_id: u32, serial: u32 } }

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            FrameError::BadMagic => write!(f, "bad frame magic (stream out of sync)"),
            FrameError::BadFormat(t) => write!(f, "unsupported body format {t} (protobuf only)"),
            FrameError::TooLarge(n) => write!(f, "frame body of {n} bytes exceeds the limit"),
            FrameError::BadSha1 { proto_id, serial } => write!(f, "body SHA1 mismatch (proto {proto_id}, serial {serial})"),
        }
    }
}

pub fn encode(proto_id: u32, serial: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(b"FT");
    out.extend_from_slice(&proto_id.to_le_bytes());
    out.push(0); // protobuf
    out.push(0); // protoVer
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&Sha1::digest(body));
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(body);
    out
}

fn u32_at(b: &[u8], i: usize) -> u32 { u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) }

/// Parses one frame from the front of `buf`. Ok(None) = need more bytes; Ok(Some((frame, used))).
/// Any error means the stream can't be trusted any more — the caller drops the connection.
pub fn decode(buf: &[u8]) -> Result<Option<(Frame, usize)>, FrameError> {
    if buf.len() >= 2 && &buf[..2] != b"FT" { return Err(FrameError::BadMagic); }
    if buf.len() < HEADER_LEN { return Ok(None); }
    if buf[6] != 0 { return Err(FrameError::BadFormat(buf[6])); }
    let (proto_id, serial, len) = (u32_at(buf, 2), u32_at(buf, 8), u32_at(buf, 12) as usize);
    if len > MAX_BODY { return Err(FrameError::TooLarge(len)); }
    if buf.len() < HEADER_LEN + len { return Ok(None); }
    let body = &buf[HEADER_LEN..HEADER_LEN + len];
    if Sha1::digest(body).as_slice() != &buf[16..36] { return Err(FrameError::BadSha1 { proto_id, serial }); }
    Ok(Some((Frame { proto_id, serial, body: body.to_vec() }, HEADER_LEN + len)))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Tiny deterministic PRNG for fuzzing (no extra dependency).
    pub struct Rng(pub u64);
    impl Rng {
        pub fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
        pub fn below(&mut self, n: u64) -> u64 { self.next() % n.max(1) }
        pub fn bytes(&mut self, n: usize) -> Vec<u8> { (0..n).map(|_| self.next() as u8).collect() }
    }

    #[test]
    fn roundtrip_and_header_layout() {
        let f = encode(2202, 77, b"hello");
        assert_eq!(f.len(), HEADER_LEN + 5);
        assert_eq!(&f[..2], b"FT");
        let (got, used) = decode(&f).unwrap().unwrap();
        assert_eq!((got.proto_id, got.serial, got.body.as_slice(), used), (2202, 77, &b"hello"[..], f.len()));
        assert_eq!(decode(&encode(1, 1, b"")).unwrap().unwrap().0.body.len(), 0);
    }

    #[test]
    fn partial_frames_wait_for_more_bytes() {
        let f = encode(1004, 3, &[9u8; 100]);
        for cut in 0..f.len() { assert_eq!(decode(&f[..cut]).unwrap_or(None), None, "cut at {cut}"); }
    }

    #[test]
    fn corrupt_frames_are_rejected() {
        let mut f = encode(3203, 5, b"body!");
        f[HEADER_LEN] ^= 1;
        assert!(matches!(decode(&f), Err(FrameError::BadSha1 { .. })));
        let mut g = encode(3203, 5, b"x"); g[0] = b'X';
        assert_eq!(decode(&g), Err(FrameError::BadMagic));
        let mut h = encode(3203, 5, b"x"); h[6] = 1;
        assert_eq!(decode(&h), Err(FrameError::BadFormat(1)));
        let mut k = encode(3203, 5, b"x"); k[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(decode(&k), Err(FrameError::TooLarge(_))));
    }

    #[test]
    fn back_to_back_frames_split_correctly() {
        let mut s = encode(1, 1, b"a"); s.extend(encode(2, 2, b"bb")); s.extend(encode(3, 3, b"ccc"));
        let mut off = 0; let mut ids = vec![];
        while let Some((f, n)) = decode(&s[off..]).unwrap() { ids.push(f.proto_id); off += n; }
        assert_eq!((ids, off), (vec![1, 2, 3], s.len()));
    }

    /// Fuzz: random garbage, random mutations of valid frames and random split points must never
    /// panic, never read past the buffer, and never accept a body whose SHA1 doesn't match.
    #[test]
    fn fuzz_decoder() {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..20_000 {
            let n = r.below(120) as usize;
            let _ = decode(&r.bytes(n));
            let len = r.below(64) as usize;
            let body = r.bytes(len);
            let mut f = encode(r.next() as u32, r.next() as u32, &body);
            let flips = r.below(4);
            for _ in 0..flips { let i = r.below(f.len() as u64) as usize; f[i] ^= 1 << r.below(8); }
            let cut = r.below(f.len() as u64 + 1) as usize;
            if let Ok(Some((g, used))) = decode(&f[..cut]) {
                assert!(used <= cut);
                assert_eq!(Sha1::digest(&g.body).as_slice(), &f[16..36]);
            }
        }
    }
}
