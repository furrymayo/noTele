//! Audio and ancillary bytes in a frame-ring slot (SPEC §6.4, §13.1).
//!
//! Audio: interleaved `i32` samples (24-bit left-justified) as little-endian
//! 4-byte words, `samples * channels * 4` bytes. Ancillary: per packet
//! `did u8, sdid u8, line u16 LE, flags u8 (bit0 = luma_stream), len u8,
//! data[len]`. Every function is allocation-free once the caller's buffers
//! are sized; nothing here grows anything on the real-time path.

use std::fmt;

use notele_core::video::AncPacket;

/// Bytes per audio sample in a slot.
pub const AUDIO_SAMPLE_BYTES: usize = 4;
/// Bytes before a packet's data.
pub const ANC_HEADER_BYTES: usize = 6;
/// Most data bytes per packet (SMPTE ST 291-1; the `len` byte).
pub const ANC_MAX_DATA: usize = 255;
/// Packets the engine pre-fills a decode pool with (SPEC §3.4).
pub const ANC_POOL_PACKETS: usize = 64;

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

/// Decodes every packet in `src` into `out`, reusing the elements already
/// there (overwrite in place; push only when `out` is too short; never
/// truncate). Returns the packet count: the caller slices `&out[..count]`.
/// Allocation-free once `out` holds enough packets with capacity 255 each.
pub fn decode_anc(src: &[u8], out: &mut Vec<AncPacket>) -> Result<u32, AvError> {
    let mut offset = 0usize;
    let mut count = 0usize;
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
        let did = h[0];
        let sdid = h[1];
        let line = u16::from_le_bytes([h[2], h[3]]);
        let luma_stream = h[4] & 1 == 1;
        if let Some(p) = out.get_mut(count) {
            p.did = did;
            p.sdid = sdid;
            p.line = line;
            p.luma_stream = luma_stream;
            p.user_data.clear();
            p.user_data.extend_from_slice(data);
        } else {
            let mut user_data = Vec::with_capacity(ANC_MAX_DATA);
            user_data.extend_from_slice(data);
            out.push(AncPacket {
                did,
                sdid,
                line,
                luma_stream,
                user_data,
            });
        }
        count += 1;
        offset = data_start + len;
    }
    Ok(count as u32)
}

/// A pool of `n` empty packets with 255 bytes of payload capacity each, for
/// [`decode_anc`] (allocated at start-up, SPEC §3.4).
pub fn anc_pool(n: usize) -> Vec<AncPacket> {
    (0..n)
        .map(|_| AncPacket {
            did: 0,
            sdid: 0,
            line: 0,
            luma_stream: false,
            user_data: Vec::with_capacity(ANC_MAX_DATA),
        })
        .collect()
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
        let mut pool = anc_pool(ANC_POOL_PACKETS);
        let ptrs: Vec<*const u8> = pool.iter().map(|p| p.user_data.as_ptr()).collect();
        let n = decode_anc(&bytes[..enc.bytes], &mut pool).unwrap();
        assert_eq!(n, 3);
        assert_eq!(&pool[..3], &packets[..]);
        assert_eq!(pool.len(), ANC_POOL_PACKETS, "never truncated");
        for (p, ptr) in pool.iter().zip(&ptrs) {
            assert_eq!(p.user_data.as_ptr(), *ptr, "payload buffers reused");
            assert_eq!(p.user_data.capacity(), ANC_MAX_DATA);
        }
        // A short Vec grows only by what is missing.
        let mut short = anc_pool(1);
        assert_eq!(decode_anc(&bytes[..enc.bytes], &mut short).unwrap(), 3);
        assert_eq!(short.len(), 3);
        assert_eq!(&short[..], &packets[..]);
        // An empty stream decodes to zero packets and touches nothing.
        assert_eq!(decode_anc(&[], &mut pool).unwrap(), 0);
        assert_eq!(pool.len(), ANC_POOL_PACKETS);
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
        let mut out = Vec::new();
        assert_eq!(decode_anc(&bytes[..enc.bytes], &mut out).unwrap(), 2);
        assert_eq!(out, vec![packets[0].clone(), packets[2].clone()]);
        let none = encode_anc(&packets, &mut []);
        assert_eq!((none.packets, none.dropped, none.bytes), (0, 4, 0));
    }

    #[test]
    fn malformed_streams_are_errors_not_panics() {
        let mut out = Vec::new();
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
        }
    }
}
