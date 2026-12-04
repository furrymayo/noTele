//! The common header at offset 0 of every shared-memory object (SPEC §13):
//! magic number, protocol version, kind, total size, creator, channel, run.
//!
//! Layout (little-endian, 64 bytes; offsets are part of the protocol and the
//! magic and version words never move, so any later version can still read
//! them and refuse):
//!
//! | offset | type | field |
//! |---|---|---|
//! | 0 | u64 | magic `"noTeleIP"`, stored last with release ordering |
//! | 8 | u32 | `PROTOCOL_VERSION` |
//! | 12 | u32 | object kind |
//! | 16 | u64 | total size in bytes |
//! | 24 | u32 | creator pid |
//! | 28 | u32 | channel (bit 16 set = present, low 16 bits = `ChannelId`) |
//! | 32 | u64 | `RunId` of the video core the object belongs to |
//! | 40 | u64 | creation time, `CLOCK_MONOTONIC` ns |
//! | 48 | 16 bytes | reserved, zero |

use crate::sys::Mapping;
use crate::{Error, ObjectKind, PROTOCOL_VERSION, channel_code, channel_from_code};
use notele_core::ChannelId;
use notele_core::time::{MonoNs, RunId};
use std::sync::atomic::Ordering;

pub(crate) const MAGIC: u64 = u64::from_le_bytes(*b"noTeleIP");
const OFF_VERSION: usize = 8;
const OFF_KIND: usize = 12;
const OFF_TOTAL: usize = 16;
const OFF_PID: usize = 24;
const OFF_CHANNEL: usize = 28;
const OFF_RUN: usize = 32;
const OFF_CREATED: usize = 40;
/// Size of the common header; the object's own header follows.
pub(crate) const COMMON_LEN: usize = 64;

pub(crate) fn put_u32(m: &Mapping, off: usize, v: u32) -> Result<(), Error> {
    m.write(off, &v.to_le_bytes())
}
pub(crate) fn put_u64(m: &Mapping, off: usize, v: u64) -> Result<(), Error> {
    m.write(off, &v.to_le_bytes())
}
pub(crate) fn get_u32(m: &Mapping, off: usize) -> Result<u32, Error> {
    let mut b = [0u8; 4];
    m.read(off, &mut b)?;
    Ok(u32::from_le_bytes(b))
}
pub(crate) fn get_u64(m: &Mapping, off: usize) -> Result<u64, Error> {
    let mut b = [0u8; 8];
    m.read(off, &mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// The common header's fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Common {
    pub kind: ObjectKind,
    pub total: u64,
    pub pid: u32,
    pub channel: Option<ChannelId>,
    pub run: RunId,
    pub created: MonoNs,
}

/// Writes every field but the magic. The object is invisible to readers
/// until [`publish`].
pub(crate) fn init(m: &Mapping, c: &Common) -> Result<(), Error> {
    put_u32(m, OFF_VERSION, PROTOCOL_VERSION)?;
    put_u32(m, OFF_KIND, c.kind.code())?;
    put_u64(m, OFF_TOTAL, c.total)?;
    put_u32(m, OFF_PID, c.pid)?;
    put_u32(m, OFF_CHANNEL, channel_code(c.channel))?;
    put_u64(m, OFF_RUN, c.run.0)?;
    put_u64(m, OFF_CREATED, c.created.0)?;
    Ok(())
}

/// Makes the object visible: every earlier write happens-before a reader's
/// acquire load of the magic.
pub(crate) fn publish(m: &Mapping) -> Result<(), Error> {
    m.atomic(0)?.store(MAGIC, Ordering::Release);
    Ok(())
}

/// Checks magic, version, kind and size; refuses anything else (§15 row S2).
pub(crate) fn validate(m: &Mapping, name: &str, kind: ObjectKind) -> Result<Common, Error> {
    let magic = m.atomic(0)?.load(Ordering::Acquire);
    if magic == 0 {
        return Err(Error::NotReady {
            name: name.to_owned(),
        });
    }
    if magic != MAGIC {
        return Err(Error::BadMagic {
            name: name.to_owned(),
            found: magic,
        });
    }
    let version = get_u32(m, OFF_VERSION)?;
    if version != PROTOCOL_VERSION {
        return Err(Error::VersionMismatch {
            name: name.to_owned(),
            found: version,
            expected: PROTOCOL_VERSION,
        });
    }
    let k = get_u32(m, OFF_KIND)?;
    if k != kind.code() {
        return Err(Error::WrongKind {
            name: name.to_owned(),
            found: k,
            expected: kind.code(),
        });
    }
    let total = get_u64(m, OFF_TOTAL)?;
    if usize::try_from(total).map_or(true, |t| t > m.len() || t < COMMON_LEN) {
        return Err(Error::Geometry {
            name: name.to_owned(),
            detail: format!("header says {total} bytes, mapping has {}", m.len()),
        });
    }
    Ok(Common {
        kind,
        total,
        pid: get_u32(m, OFF_PID)?,
        channel: channel_from_code(get_u32(m, OFF_CHANNEL)?),
        run: RunId(get_u64(m, OFF_RUN)?),
        created: MonoNs(get_u64(m, OFF_CREATED)?),
    })
}

/// Test hook: overwrites the version word (to prove the refusal).
#[cfg(test)]
pub(crate) fn set_version(m: &Mapping, v: u32) -> Result<(), Error> {
    put_u32(m, OFF_VERSION, v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::Access;
    use crate::test_util::unique;

    fn sample(total: u64) -> Common {
        Common {
            kind: ObjectKind::Status,
            total,
            pid: 42,
            channel: Some(ChannelId(3)),
            run: RunId(7),
            created: MonoNs(9),
        }
    }

    #[test]
    fn unpublished_object_is_not_ready_and_published_one_validates() {
        let name = unique("hd");
        let w = Mapping::create(&name, 4096).unwrap();
        init(&w, &sample(4096)).unwrap();
        let r = Mapping::open(&name, Access::ReadOnly).unwrap();
        assert!(matches!(
            validate(&r, &name, ObjectKind::Status),
            Err(Error::NotReady { .. })
        ));
        publish(&w).unwrap();
        assert_eq!(
            validate(&r, &name, ObjectKind::Status).unwrap(),
            sample(4096)
        );
        assert!(matches!(
            validate(&r, &name, ObjectKind::FrameRing),
            Err(Error::WrongKind {
                found: 3,
                expected: 1,
                ..
            })
        ));
        assert!(matches!(r.write(0, &[1]), Err(Error::ReadOnly)));
        crate::sys::unlink(&name).unwrap();
    }

    #[test]
    fn version_mismatch_and_bad_magic_refuse_to_attach() {
        let name = unique("hv");
        let w = Mapping::create(&name, 4096).unwrap();
        init(&w, &sample(4096)).unwrap();
        publish(&w).unwrap();
        set_version(&w, PROTOCOL_VERSION + 1).unwrap();
        let r = Mapping::open(&name, Access::ReadOnly).unwrap();
        let e = validate(&r, &name, ObjectKind::Status).unwrap_err();
        assert!(
            matches!(e, Error::VersionMismatch { found, expected, .. }
                if found == PROTOCOL_VERSION + 1 && expected == PROTOCOL_VERSION),
            "{e}"
        );
        w.write(0, b"something").unwrap();
        assert!(matches!(
            validate(&r, &name, ObjectKind::Status),
            Err(Error::BadMagic { .. })
        ));
        crate::sys::unlink(&name).unwrap();
    }

    #[test]
    fn header_larger_than_mapping_is_refused() {
        let name = unique("hg");
        let w = Mapping::create(&name, 4096).unwrap();
        init(&w, &sample(1 << 40)).unwrap();
        publish(&w).unwrap();
        assert!(matches!(
            validate(&w, &name, ObjectKind::Status),
            Err(Error::Geometry { .. })
        ));
        crate::sys::unlink(&name).unwrap();
    }
}
