//! Names of the shared-memory objects (SPEC §13). One prefix per
//! installation, so two installs (or a test) on one host never share an
//! object. Names stay inside macOS's 31-byte limit (`sys::MAX_SHM_NAME_LEN`).
//!
//! | Object | Name |
//! |---|---|
//! | frame ring of channel `c` | `/<prefix>-fr-<c>` |
//! | layer ring of channel `c` | `/<prefix>-ly-<c>` |
//! | status block of a per-channel process | `/<prefix>-st-<role>-<c>` |
//! | status block of control or the supervisor | `/<prefix>-st-<role>` |

use crate::Error;
use crate::status::ProcessRole;
use notele_core::ChannelId;

/// Builds the object names of one installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShmNames {
    prefix: String,
}

impl ShmNames {
    /// The production prefix.
    pub const DEFAULT_PREFIX: &'static str = "ntl";

    /// `prefix`: 1 to 8 of `[a-z0-9]`.
    pub fn new(prefix: &str) -> Result<ShmNames, Error> {
        let ok = (1..=8).contains(&prefix.len())
            && prefix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if ok {
            Ok(ShmNames {
                prefix: prefix.to_owned(),
            })
        } else {
            Err(Error::Name(prefix.to_owned()))
        }
    }

    pub fn production() -> ShmNames {
        ShmNames {
            prefix: Self::DEFAULT_PREFIX.to_owned(),
        }
    }

    pub fn frame_ring(&self, ch: ChannelId) -> String {
        format!("/{}-fr-{}", self.prefix, ch.0)
    }

    pub fn layer_ring(&self, ch: ChannelId) -> String {
        format!("/{}-ly-{}", self.prefix, ch.0)
    }

    /// `channel` is `None` for control and the supervisor (SPEC §3.6: one
    /// per machine).
    pub fn status(&self, role: ProcessRole, channel: Option<ChannelId>) -> String {
        match channel {
            Some(c) => format!("/{}-st-{}-{}", self.prefix, role.short(), c.0),
            None => format!("/{}-st-{}", self.prefix, role.short()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::check_name;

    #[test]
    fn longest_names_fit_macos() {
        let n = ShmNames::new("abcdefgh").unwrap();
        let ch = ChannelId(u16::MAX);
        for name in [
            n.frame_ring(ch),
            n.layer_ring(ch),
            n.status(ProcessRole::Supervisor, None),
            n.status(ProcessRole::VideoCore, Some(ch)),
        ] {
            assert!(check_name(&name).is_ok(), "{name}");
        }
        assert_eq!(
            ShmNames::production().status(ProcessRole::Render, Some(ChannelId(0))),
            "/ntl-st-ren-0"
        );
        assert!(ShmNames::new("").is_err());
        assert!(ShmNames::new("Upper").is_err());
        assert!(ShmNames::new("waytoolong").is_err());
    }
}
