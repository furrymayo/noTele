//! Real-time scheduling through `rtkit` without root (D-075): a minimal,
//! blocking D-Bus client for exactly the calls the live path needs,
//! `org.freedesktop.RealtimeKit1.MakeThreadRealtimeWithPID` and
//! `MakeThreadHighPriorityWithPID`, on the system bus.
//!
//! Why not a D-Bus crate: two method calls with fixed signatures, made once
//! per thread at start-up, do not justify a new dependency tree in the
//! program path. Why not `busctl`: a child process and its text output
//! between the video core and its scheduling.
//!
//! What it speaks (D-Bus specification, "Message Protocol"): the `EXTERNAL`
//! login with the effective uid, `Hello`, then one method call whose reply
//! (a method return or an error with the call's serial) it waits for,
//! skipping any signal the bus sends in between. Little-endian out; either
//! byte order in. Every read and write has a 2 s timeout, so a dead bus
//! costs a thread at most a few seconds at start-up, never a hang.
//!
//! `rtkit` grants at most its `MaxRealtimePriority` (20 on Ubuntu) as
//! `SCHED_RR | SCHED_RESET_ON_FORK`, and only to a process whose
//! `RLIMIT_RTTIME` hard limit is at or below its `RTTimeUSecMax` (200 ms):
//! rtkit reads the hard value of `Max realtime timeout` in
//! `/proc/<pid>/limits` (upstream `rtkit-daemon.c`,
//! `verify_process_rttime`), not the soft one. The caller sets soft
//! [`RT_TIME_SOFT_US`] and hard [`RT_TIME_HARD_US`] before every request
//! ([`crate::sys::ensure_rt_time_limit`]). polkit decides who may ask: on
//! Ubuntu a process of a user with a local session (the user's systemd
//! manager included), not one from an ssh login.
//!
//! Which threads ask, and how the outcome is watched afterwards, is
//! [`crate::rtmon`]'s.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The soft `RLIMIT_RTTIME` (D-075): a real-time thread that runs this
/// long without blocking gets `SIGXCPU`, which the process logs
/// ([`crate::sys::install_xcpu_handler`]).
pub const RT_TIME_SOFT_US: u64 = 100_000;
/// The hard `RLIMIT_RTTIME` (D-075): `SIGKILL` at this much CPU without
/// blocking. `rtkit`'s default `RTTimeUSecMax`, the most it accepts.
pub const RT_TIME_HARD_US: u64 = 200_000;

const SYSTEM_BUS: &str = "/run/dbus/system_bus_socket";
const TIMEOUT: Duration = Duration::from_secs(2);
const RTKIT_NAME: &str = "org.freedesktop.RealtimeKit1";
const RTKIT_PATH: &str = "/org/freedesktop/RealtimeKit1";
const MAX_HEADER_FIELDS: usize = 64 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const MAX_SKIPPED: usize = 32;

const METHOD_CALL: u8 = 1;
const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;

const F_PATH: u8 = 1;
const F_INTERFACE: u8 = 2;
const F_MEMBER: u8 = 3;
const F_ERROR_NAME: u8 = 4;
const F_REPLY_SERIAL: u8 = 5;
const F_DESTINATION: u8 = 6;
const F_SIGNATURE: u8 = 8;

/// Asks `rtkit` for `SCHED_RR` at `priority` for thread `tid` of process
/// `pid`. `PermissionDenied` with `rtkit`'s error name and text when it
/// refuses, `NotFound` when nothing answers on the system bus.
pub fn make_thread_realtime(pid: u64, tid: u64, priority: u32) -> io::Result<()> {
    let mut body = Enc::default();
    body.u64(pid);
    body.u64(tid);
    body.u32(priority);
    rtkit_call("MakeThreadRealtimeWithPID", "ttu", &body.0)
}

/// Asks `rtkit` for nice level `nice` (down to its `MinNiceLevel`, -15 on
/// Ubuntu) for thread `tid` of process `pid`. Errors as
/// [`make_thread_realtime`].
pub fn make_thread_high_priority(pid: u64, tid: u64, nice: i32) -> io::Result<()> {
    let mut body = Enc::default();
    body.u64(pid);
    body.u64(tid);
    body.i32(nice);
    rtkit_call("MakeThreadHighPriorityWithPID", "tti", &body.0)
}

/// [`crate::sys::ensure_rt_time_limit`] at [`RT_TIME_SOFT_US`] and
/// [`RT_TIME_HARD_US`]; the error names the limit.
pub fn ensure_rt_time() -> io::Result<bool> {
    crate::sys::ensure_rt_time_limit(RT_TIME_SOFT_US, RT_TIME_HARD_US)
        .map_err(|e| io::Error::new(e.kind(), format!("RLIMIT_RTTIME: {e}")))
}

/// Asks `rtkit` for `SCHED_RR` at `priority` for thread `tid` of this
/// process, with the `RLIMIT_RTTIME` ensured first.
pub fn request_realtime(tid: u64, priority: u32) -> io::Result<()> {
    ensure_rt_time()?;
    make_thread_realtime(u64::from(std::process::id()), tid, priority)
}

/// Asks `rtkit` for `SCHED_RR` at `priority` for the calling thread, then
/// reads the thread's policy back (D-075). Ensures the process's
/// `RLIMIT_RTTIME` first. `Ok` only when the thread now runs `SCHED_RR` at
/// `priority`. Linux only; elsewhere `ErrorKind::Unsupported`.
pub fn make_current_thread_realtime(priority: u32) -> io::Result<()> {
    let tid = crate::sys::current_thread_id()?;
    request_realtime(tid, priority)?;
    match crate::sys::current_thread_sched()? {
        (2, p) if i64::from(p) == i64::from(priority) => Ok(()),
        (policy, p) => Err(io::Error::other(format!(
            "rtkit answered but the thread runs policy {policy} priority {p}"
        ))),
    }
}

/// One thread of this process as `/proc/self/task` shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub tid: u64,
    /// `comm`: at most 15 bytes of the thread's name.
    pub name: String,
    /// The scheduling policy number (`stat` field 41): 0 `SCHED_OTHER`.
    pub policy: u32,
}

/// The threads of this process. Linux only (`/proc`); elsewhere
/// `ErrorKind::Unsupported`. An error when any thread's entry cannot be
/// read for a reason other than its end ([`threads_in`]).
pub fn own_threads() -> io::Result<Vec<Task>> {
    if !cfg!(target_os = "linux") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "thread listing: Linux only",
        ));
    }
    threads_in(Path::new("/proc/self/task"))
}

/// `ESRCH`, the same number on Linux and macOS: `/proc` answers it to a
/// read of a thread's file that was opened before the thread ended.
const ESRCH: i32 = 3;

/// The error says the thread is gone: `NotFound` (its `/proc` entry is
/// removed) or `ESRCH` (it ended between the open and the read). Nothing
/// else is taken as a thread's end (D-075, PR #59 re-review F1, card
/// t_d2559bbd): an unreadable `/proc` (`EMFILE`, `EACCES`, `EIO`...) says
/// nothing about the thread.
pub fn thread_gone(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(ESRCH)
}

/// The threads listed under `dir` (a `/proc/<pid>/task`). A thread whose
/// `stat` or `comm` is gone ([`thread_gone`]) ended between the listing and
/// the reads and is left out; any other failure to read the directory or
/// one thread's `stat` or `comm`, or a `stat` line that does not parse,
/// fails the whole listing: a listing that could not be read is never an
/// empty or a partial one (F1).
fn threads_in(dir: &Path) -> io::Result<Vec<Task>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let Some(tid) = e.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let read = |file: &str| match std::fs::read_to_string(e.path().join(file)) {
            Ok(s) => Ok(Some(s)),
            Err(x) if thread_gone(&x) => Ok(None),
            Err(x) => Err(io::Error::new(
                x.kind(),
                format!("thread {tid} {file}: {x}"),
            )),
        };
        let Some(stat) = read("stat")? else { continue };
        let Some(comm) = read("comm")? else { continue };
        let Some((policy, _)) = stat_sched(&stat) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("thread {tid} stat: a line that does not parse"),
            ));
        };
        out.push(Task {
            tid,
            name: comm.trim_end_matches('\n').to_owned(),
            policy,
        });
    }
    Ok(out)
}

/// Thread `tid` of this process's policy and real-time priority, read from
/// `/proc/self/task/<tid>/stat` (D-075's read-back). `NotFound` when the
/// thread is gone. Linux only; elsewhere `ErrorKind::Unsupported`.
pub fn thread_sched(tid: u64) -> io::Result<(u32, u32)> {
    if !cfg!(target_os = "linux") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "thread scheduling read-back: Linux only",
        ));
    }
    let stat = std::fs::read_to_string(format!("/proc/self/task/{tid}/stat"))?;
    stat_sched(&stat).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad stat line"))
}

/// Fields 41 (`policy`) and 40 (`rt_priority`) of a
/// `/proc/<pid>/task/<tid>/stat` line, as `(policy, rt_priority)`. The name
/// (field 2) is in parentheses and may hold spaces and parentheses, so
/// fields are counted from the last `)`.
fn stat_sched(stat: &str) -> Option<(u32, u32)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // `rest` starts at field 3 (state); field 40 is the 38th from there.
    let mut it = rest.split_ascii_whitespace().skip(37);
    let prio = it.next()?.parse().ok()?;
    let policy: u32 = it.next()?.parse().ok()?;
    // The kernel prints the policy without `SCHED_RESET_ON_FORK`; masked
    // anyway, so the comparison is about the policy alone.
    Some((policy & !0x4000_0000, prio))
}

fn rtkit_call(member: &str, sig: &str, body: &[u8]) -> io::Result<()> {
    let path = system_bus_path();
    let s = UnixStream::connect(&path).map_err(|e| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("rtkit: no system bus at {}: {e}", path.display()),
        )
    })?;
    s.set_read_timeout(Some(TIMEOUT))?;
    s.set_write_timeout(Some(TIMEOUT))?;
    let mut bus = Bus::login(s, crate::sys::effective_uid())?;
    bus.call(RTKIT_NAME, RTKIT_PATH, RTKIT_NAME, member, sig, body)
}

/// The system bus socket: the first `unix:path=` of
/// `DBUS_SYSTEM_BUS_ADDRESS`, else `/run/dbus/system_bus_socket`.
pub fn system_bus_path() -> PathBuf {
    std::env::var("DBUS_SYSTEM_BUS_ADDRESS")
        .ok()
        .and_then(|a| bus_path_from_address(&a))
        .unwrap_or_else(|| PathBuf::from(SYSTEM_BUS))
}

fn bus_path_from_address(addr: &str) -> Option<PathBuf> {
    addr.split(';').find_map(|t| {
        let kv = t.strip_prefix("unix:")?;
        kv.split(',')
            .find_map(|p| p.strip_prefix("path="))
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    })
}

/// One logged-in bus connection.
struct Bus<S> {
    s: S,
    serial: u32,
}

impl<S: Read + Write> Bus<S> {
    /// `EXTERNAL` login, `BEGIN`, then `Hello`.
    fn login(mut s: S, uid: u32) -> io::Result<Bus<S>> {
        let hex: String = uid
            .to_string()
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect();
        s.write_all(b"\0")?;
        s.write_all(format!("AUTH EXTERNAL {hex}\r\n").as_bytes())?;
        s.flush()?;
        let line = read_line(&mut s)?;
        if !line.starts_with("OK ") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("rtkit: the system bus refused the login: {line}"),
            ));
        }
        s.write_all(b"BEGIN\r\n")?;
        let mut bus = Bus { s, serial: 0 };
        bus.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            "",
            &[],
        )?;
        Ok(bus)
    }

    fn call(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        sig: &str,
        body: &[u8],
    ) -> io::Result<()> {
        self.serial = self.serial.wrapping_add(1).max(1);
        let serial = self.serial;
        let msg = encode(
            METHOD_CALL,
            serial,
            &[
                (F_PATH, Field::Path(path)),
                (F_INTERFACE, Field::Str(iface)),
                (F_MEMBER, Field::Str(member)),
                (F_DESTINATION, Field::Str(dest)),
                (F_SIGNATURE, Field::Sig(sig)),
            ],
            body,
        );
        self.s.write_all(&msg)?;
        self.s.flush()?;
        for _ in 0..MAX_SKIPPED {
            let m = decode(&mut self.s)?;
            if m.reply_serial != Some(serial) {
                continue; // a signal (NameAcquired) or someone else's reply
            }
            return match m.kind {
                METHOD_RETURN => Ok(()),
                ERROR => {
                    let name = m.error_name.unwrap_or_else(|| "(no error name)".into());
                    let text = m.error_text.unwrap_or_default();
                    let kind = if name == "org.freedesktop.DBus.Error.ServiceUnknown" {
                        io::ErrorKind::NotFound
                    } else {
                        io::ErrorKind::PermissionDenied
                    };
                    Err(io::Error::new(
                        kind,
                        format!("rtkit: {member}: {name}: {text}"),
                    ))
                }
                k => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("rtkit: message type {k} in reply to {member}"),
                )),
            };
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("rtkit: no reply to {member} within {MAX_SKIPPED} messages"),
        ))
    }
}

/// A `\r\n`-terminated login line, at most 512 bytes, read a byte at a time
/// (nothing after it may be consumed).
fn read_line<S: Read>(s: &mut S) -> io::Result<String> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    while line.len() < 512 {
        s.read_exact(&mut b)?;
        if b[0] == b'\n' && line.last() == Some(&b'\r') {
            line.pop();
            return Ok(String::from_utf8_lossy(&line).into_owned());
        }
        line.push(b[0]);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "rtkit: login line longer than 512 bytes",
    ))
}

// ---- marshalling ------------------------------------------------------------

#[derive(Default)]
struct Enc(Vec<u8>);

impl Enc {
    fn pad(&mut self, a: usize) {
        while !self.0.len().is_multiple_of(a) {
            self.0.push(0);
        }
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.pad(4);
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.pad(4);
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.pad(8);
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn string(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
    }
    fn signature(&mut self, s: &str) {
        self.u8(s.len() as u8);
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
    }
}

enum Field<'a> {
    Str(&'a str),
    Path(&'a str),
    Sig(&'a str),
    /// A reply serial: only the tests' fake bus sends one.
    #[cfg_attr(not(test), expect(dead_code))]
    U32(u32),
}

/// One whole message: the fixed header, the header fields, padding to 8,
/// the body (already marshalled from offset 0, which is 8-aligned).
fn encode(kind: u8, serial: u32, fields: &[(u8, Field<'_>)], body: &[u8]) -> Vec<u8> {
    let mut e = Enc::default();
    e.0.extend_from_slice(&[b'l', kind, 0, 1]);
    e.u32(body.len() as u32);
    e.u32(serial);
    e.u32(0); // header-field array length, patched below
    let start = e.0.len(); // 16: already 8-aligned
    for (code, f) in fields {
        if let Field::Sig(s) = f
            && s.is_empty()
        {
            continue; // no body, no signature field
        }
        e.pad(8);
        e.u8(*code);
        match f {
            Field::Str(s) => {
                e.signature("s");
                e.string(s);
            }
            Field::Path(s) => {
                e.signature("o");
                e.string(s);
            }
            Field::Sig(s) => {
                e.signature("g");
                e.signature(s);
            }
            Field::U32(v) => {
                e.signature("u");
                e.u32(*v);
            }
        }
    }
    let len = (e.0.len() - start) as u32;
    e.0[12..16].copy_from_slice(&len.to_le_bytes());
    e.pad(8);
    e.0.extend_from_slice(body);
    e.0
}

#[derive(Debug, Default)]
struct Decoded {
    kind: u8,
    /// Read by the tests' fake bus, which replies to it.
    #[cfg_attr(not(test), expect(dead_code))]
    serial: u32,
    reply_serial: Option<u32>,
    member: Option<String>,
    error_name: Option<String>,
    error_text: Option<String>,
    signature: String,
    body: Vec<u8>,
}

struct Dec<'a> {
    b: &'a [u8],
    pos: usize,
    /// Offset of `b[0]` in the message, for alignment.
    base: usize,
    big: bool,
}

fn bad(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("rtkit: bad D-Bus message: {what}"),
    )
}

impl Dec<'_> {
    fn align(&mut self, a: usize) -> io::Result<()> {
        while !(self.base + self.pos).is_multiple_of(a) {
            self.take(1)?;
        }
        Ok(())
    }
    fn take(&mut self, n: usize) -> io::Result<&[u8]> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(|| bad("truncated"))?;
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> io::Result<u32> {
        self.align(4)?;
        let big = self.big;
        let w: [u8; 4] = self.take(4)?.try_into().map_err(|_| bad("u32"))?;
        Ok(if big {
            u32::from_be_bytes(w)
        } else {
            u32::from_le_bytes(w)
        })
    }
    fn string(&mut self) -> io::Result<String> {
        let n = self.u32()? as usize;
        let s = String::from_utf8_lossy(self.take(n)?).into_owned();
        self.take(1)?;
        Ok(s)
    }
    fn signature(&mut self) -> io::Result<String> {
        let n = self.u8()? as usize;
        let s = String::from_utf8_lossy(self.take(n)?).into_owned();
        self.take(1)?;
        Ok(s)
    }
}

/// Reads one message from `s`.
fn decode<S: Read>(s: &mut S) -> io::Result<Decoded> {
    let mut fixed = [0u8; 16];
    s.read_exact(&mut fixed)?;
    let big = match fixed[0] {
        b'l' => false,
        b'B' => true,
        _ => return Err(bad("byte order")),
    };
    let word = |i: usize| {
        let w = [fixed[i], fixed[i + 1], fixed[i + 2], fixed[i + 3]];
        if big {
            u32::from_be_bytes(w)
        } else {
            u32::from_le_bytes(w)
        }
    };
    let body_len = word(4) as usize;
    let fields_len = word(12) as usize;
    if fields_len > MAX_HEADER_FIELDS || body_len > MAX_BODY {
        return Err(bad("too long"));
    }
    let padded = (16 + fields_len).next_multiple_of(8) - 16;
    let mut rest = vec![0u8; padded + body_len];
    s.read_exact(&mut rest)?;
    let mut m = Decoded {
        kind: fixed[1],
        serial: word(8),
        ..Decoded::default()
    };
    let mut d = Dec {
        b: &rest[..fields_len],
        pos: 0,
        base: 16,
        big,
    };
    while d.pos < fields_len {
        d.align(8)?;
        let code = d.u8()?;
        let sig = d.signature()?;
        match sig.as_str() {
            "u" => {
                let v = d.u32()?;
                if code == F_REPLY_SERIAL {
                    m.reply_serial = Some(v);
                }
            }
            "s" | "o" => {
                let v = d.string()?;
                match code {
                    F_MEMBER => m.member = Some(v),
                    F_ERROR_NAME => m.error_name = Some(v),
                    _ => {}
                }
            }
            "g" => {
                let v = d.signature()?;
                if code == F_SIGNATURE {
                    m.signature = v;
                }
            }
            other => return Err(bad(&format!("header field type {other}"))),
        }
    }
    m.body = rest[padded..].to_vec();
    if m.kind == ERROR && m.signature.starts_with('s') {
        let mut b = Dec {
            b: &m.body,
            pos: 0,
            base: 0,
            big,
        };
        m.error_text = b.string().ok();
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn reply(kind: u8, serial: u32, to: u32, error: Option<(&str, &str)>) -> Vec<u8> {
        match error {
            None => encode(kind, serial, &[(F_REPLY_SERIAL, Field::U32(to))], &[]),
            Some((name, text)) => {
                let mut b = Enc::default();
                b.string(text);
                encode(
                    kind,
                    serial,
                    &[
                        (F_ERROR_NAME, Field::Str(name)),
                        (F_REPLY_SERIAL, Field::U32(to)),
                        (F_SIGNATURE, Field::Sig("s")),
                    ],
                    &b.0,
                )
            }
        }
    }

    #[test]
    fn stat_sched_counts_from_the_last_paren() {
        // A real line shape: the name holds a space and a ')'.
        let mut f: Vec<String> = (3..=52).map(|i| i.to_string()).collect();
        f[40 - 3] = "19".into();
        f[41 - 3] = "2".into();
        let line = format!("1234 (ndi r) x) {}\n", f.join(" "));
        assert_eq!(stat_sched(&line), Some((2, 19)));
        assert_eq!(stat_sched("1 (x) S 1 2"), None);
        assert_eq!(stat_sched("no paren"), None);
    }

    /// A `stat` line with `policy` and `rt_priority` in fields 41 and 40.
    fn stat_line(tid: u64, name: &str, policy: u32, prio: u32) -> String {
        let mut f: Vec<String> = (3..=52).map(|i| i.to_string()).collect();
        f[40 - 3] = prio.to_string();
        f[41 - 3] = policy.to_string();
        format!("{tid} ({name}) {}\n", f.join(" "))
    }

    /// A scratch `task` directory: `(tid, stat, comm)`, `None` = no file.
    fn task_dir(tag: &str, threads: &[(u64, Option<String>, Option<&str>)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ntrt-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (tid, stat, comm) in threads {
            let t = dir.join(tid.to_string());
            std::fs::create_dir_all(&t).unwrap();
            if let Some(s) = stat {
                std::fs::write(t.join("stat"), s).unwrap();
            }
            if let Some(c) = comm {
                std::fs::write(t.join("comm"), format!("{c}\n")).unwrap();
            }
        }
        dir
    }

    /// F1 positive control: a thread whose files are gone (it ended
    /// between the listing and the reads) is left out, the others listed.
    #[test]
    fn a_thread_gone_between_listing_and_read_is_left_out() {
        let dir = task_dir(
            "gone",
            &[
                (
                    10,
                    Some(stat_line(10, "ndir:video", 2, 19)),
                    Some("ndir:video"),
                ),
                (11, None, None),
                (12, Some(stat_line(12, "ndir:conn", 0, 0)), None),
            ],
        );
        std::fs::create_dir_all(dir.join("not-a-tid")).unwrap();
        let got = threads_in(&dir).unwrap();
        assert_eq!(
            got,
            vec![Task {
                tid: 10,
                name: "ndir:video".into(),
                policy: 2,
            }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F1: a thread's `comm` or `stat` that cannot be read (here a
    /// directory: `EISDIR`), or a `stat` line that does not parse, fails
    /// the whole listing; it is never a listing without that thread.
    #[test]
    fn an_unreadable_thread_entry_fails_the_listing() {
        for (tag, stat_ok, want) in [
            ("comm", true, "thread 21 comm"),
            ("stat", false, "thread 21 stat"),
        ] {
            let dir = task_dir(
                tag,
                &[(
                    20,
                    Some(stat_line(20, "ndir:video", 0, 0)),
                    Some("ndir:video"),
                )],
            );
            let t = dir.join("21");
            std::fs::create_dir_all(&t).unwrap();
            if stat_ok {
                std::fs::write(t.join("stat"), stat_line(21, "ndir:conn", 0, 0)).unwrap();
                std::fs::create_dir_all(t.join("comm")).unwrap();
            } else {
                std::fs::create_dir_all(t.join("stat")).unwrap();
                std::fs::write(t.join("comm"), "ndir:conn\n").unwrap();
            }
            let e = threads_in(&dir).unwrap_err();
            assert!(!thread_gone(&e), "{e}");
            assert!(e.to_string().starts_with(want), "{e}");
            let _ = std::fs::remove_dir_all(&dir);
        }
        let dir = task_dir(
            "parse",
            &[(30, Some("30 (x) S 1 2\n".into()), Some("ndir:video"))],
        );
        let e = threads_in(&dir).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");
        let _ = std::fs::remove_dir_all(&dir);
        // The directory itself cannot be read.
        let e = threads_in(&std::env::temp_dir().join("ntrt-no-such-dir")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    /// Only `NotFound` and `ESRCH` say a thread is gone.
    #[test]
    fn only_not_found_and_esrch_are_a_thread_gone() {
        assert!(thread_gone(&io::Error::from(io::ErrorKind::NotFound)));
        assert!(thread_gone(&io::Error::from_raw_os_error(2)));
        assert!(thread_gone(&io::Error::from_raw_os_error(ESRCH)));
        for errno in [24, 23, 13, 5, 12, 1] {
            assert!(
                !thread_gone(&io::Error::from_raw_os_error(errno)),
                "errno {errno}"
            );
        }
        assert!(!thread_gone(&io::Error::other("bad stat line")));
    }

    #[test]
    fn own_threads_and_read_back() {
        if cfg!(target_os = "linux") {
            let me = own_threads().unwrap();
            assert!(me.iter().all(|t| t.tid > 0), "{me:?}");
            let tid = crate::sys::current_thread_id().unwrap();
            assert_eq!(thread_sched(tid).unwrap(), (0, 0));
            assert_eq!(
                thread_sched(u64::from(u32::MAX)).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        } else {
            assert_eq!(
                own_threads().unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
            assert_eq!(
                thread_sched(1).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
        }
    }

    #[test]
    fn bus_address_parsing() {
        assert_eq!(
            bus_path_from_address("unix:path=/var/run/dbus/system_bus_socket"),
            Some(PathBuf::from("/var/run/dbus/system_bus_socket"))
        );
        assert_eq!(
            bus_path_from_address("tcp:host=x,port=1;unix:guid=ab,path=/a/b"),
            Some(PathBuf::from("/a/b"))
        );
        assert_eq!(bus_path_from_address("unix:abstract=/x"), None);
        assert_eq!(bus_path_from_address("unix:path="), None);
    }

    #[test]
    fn encode_decode_round_trip() {
        let mut body = Enc::default();
        body.u64(7);
        body.u64(9);
        body.u32(20);
        let msg = encode(
            METHOD_CALL,
            3,
            &[
                (F_PATH, Field::Path(RTKIT_PATH)),
                (F_MEMBER, Field::Str("MakeThreadRealtimeWithPID")),
                (F_SIGNATURE, Field::Sig("ttu")),
            ],
            &body.0,
        );
        let fields_len = u32::from_le_bytes(msg[12..16].try_into().unwrap()) as usize;
        let body_at = (16 + fields_len).next_multiple_of(8);
        assert_eq!(msg.len(), body_at + 20);
        assert_eq!(&msg[body_at..body_at + 8], &7u64.to_le_bytes());
        let m = decode(&mut &msg[..]).unwrap();
        assert_eq!((m.kind, m.serial), (METHOD_CALL, 3));
        assert_eq!(m.member.as_deref(), Some("MakeThreadRealtimeWithPID"));
        assert_eq!(m.signature, "ttu");
        assert_eq!(m.body, body.0);
        assert_eq!(m.reply_serial, None);
    }

    #[test]
    fn decode_rejects_garbage() {
        let mut junk = [0u8; 16];
        junk[0] = b'x';
        assert_eq!(
            decode(&mut &junk[..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut long = encode(METHOD_RETURN, 1, &[], &[]);
        long[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            decode(&mut &long[..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let short = encode(METHOD_RETURN, 1, &[(F_REPLY_SERIAL, Field::U32(1))], &[]);
        assert!(decode(&mut &short[..short.len() - 3]).is_err());
    }

    /// The whole exchange against a fake bus: login, Hello (answered after a
    /// signal), the rtkit call (answered with an error), then a second call
    /// answered with a return.
    #[test]
    fn login_hello_and_call_against_a_fake_bus() {
        let (client, mut server) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        server.set_read_timeout(Some(TIMEOUT)).unwrap();
        let srv = thread::spawn(move || {
            let mut nul = [0u8; 1];
            server.read_exact(&mut nul).unwrap();
            assert_eq!(nul, [0]);
            let auth = read_line(&mut server).unwrap();
            server.write_all(b"OK 0123456789abcdef\r\n").unwrap();
            assert_eq!(read_line(&mut server).unwrap(), "BEGIN");
            let hello = decode(&mut server).unwrap();
            assert_eq!(hello.member.as_deref(), Some("Hello"));
            let signal = encode(4, 1, &[(F_MEMBER, Field::Str("NameAcquired"))], &[]);
            server.write_all(&signal).unwrap();
            server
                .write_all(&reply(METHOD_RETURN, 2, hello.serial, None))
                .unwrap();
            let call = decode(&mut server).unwrap();
            let deny = reply(
                ERROR,
                3,
                call.serial,
                Some((
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "Operation not permitted",
                )),
            );
            server.write_all(&deny).unwrap();
            let again = decode(&mut server).unwrap();
            server
                .write_all(&reply(METHOD_RETURN, 4, again.serial, None))
                .unwrap();
            (auth, call, again)
        });
        let mut bus = Bus::login(client, 1000).unwrap();
        let mut body = Enc::default();
        body.u64(11);
        body.u64(12);
        body.u32(20);
        let e = bus
            .call(
                RTKIT_NAME,
                RTKIT_PATH,
                RTKIT_NAME,
                "MakeThreadRealtimeWithPID",
                "ttu",
                &body.0,
            )
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            e.to_string()
                .contains("AccessDenied: Operation not permitted"),
            "{e}"
        );
        bus.call(
            RTKIT_NAME,
            RTKIT_PATH,
            RTKIT_NAME,
            "MakeThreadRealtimeWithPID",
            "ttu",
            &body.0,
        )
        .unwrap();
        let (auth, call, again) = srv.join().unwrap();
        // "1000" in hex ASCII.
        assert_eq!(auth, "AUTH EXTERNAL 31303030");
        assert_eq!(call.member.as_deref(), Some("MakeThreadRealtimeWithPID"));
        assert_eq!(call.signature, "ttu");
        assert_eq!(call.body, body.0);
        assert!(again.serial > call.serial);
    }

    #[test]
    fn a_refused_login_is_permission_denied() {
        let (client, mut server) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        let srv = thread::spawn(move || {
            let mut buf = [0u8; 64];
            let _ = server.read(&mut buf).unwrap();
            server.write_all(b"REJECTED EXTERNAL\r\n").unwrap();
        });
        let e = Bus::login(client, 1000).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(e.to_string().contains("REJECTED"), "{e}");
        srv.join().unwrap();
    }
}
