//! Audio and ancillary bytes in a frame-ring slot (SPEC §6.4, §13.1).
//!
//! Audio: interleaved `i32` samples (24-bit left-justified) as little-endian
//! 4-byte words, `samples * channels * 4` bytes. Ancillary: per packet
//! `did u8, sdid u8, line u16 LE, flags u8 (bit0 = luma_stream), len u8,
//! data[len]`. Every function is allocation-free once the caller's buffers
//! are sized; nothing here grows anything on the real-time path. Decoded
//! ancillary data lands in a fixed [`AncBuf`] pool of [`ANC_MAX_PACKETS`]
//! packets (D-041 a).

use std::fmt;

use notele_core::video::AncPacket;
pub use notele_io::{ANC_MAX_DATA, ANC_MAX_PACKETS, AncBuf};

/// Bytes per audio sample in a slot.
pub const AUDIO_SAMPLE_BYTES: usize = 4;
/// Bytes before a packet's data.
pub const ANC_HEADER_BYTES: usize = 6;

/// Encodes `src` into `dst`; returns the bytes written. Samples that do not
/// fit are not written (the count tells the caller).
pub fn encode_audio(src: &[i32], dst: &mut [u8]) -> usize {
    let (chunks, _) = dst.as_chunks_mut::<AUDIO_SAMPLE_BYTES>();
    let n = chunks.len().min(src.len());
    for (d, s) in chunks.iter_mut().zip(src) {
        *d = s.to_le_bytes();
    }
    n * AUDIO_SAMPLE_BYTES
}

/// Decodes `src` into `dst`; returns the samples written
/// (`min(src.len() / 4, dst.len())`).
pub fn decode_audio(src: &[u8], dst: &mut [i32]) -> usize {
    let (chunks, _) = src.as_chunks::<AUDIO_SAMPLE_BYTES>();
    let n = chunks.len().min(dst.len());
    for (d, s) in dst.iter_mut().zip(chunks) {
        *d = i32::from_le_bytes(*s);
    }
    n
}

/// What [`encode_anc`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AncEncoded {
    pub bytes: usize,
    pub packets: u32,
    /// Packets that did not fit in `dst` or carried more than 255 data
    /// bytes. Counted, never silently lost.
    pub dropped: u32,
}

/// Encodes packets into `dst` in order; a packet that does not fit or is too
/// long is dropped and counted, later packets are still tried.
pub fn encode_anc(packets: &[AncPacket], dst: &mut [u8]) -> AncEncoded {
    let mut out = AncEncoded::default();
    for p in packets {
        let len = p.user_data.len();
        if len > ANC_MAX_DATA {
            out.dropped += 1;
            continue;
        }
        let need = ANC_HEADER_BYTES + len;
        let Some(d) = dst.get_mut(out.bytes..out.bytes + need) else {
            out.dropped += 1;
            continue;
        };
        d[0] = p.did;
        d[1] = p.sdid;
        d[2..4].copy_from_slice(&p.line.to_le_bytes());
        d[4] = u8::from(p.luma_stream);
        d[5] = len as u8;
        d[ANC_HEADER_BYTES..].copy_from_slice(&p.user_data);
        out.bytes += need;
        out.packets += 1;
    }
    out
}

/// A malformed ancillary byte stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvError {
    /// The stream ends inside a packet header or its data.
    Truncated {
        offset: usize,
        needed: usize,
        available: usize,
    },
}

impl fmt::Display for AvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AvError::Truncated {
                offset,
                needed,
                available,
            } => write!(
                f,
                "ancillary stream truncated at byte {offset}: {needed} bytes needed, {available} available"
            ),
        }
    }
}

impl std::error::Error for AvError {}

/// Decodes every packet in `src` into the fixed pool `out` (D-041 a):
/// clears it, then pushes each packet into a pooled slot. Returns the
/// packets kept; packets past the pool's capacity are refused and counted
/// in [`AncBuf::refused`], never grown into (SPEC §3.4). Allocation-free.
/// On a malformed stream the packets before the fault stay in `out`.
pub fn decode_anc(src: &[u8], out: &mut AncBuf) -> Result<u32, AvError> {
    out.clear();
    let mut offset = 0usize;
    let mut kept = 0u32;
    while offset < src.len() {
        let Some(h) = src.get(offset..offset + ANC_HEADER_BYTES) else {
            return Err(AvError::Truncated {
                offset,
                needed: ANC_HEADER_BYTES,
                available: src.len() - offset,
            });
        };
        let len = usize::from(h[5]);
        let data_start = offset + ANC_HEADER_BYTES;
        let Some(data) = src.get(data_start..data_start + len) else {
            return Err(AvError::Truncated {
                offset: data_start,
                needed: len,
                available: src.len() - data_start,
            });
        };
        let line = u16::from_le_bytes([h[2], h[3]]);
        if out.push(h[0], h[1], line, h[4] & 1 == 1, data) {
            kept += 1;
        }
        offset = data_start + len;
    }
    Ok(kept)
}

/// A pool of [`ANC_MAX_PACKETS`] packets for [`decode_anc`] and capture
/// (allocated at start-up, SPEC §3.4).
pub fn anc_pool() -> AncBuf {
    AncBuf::with_capacity(ANC_MAX_PACKETS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::conformance::SplitMix64;

    fn packet(did: u8, len: usize, fill: u8) -> AncPacket {
        AncPacket {
            did,
            sdid: did.wrapping_add(1),
            line: u16::from(did) * 3,
            luma_stream: did.is_multiple_of(2),
            user_data: vec![fill; len],
        }
    }

    #[test]
    fn audio_round_trip() {
        let mut rng = SplitMix64::new(11);
        let src: Vec<i32> = (0..801 * 16)
            .map(|_| (rng.next_u64() as i32) & !0xFF)
            .collect();
        let mut bytes = vec![0u8; src.len() * 4];
        assert_eq!(encode_audio(&src, &mut bytes), src.len() * 4);
        assert_eq!(&bytes[0..4], &src[0].to_le_bytes());
        let mut back = vec![0i32; src.len()];
        assert_eq!(decode_audio(&bytes, &mut back), src.len());
        assert_eq!(back, src);
        // Short destinations: the count tells the truth, nothing grows.
        let mut small = vec![0u8; 10];
        assert_eq!(encode_audio(&src, &mut small), 8);
        let mut few = vec![0i32; 3];
        assert_eq!(decode_audio(&bytes, &mut few), 3);
        assert_eq!(few, &src[..3]);
        assert_eq!(decode_audio(&bytes[..6], &mut back), 1);
        assert_eq!(encode_audio(&[], &mut bytes), 0);
    }

    #[test]
    fn anc_round_trip_reuses_the_pool() {
        let packets = vec![
            packet(0x60, 8, 0xAB),
            packet(0x50, 0, 0),
            packet(0x41, 255, 0x7F),
        ];
        let mut bytes = vec![0u8; 1024];
        let enc = encode_anc(&packets, &mut bytes);
        assert_eq!(enc.packets, 3);
        assert_eq!(enc.dropped, 0);
        assert_eq!(enc.bytes, 6 + 8 + 6 + 6 + 255);
        assert_eq!(&bytes[..6], &[0x60, 0x61, 0x20, 0x01, 1, 8]);
        let mut pool = anc_pool();
        assert_eq!(pool.capacity(), ANC_MAX_PACKETS);
        let n = decode_anc(&bytes[..enc.bytes], &mut pool).unwrap();
        assert_eq!(n, 3);
        assert_eq!(pool.packets(), &packets[..]);
        assert_eq!(pool.refused(), 0);
        let ptrs: Vec<*const u8> = pool
            .packets()
            .iter()
            .map(|p| p.user_data.as_ptr())
            .collect();
        // Decoding again reuses the same payload buffers.
        assert_eq!(decode_anc(&bytes[..enc.bytes], &mut pool).unwrap(), 3);
        for (p, ptr) in pool.packets().iter().zip(&ptrs) {
            assert_eq!(p.user_data.as_ptr(), *ptr, "payload buffers reused");
            assert_eq!(p.user_data.capacity(), ANC_MAX_DATA);
        }
        assert_eq!(pool.capacity(), ANC_MAX_PACKETS, "never grown");
        // An empty stream decodes to zero packets.
        assert_eq!(decode_anc(&[], &mut pool).unwrap(), 0);
        assert!(pool.is_empty());
        assert_eq!(pool.capacity(), ANC_MAX_PACKETS);
    }

    /// A12: 65 short packets fit a 16 KiB ring payload but not the pool. The
    /// 65th is refused and counted; the pool never grows.
    #[test]
    fn anc_decode_past_the_pool_is_refused_and_counted() {
        let packets: Vec<AncPacket> = (0..65u8).map(|i| packet(i, 0, 0)).collect();
        let mut bytes = vec![0u8; 16 * 1024];
        let enc = encode_anc(&packets, &mut bytes);
        assert_eq!((enc.packets, enc.dropped, enc.bytes), (65, 0, 390));
        let mut pool = anc_pool();
        assert_eq!(decode_anc(&bytes[..enc.bytes], &mut pool).unwrap(), 64);
        assert_eq!(pool.len(), ANC_MAX_PACKETS);
        assert_eq!(pool.refused(), 1);
        assert_eq!(pool.capacity(), ANC_MAX_PACKETS);
        assert_eq!(pool.packets(), &packets[..64]);
        // The next frame starts clean.
        assert_eq!(decode_anc(&bytes[..12], &mut pool).unwrap(), 2);
        assert_eq!(pool.refused(), 0);
    }

    #[test]
    fn anc_overflow_is_counted() {
        let packets = vec![
            packet(1, 10, 1),
            packet(2, 300, 2),
            packet(3, 4, 3),
            packet(4, 100, 4),
        ];
        let mut bytes = vec![0u8; 16 + 10 + 2];
        let enc = encode_anc(&packets, &mut bytes);
        // Packet 1 fits (16), packet 2 is too long, packet 3 fits (10),
        // packet 4 does not fit in the 2 bytes left.
        assert_eq!(enc.packets, 2);
        assert_eq!(enc.dropped, 2);
        assert_eq!(enc.bytes, 26);
        let mut out = anc_pool();
        assert_eq!(decode_anc(&bytes[..enc.bytes], &mut out).unwrap(), 2);
        assert_eq!(out.packets(), &[packets[0].clone(), packets[2].clone()][..]);
        let none = encode_anc(&packets, &mut []);
        assert_eq!((none.packets, none.dropped, none.bytes), (0, 4, 0));
    }

    #[test]
    fn malformed_streams_are_errors_not_panics() {
        let mut out = anc_pool();
        // Header cut short.
        assert_eq!(
            decode_anc(&[1, 2, 3], &mut out),
            Err(AvError::Truncated {
                offset: 0,
                needed: 6,
                available: 3,
            })
        );
        // Data shorter than `len`.
        let e = decode_anc(&[1, 2, 0, 0, 1, 9, 0xAA, 0xBB], &mut out).unwrap_err();
        assert_eq!(
            e,
            AvError::Truncated {
                offset: 6,
                needed: 9,
                available: 2,
            }
        );
        assert!(e.to_string().contains("truncated at byte 6"));
        // Random garbage never panics.
        let mut rng = SplitMix64::new(99);
        for _ in 0..2000 {
            let len = (rng.next_u64() % 64) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| rng.next_u64() as u8).collect();
            let _ = decode_anc(&bytes, &mut out);
            assert_eq!(out.capacity(), ANC_MAX_PACKETS);
        }
    }
}
