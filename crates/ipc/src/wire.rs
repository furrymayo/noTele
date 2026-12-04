//! The serialisation format of message payloads (SPEC §13.3: "chosen and
//! pinned in M4-01"; D-033). Hand-written, no third-party crate, so the
//! bytes on the wire are defined here and nowhere else:
//!
//! - integers are little-endian and fixed-width (`u8` to `u64`, `i32`,
//!   `i64`); `bool` is one byte, 0 or 1 (anything else is an error);
//! - `f32` and `f64` are their IEEE 754 bit patterns, little-endian (every
//!   value, NaN payloads included, round-trips exactly);
//! - an enum is a `u8` tag followed by its fields; `Option<T>` is tag 0
//!   (`None`) or 1 then `T`;
//! - a sequence (`Vec<T>`, bytes, `String`) is a `u32` element count then the
//!   elements; strings are UTF-8;
//! - a struct is its fields in declaration order, with no padding and no
//!   field names; a message that adds a field is a new protocol version
//!   (`PROTOCOL_VERSION`) or a new message kind, never a silent extension.
//!
//! Decoding is strict: truncated input, a bad tag, a bad bool, invalid UTF-8,
//! a count larger than the remaining bytes could hold, and trailing bytes
//! after a complete message are all errors ([`WireError`]).
//!
//! This module encodes the identity types of `notele-core` that every message
//! carries (`ChannelId`, `RunId`, `FrameId`, `MonoNs`, `Timecode`). The cards
//! that send a shared type for the first time add its encoding here, with a
//! round-trip test (M4-04 `SceneSnapshot`, `GateThresholds`, gate states and
//! `GraphicConfidence`; M4-03 `PoseEstimate`); types outside `notele-core`
//! (`KeyerPreset`) are encoded in their own crate with [`Writer`] and
//! [`Reader`].

use notele_core::ChannelId;
use notele_core::time::{FrameId, MonoNs, RunId, Timecode};
use std::fmt;

/// Longest sequence a decoder accepts, in elements.
pub const MAX_SEQ: u32 = 1 << 24;

/// Why a payload does not decode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    /// The input ended inside a value.
    Truncated { needed: usize, left: usize },
    /// An enum or option tag that is not defined.
    BadTag { what: &'static str, tag: u8 },
    /// Bytes left after a complete value.
    Trailing(usize),
    /// A string that is not UTF-8.
    Utf8,
    /// A sequence count above [`MAX_SEQ`] or the remaining input.
    TooLong(u32),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::Truncated { needed, left } => {
                write!(f, "truncated: needed {needed} bytes, {left} left")
            }
            WireError::BadTag { what, tag } => write!(f, "bad {what} tag {tag}"),
            WireError::Trailing(n) => write!(f, "{n} trailing bytes"),
            WireError::Utf8 => write!(f, "string is not UTF-8"),
            WireError::TooLong(n) => write!(f, "sequence of {n} elements is too long"),
        }
    }
}

impl std::error::Error for WireError {}

/// Appends encoded values to a buffer. Reuse one `Writer` (with
/// [`Writer::clear`]) to avoid allocating per message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn f32(&mut self, v: f32) -> &mut Self {
        self.u32(v.to_bits())
    }
    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.u64(v.to_bits())
    }
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }
    /// A sequence count. Panics never: counts above `u32::MAX` are clamped,
    /// and the decoder then fails on the mismatch.
    pub fn count(&mut self, n: usize) -> &mut Self {
        self.u32(u32::try_from(n).unwrap_or(u32::MAX))
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.count(v.len());
        self.buf.extend_from_slice(v);
        self
    }
    pub fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }
    pub fn put<T: Wire>(&mut self, v: &T) -> &mut Self {
        v.encode(self);
        self
    }
}

/// Reads encoded values from a byte slice.
#[derive(Clone, Debug)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Fails unless every byte was consumed.
    pub fn finish(&self) -> Result<(), WireError> {
        match self.remaining() {
            0 => Ok(()),
            n => Err(WireError::Trailing(n)),
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        let left = self.remaining();
        if n > left {
            return Err(WireError::Truncated { needed: n, left });
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn arr<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    pub fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    pub fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
    pub fn i32(&mut self) -> Result<i32, WireError> {
        Ok(i32::from_le_bytes(self.arr()?))
    }
    pub fn i64(&mut self) -> Result<i64, WireError> {
        Ok(i64::from_le_bytes(self.arr()?))
    }
    pub fn f32(&mut self) -> Result<f32, WireError> {
        Ok(f32::from_bits(self.u32()?))
    }
    pub fn f64(&mut self) -> Result<f64, WireError> {
        Ok(f64::from_bits(self.u64()?))
    }
    pub fn bool(&mut self) -> Result<bool, WireError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            tag => Err(WireError::BadTag { what: "bool", tag }),
        }
    }
    /// A sequence count, checked against [`MAX_SEQ`] and against the input
    /// left (each element takes at least `min_elem_bytes`).
    pub fn count(&mut self, min_elem_bytes: usize) -> Result<usize, WireError> {
        let n = self.u32()?;
        let need = (n as usize).saturating_mul(min_elem_bytes.max(1));
        if n > MAX_SEQ || need > self.remaining() {
            return Err(WireError::TooLong(n));
        }
        Ok(n as usize)
    }
    pub fn bytes(&mut self) -> Result<&'a [u8], WireError> {
        let n = self.count(1)?;
        self.take(n)
    }
    pub fn string(&mut self) -> Result<String, WireError> {
        std::str::from_utf8(self.bytes()?)
            .map(str::to_owned)
            .map_err(|_| WireError::Utf8)
    }
    pub fn get<T: Wire>(&mut self) -> Result<T, WireError> {
        T::decode(self)
    }
}

/// A type with a pinned wire encoding.
pub trait Wire: Sized {
    fn encode(&self, w: &mut Writer);
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError>;
    /// Smallest encoded size; bounds sequence counts when decoding.
    const MIN_BYTES: usize = 1;
}

/// Encodes one value into a fresh buffer.
pub fn to_vec<T: Wire>(v: &T) -> Vec<u8> {
    let mut w = Writer::new();
    v.encode(&mut w);
    w.into_bytes()
}

/// Decodes exactly one value; trailing bytes are an error.
pub fn from_slice<T: Wire>(b: &[u8]) -> Result<T, WireError> {
    let mut r = Reader::new(b);
    let v = T::decode(&mut r)?;
    r.finish()?;
    Ok(v)
}

macro_rules! prim {
    ($t:ty, $m:ident, $n:expr) => {
        impl Wire for $t {
            fn encode(&self, w: &mut Writer) {
                w.$m(*self);
            }
            fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
                r.$m()
            }
            const MIN_BYTES: usize = $n;
        }
    };
}
prim!(u8, u8, 1);
prim!(u16, u16, 2);
prim!(u32, u32, 4);
prim!(u64, u64, 8);
prim!(i32, i32, 4);
prim!(i64, i64, 8);
prim!(f32, f32, 4);
prim!(f64, f64, 8);
prim!(bool, bool, 1);

impl Wire for String {
    fn encode(&self, w: &mut Writer) {
        w.str(self);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        r.string()
    }
    const MIN_BYTES: usize = 4;
}

impl<T: Wire> Wire for Option<T> {
    fn encode(&self, w: &mut Writer) {
        match self {
            None => {
                w.u8(0);
            }
            Some(v) => {
                w.u8(1);
                v.encode(w);
            }
        }
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        match r.u8()? {
            0 => Ok(None),
            1 => Ok(Some(T::decode(r)?)),
            tag => Err(WireError::BadTag {
                what: "option",
                tag,
            }),
        }
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn encode(&self, w: &mut Writer) {
        w.count(self.len());
        for v in self {
            v.encode(w);
        }
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let n = r.count(T::MIN_BYTES)?;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(T::decode(r)?);
        }
        Ok(v)
    }
    const MIN_BYTES: usize = 4;
}

macro_rules! newtype {
    ($t:ty, $inner:ty) => {
        impl Wire for $t {
            fn encode(&self, w: &mut Writer) {
                self.0.encode(w);
            }
            fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
                Ok(Self(<$inner>::decode(r)?))
            }
            const MIN_BYTES: usize = <$inner as Wire>::MIN_BYTES;
        }
    };
}
newtype!(ChannelId, u16);
newtype!(RunId, u64);
newtype!(FrameId, u64);
newtype!(MonoNs, u64);

impl Wire for Timecode {
    fn encode(&self, w: &mut Writer) {
        let Timecode {
            hours,
            minutes,
            seconds,
            frames,
            drop_frame,
        } = *self;
        w.u8(hours)
            .u8(minutes)
            .u8(seconds)
            .u8(frames)
            .bool(drop_frame);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Timecode {
            hours: r.u8()?,
            minutes: r.u8()?,
            seconds: r.u8()?,
            frames: r.u8()?,
            drop_frame: r.bool()?,
        })
    }
    const MIN_BYTES: usize = 5;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_pinned() {
        // These bytes are the protocol: a change here is a PROTOCOL_VERSION
        // bump (D-033).
        let mut w = Writer::new();
        w.u16(0x0102)
            .u32(3)
            .f64(1.5)
            .bool(true)
            .str("ok")
            .put(&Some(RunId(7)))
            .put(&Option::<FrameId>::None);
        assert_eq!(
            w.as_bytes(),
            &[
                0x02, 0x01, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xf8, 0x3f, 1, 2, 0, 0, 0, b'o', b'k', 1,
                7, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
    }

    #[test]
    fn values_round_trip_exactly() {
        let tc = Timecode {
            hours: 23,
            minutes: 59,
            seconds: 59,
            frames: 59,
            drop_frame: true,
        };
        assert_eq!(from_slice::<Timecode>(&to_vec(&tc)), Ok(tc));
        let v = vec![FrameId(0), FrameId(u64::MAX)];
        assert_eq!(from_slice::<Vec<FrameId>>(&to_vec(&v)), Ok(v));
        let s = vec!["a".to_owned(), "ü".to_owned()];
        assert_eq!(from_slice::<Vec<String>>(&to_vec(&s)), Ok(s));
        for x in [0.0, -0.0, f64::MIN_POSITIVE, f64::INFINITY, 1.0 / 3.0] {
            let back = from_slice::<f64>(&to_vec(&x)).unwrap();
            assert_eq!(back.to_bits(), x.to_bits());
        }
        let nan = f64::from_bits(0x7ff8_0000_dead_beef);
        assert_eq!(
            from_slice::<f64>(&to_vec(&nan)).unwrap().to_bits(),
            nan.to_bits()
        );
        assert_eq!(from_slice::<ChannelId>(&[3, 0]), Ok(ChannelId(3)));
        assert_eq!(from_slice::<MonoNs>(&to_vec(&MonoNs(9))), Ok(MonoNs(9)));
    }

    #[test]
    fn malformed_input_is_rejected() {
        assert_eq!(
            from_slice::<u32>(&[1, 2]),
            Err(WireError::Truncated { needed: 4, left: 2 })
        );
        assert_eq!(from_slice::<u8>(&[1, 2]), Err(WireError::Trailing(1)));
        assert_eq!(
            from_slice::<bool>(&[2]),
            Err(WireError::BadTag {
                what: "bool",
                tag: 2
            })
        );
        assert_eq!(
            from_slice::<Option<u8>>(&[5]),
            Err(WireError::BadTag {
                what: "option",
                tag: 5
            })
        );
        assert_eq!(
            from_slice::<String>(&[1, 0, 0, 0, 0xff]),
            Err(WireError::Utf8)
        );
        // A huge count with no bytes behind it never allocates.
        assert_eq!(
            from_slice::<Vec<u64>>(&[0xff, 0xff, 0xff, 0x00]),
            Err(WireError::TooLong(0x00ff_ffff))
        );
        assert_eq!(
            from_slice::<Vec<u64>>(&[2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
            Err(WireError::TooLong(2))
        );
    }
}
