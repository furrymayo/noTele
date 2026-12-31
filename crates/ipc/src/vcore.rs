//! The wire codec of the video core's local control socket (SPEC §13.4),
//! shared by the server (`notele-engine`, `video::control`) and its clients
//! (`notele-api`, the control process; `notele-tools`). Moved here from the
//! engine by card M5-10 so the control process needs no engine dependency
//! (SPEC §16).
//!
//! Request ([`crate::MsgKind::VCORE_REQUEST`], [`crate::wire`] payload):
//! `u32 request_id, u8 command`, then for [`command::SELECT_SOURCE`] a
//! string (the sender name or `ndi://host:port`; empty = select nothing).
//! Reply ([`crate::MsgKind::VCORE_REPLY`]): `u32 request_id, u8 result, u8
//! body`, then the body: [`body::NONE`] nothing; [`body::STATUS`] a
//! [`VcoreStatus`] (status, the mix commands and a successful select);
//! [`body::SOURCES`] `u32 count` then `count` × (`str name, str url`) (a
//! successful list); [`body::TEXT`] a string (the reason of a
//! [`result::FAILED`]); [`body::RT`] an [`RtReport`] (the reply to
//! [`command::RT_STATUS`], D-075). Every 100 ms each client that has sent
//! a request also gets [`crate::MsgKind::VIDEO_COUNTERS`] (newest wins):
//! `u64 run, 16 x u64 counters`. A core older than `RT_STATUS` answers it
//! [`result::BAD_REQUEST`]; control then treats the core's RT state as
//! unknown.

use crate::rtmon::RtReport;
use crate::status::STATUS_COUNTERS;
use crate::wire::{Reader, WireError, Writer};

/// Request commands.
pub mod command {
    pub const STATUS: u8 = 1;
    pub const MIX_ENABLE: u8 = 2;
    pub const MIX_DISABLE: u8 = 3;
    pub const LIST_SOURCES: u8 = 4;
    pub const SELECT_SOURCE: u8 = 5;
    /// The core's RT monitor report (D-075, card t_91918edb).
    pub const RT_STATUS: u8 = 6;
}

/// Reply results.
pub mod result {
    pub const OK: u8 = 0;
    /// Not available on this channel (no live input with selectable
    /// sources; card M4-07).
    pub const NOT_AVAILABLE: u8 = 1;
    pub const BAD_REQUEST: u8 = 2;
    /// The input refused the command (NDI runtime missing, discovery
    /// failed); the body is the reason.
    pub const FAILED: u8 = 3;
}

/// Reply bodies.
pub mod body {
    pub const NONE: u8 = 0;
    pub const STATUS: u8 = 1;
    pub const SOURCES: u8 = 2;
    pub const TEXT: u8 = 3;
    pub const RT: u8 = 4;
}

/// A decoded request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub request_id: u32,
    pub command: u8,
    /// The source name of a select command.
    pub arg: Option<String>,
}

/// The core's state as a reply carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VcoreStatus {
    pub run: u64,
    pub state: u32,
    pub latency_frames: u32,
    pub mix_enabled: bool,
    /// 0 valid, 1 no signal, 2 wrong format.
    pub input_signal: u8,
    pub last_frame_plus_1: u64,
    pub counters: [u64; STATUS_COUNTERS],
}

/// A decoded reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub request_id: u32,
    pub result: u8,
    pub status: Option<VcoreStatus>,
    /// The senders discovery found, `(name, url)` (a `LIST_SOURCES` reply).
    pub sources: Option<Vec<(String, String)>>,
    /// The reason of a `FAILED` result.
    pub text: Option<String>,
    /// The RT report (an `RT_STATUS` reply).
    pub rt: Option<RtReport>,
}

impl Reply {
    /// A reply with no body.
    pub fn new(request_id: u32, result: u8) -> Reply {
        Reply {
            request_id,
            result,
            status: None,
            sources: None,
            text: None,
            rt: None,
        }
    }
}

/// The 10 Hz counters push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CountersMsg {
    pub run: u64,
    pub counters: [u64; STATUS_COUNTERS],
}

pub fn encode_request(request_id: u32, command: u8, arg: Option<&str>) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(request_id).u8(command);
    if let Some(a) = arg {
        w.str(a);
    }
    w.into_bytes()
}

pub fn decode_request(payload: &[u8]) -> Result<Request, WireError> {
    let mut r = Reader::new(payload);
    let request_id = r.u32()?;
    let command = r.u8()?;
    let arg = if command == command::SELECT_SOURCE {
        Some(r.string()?)
    } else {
        None
    };
    r.finish()?;
    Ok(Request {
        request_id,
        command,
        arg,
    })
}

fn put_status(w: &mut Writer, s: &VcoreStatus) {
    w.u64(s.run)
        .u32(s.state)
        .u32(s.latency_frames)
        .bool(s.mix_enabled)
        .u8(s.input_signal)
        .u64(s.last_frame_plus_1);
    for c in &s.counters {
        w.u64(*c);
    }
}

fn get_counters(r: &mut Reader<'_>) -> Result<[u64; STATUS_COUNTERS], WireError> {
    let mut counters = [0u64; STATUS_COUNTERS];
    for c in counters.iter_mut() {
        *c = r.u64()?;
    }
    Ok(counters)
}

pub fn encode_reply(reply: &Reply) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(reply.request_id).u8(reply.result);
    if let Some(s) = &reply.status {
        w.u8(body::STATUS);
        put_status(&mut w, s);
    } else if let Some(list) = &reply.sources {
        w.u8(body::SOURCES).u32(list.len() as u32);
        for (name, url) in list {
            w.str(name).str(url);
        }
    } else if let Some(t) = &reply.text {
        w.u8(body::TEXT).str(t);
    } else if let Some(r) = &reply.rt {
        w.u8(body::RT).put(r);
    } else {
        w.u8(body::NONE);
    }
    w.into_bytes()
}

pub fn decode_reply(payload: &[u8]) -> Result<Reply, WireError> {
    let mut r = Reader::new(payload);
    let request_id = r.u32()?;
    let result = r.u8()?;
    let mut reply = Reply::new(request_id, result);
    match r.u8()? {
        body::NONE => {}
        body::STATUS => {
            let run = r.u64()?;
            let state = r.u32()?;
            let latency_frames = r.u32()?;
            let mix_enabled = r.bool()?;
            let input_signal = r.u8()?;
            let last_frame_plus_1 = r.u64()?;
            let counters = get_counters(&mut r)?;
            reply.status = Some(VcoreStatus {
                run,
                state,
                latency_frames,
                mix_enabled,
                input_signal,
                last_frame_plus_1,
                counters,
            });
        }
        body::SOURCES => {
            let n = r.u32()?;
            let mut list = Vec::with_capacity((n as usize).min(1024));
            for _ in 0..n {
                let name = r.string()?;
                let url = r.string()?;
                list.push((name, url));
            }
            reply.sources = Some(list);
        }
        body::TEXT => reply.text = Some(r.string()?),
        body::RT => reply.rt = Some(r.get()?),
        tag => {
            return Err(WireError::BadTag {
                what: "reply body",
                tag,
            });
        }
    }
    r.finish()?;
    Ok(reply)
}

pub fn encode_counters(m: &CountersMsg) -> Vec<u8> {
    let mut w = Writer::new();
    w.u64(m.run);
    for c in &m.counters {
        w.u64(*c);
    }
    w.into_bytes()
}

pub fn decode_counters(payload: &[u8]) -> Result<CountersMsg, WireError> {
    let mut r = Reader::new(payload);
    let run = r.u64()?;
    let counters = get_counters(&mut r)?;
    r.finish()?;
    Ok(CountersMsg { run, counters })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_reply_round_trip() {
        let r = decode_request(&encode_request(7, command::STATUS, None)).unwrap();
        assert_eq!(
            r,
            Request {
                request_id: 7,
                command: command::STATUS,
                arg: None
            }
        );
        let r = decode_request(&encode_request(8, command::SELECT_SOURCE, Some("cam 2"))).unwrap();
        assert_eq!(r.arg.as_deref(), Some("cam 2"));
        // A select without its string, or trailing bytes, is malformed.
        assert!(decode_request(&encode_request(9, command::SELECT_SOURCE, None)).is_err());
        assert!(decode_request(&encode_request(9, command::STATUS, Some("x"))).is_err());
        assert!(decode_request(&[1, 2]).is_err());

        let mut counters = [0u64; STATUS_COUNTERS];
        counters[12] = 3;
        let mut reply = Reply::new(7, result::OK);
        reply.status = Some(VcoreStatus {
            run: 99,
            state: 2,
            latency_frames: 4,
            mix_enabled: false,
            input_signal: 1,
            last_frame_plus_1: 120,
            counters,
        });
        let bytes = encode_reply(&reply);
        assert_eq!(bytes.len(), 4 + 1 + 1 + 8 + 4 + 4 + 1 + 1 + 8 + 16 * 8);
        assert_eq!(decode_reply(&bytes).unwrap(), reply);
        let bare = Reply::new(1, result::NOT_AVAILABLE);
        assert_eq!(decode_reply(&encode_reply(&bare)).unwrap(), bare);
        assert!(decode_reply(&bytes[..bytes.len() - 1]).is_err());
        let mut list = Reply::new(2, result::OK);
        list.sources = Some(vec![
            (
                "HOST (Cam 1)".to_owned(),
                "ndi://cam1.example:5961".to_owned(),
            ),
            ("HOST (Cam 2)".to_owned(), String::new()),
        ]);
        assert_eq!(decode_reply(&encode_reply(&list)).unwrap(), list);
        let mut empty = Reply::new(3, result::OK);
        empty.sources = Some(Vec::new());
        assert_eq!(decode_reply(&encode_reply(&empty)).unwrap(), empty);
        let mut failed = Reply::new(4, result::FAILED);
        failed.text = Some("NDI unavailable: no plugin".to_owned());
        assert_eq!(decode_reply(&encode_reply(&failed)).unwrap(), failed);
        // An unknown body tag is refused.
        assert!(decode_reply(&[0, 0, 0, 1, 0, 9]).is_err());
        let mut rt = Reply::new(5, result::OK);
        rt.rt = Some(RtReport {
            policy: crate::rtmon::Policy::Rtkit,
            required: true,
            state: crate::rtmon::State::Incomplete,
            threads: vec![crate::rtmon::ThreadReport {
                name: "ndir:video".to_owned(),
                tid: 4242,
                want: 19,
                outcome: crate::rtmon::Outcome::Refused,
                detail: "rtkit: refused".to_owned(),
            }],
            xcpu: 1,
            transitions: 2,
        });
        assert_eq!(decode_reply(&encode_reply(&rt)).unwrap(), rt);
        assert_eq!(
            decode_request(&encode_request(6, command::RT_STATUS, None))
                .unwrap()
                .command,
            command::RT_STATUS
        );
        let cm = CountersMsg { run: 5, counters };
        assert_eq!(decode_counters(&encode_counters(&cm)).unwrap(), cm);
    }
}
