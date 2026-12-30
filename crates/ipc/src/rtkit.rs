//! Real-time scheduling through `rtkit` without root (D-074): a minimal,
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
//! `RLIMIT_RTTIME` is at or below its `RTTimeUSecMax` (200 ms): the caller
//! sets that first ([`crate::sys::set_rt_time_limit`]). polkit decides who
//! may ask: on Ubuntu a process of a user with a local session (the user's
//! systemd manager included), not one from an ssh login.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

/// The `RLIMIT_RTTIME` a process sets before asking: `rtkit`'s default
/// `RTTimeUSecMax`.
pub const RT_TIME_LIMIT_US: u64 = 200_000;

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

/// Asks `rtkit` for `SCHED_RR` at `priority` for the calling thread, then
/// reads the thread's policy back (D-074). Lowers the process's
/// `RLIMIT_RTTIME` to [`RT_TIME_LIMIT_US`] first, once per process. `Ok`
/// only when the thread now runs `SCHED_RR` at `priority`. Linux only;
/// elsewhere `ErrorKind::Unsupported`.
pub fn make_current_thread_realtime(priority: u32) -> io::Result<()> {
    limit_rt_time()?;
    let tid = crate::sys::current_thread_id()?;
    make_thread_realtime(u64::from(std::process::id()), tid, priority)?;
    match crate::sys::current_thread_sched()? {
        (2, p) if i64::from(p) == i64::from(priority) => Ok(()),
        (policy, p) => Err(io::Error::other(format!(
            "rtkit answered but the thread runs policy {policy} priority {p}"
        ))),
    }
}

/// [`crate::sys::set_rt_time_limit`] to [`RT_TIME_LIMIT_US`], once per
/// process; every later caller sees the first outcome.
fn limit_rt_time() -> io::Result<()> {
    static LIMIT: OnceLock<Result<(), (io::ErrorKind, String)>> = OnceLock::new();
    LIMIT
        .get_or_init(|| {
            crate::sys::set_rt_time_limit(RT_TIME_LIMIT_US).map_err(|e| (e.kind(), e.to_string()))
        })
        .clone()
        .map_err(|(k, e)| io::Error::new(k, format!("RLIMIT_RTTIME: {e}")))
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
/// `ErrorKind::Unsupported`.
pub fn own_threads() -> io::Result<Vec<Task>> {
    if !cfg!(target_os = "linux") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "thread listing: Linux only",
        ));
    }
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc/self/task")? {
        let e = e?;
        let Some(tid) = e.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        // A thread may end between the listing and the reads: skip it.
        let (Ok(stat), Ok(comm)) = (
            std::fs::read_to_string(e.path().join("stat")),
            std::fs::read_to_string(e.path().join("comm")),
        ) else {
            continue;
        };
        if let Some(policy) = stat_policy(&stat) {
            out.push(Task {
                tid,
                name: comm.trim_end_matches('\n').to_owned(),
                policy,
            });
        }
    }
    Ok(out)
}

/// Field 41 (`policy`) of a `/proc/<pid>/task/<tid>/stat` line. The name
/// (field 2) is in parentheses and may hold spaces and parentheses, so
/// fields are counted from the last `)`.
fn stat_policy(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // `rest` starts at field 3 (state); field 41 is the 39th from there.
    rest.split_ascii_whitespace().nth(38)?.parse().ok()
}

/// What a [`Watcher`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchLog {
    /// `(name, tid, priority)` of every thread `rtkit` made real-time.
    pub marked: Vec<(String, u64, u32)>,
    /// `(name, tid, error)` of every refusal; a refused thread is not asked
    /// again.
    pub refused: Vec<(String, u64, String)>,
}

impl WatchLog {
    /// One line for a report: how many threads by name, and the refusals.
    pub fn summary(&self) -> String {
        let mut names: Vec<(String, u32, usize)> = Vec::new();
        for (n, _, p) in &self.marked {
            match names.iter_mut().find(|(m, q, _)| m == n && q == p) {
                Some(e) => e.2 += 1,
                None => names.push((n.clone(), *p, 1)),
            }
        }
        let marked: Vec<String> = names
            .iter()
            .map(|(n, p, c)| format!("{n} x{c} at {p}"))
            .collect();
        let mut s = format!(
            "{} marked ({})",
            self.marked.len(),
            if marked.is_empty() {
                "none".to_owned()
            } else {
                marked.join(", ")
            }
        );
        if let Some((n, _, e)) = self.refused.last() {
            s.push_str(&format!("; {} refused, last {n}: {e}", self.refused.len()));
        }
        s
    }
}

/// A non-real-time thread that, every `every`, asks `rtkit` for `SCHED_RR`
/// for each `SCHED_OTHER` thread of this process that `pick` gives a
/// priority (D-075). It is how threads the process does not create itself
/// (a GStreamer plugin's receive thread, a GPU driver's submission thread)
/// get the live path's scheduling, also when they are made again later (a
/// reconnect). Each thread is asked at most once.
pub struct Watcher {
    stop: Option<std::sync::mpsc::Sender<()>>,
    handle: Option<std::thread::JoinHandle<WatchLog>>,
}

/// The pick function of a [`Watcher`]: a thread's name to its priority.
pub type Pick = Box<dyn Fn(&str) -> Option<u32> + Send>;

impl Watcher {
    /// Starts the watcher thread, named `name`; its first pass runs at once.
    pub fn start(name: &str, pick: Pick, every: Duration) -> io::Result<Watcher> {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let mut log = WatchLog::default();
                let mut asked: Vec<u64> = Vec::new();
                let pid = u64::from(std::process::id());
                loop {
                    if let Ok(tasks) = own_threads() {
                        for t in tasks {
                            if t.policy != 0 || asked.contains(&t.tid) {
                                continue;
                            }
                            let Some(p) = pick(&t.name) else { continue };
                            asked.push(t.tid);
                            match limit_rt_time().and_then(|()| make_thread_realtime(pid, t.tid, p))
                            {
                                Ok(()) => log.marked.push((t.name, t.tid, p)),
                                Err(e) => log.refused.push((t.name, t.tid, e.to_string())),
                            }
                        }
                    }
                    match rx.recv_timeout(every) {
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        _ => return log,
                    }
                }
            })?;
        Ok(Watcher {
            stop: Some(tx),
            handle: Some(handle),
        })
    }

    /// Stops the watcher and returns what it did.
    pub fn stop(mut self) -> WatchLog {
        self.finish()
    }

    fn finish(&mut self) -> WatchLog {
        drop(self.stop.take());
        self.handle
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.finish();
    }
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
    fn stat_policy_counts_from_the_last_paren() {
        // A real line shape: the name holds a space and a ')'.
        let mut f: Vec<String> = (3..=52).map(|i| i.to_string()).collect();
        f[41 - 3] = "2".into();
        let line = format!("1234 (ndi r) x) {}\n", f.join(" "));
        assert_eq!(stat_policy(&line), Some(2));
        assert_eq!(stat_policy("1 (x) S 1 2"), None);
        assert_eq!(stat_policy("no paren"), None);
    }

    #[test]
    fn watch_log_summary() {
        let mut l = WatchLog::default();
        assert_eq!(l.summary(), "0 marked (none)");
        l.marked.push(("ndir:video".into(), 1, 19));
        l.marked.push(("ndir:video".into(), 2, 19));
        l.marked.push(("ndisrc:src".into(), 3, 19));
        l.refused
            .push(("[vkps] Update".into(), 4, "rtkit: denied".into()));
        assert_eq!(
            l.summary(),
            "3 marked (ndir:video x2 at 19, ndisrc:src x1 at 19); 1 refused, last [vkps] Update: rtkit: denied"
        );
    }

    /// The watcher lists this process's threads, asks for none when `pick`
    /// picks none, and stops when told (on any host).
    #[test]
    fn watcher_picks_nothing_and_stops() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let s2 = std::sync::Arc::clone(&seen);
        let w = Watcher::start(
            "notele-rtw-test",
            Box::new(move |n| {
                s2.lock().unwrap().push(n.to_owned());
                None
            }),
            Duration::from_millis(20),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(60));
        let log = w.stop();
        assert_eq!(log, WatchLog::default());
        if cfg!(target_os = "linux") {
            let seen = seen.lock().unwrap();
            assert!(seen.iter().any(|n| n == "notele-rtw-test"), "{seen:?}");
            let me = own_threads().unwrap();
            assert!(me.iter().all(|t| t.tid > 0), "{me:?}");
        } else {
            assert_eq!(
                own_threads().unwrap_err().kind(),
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
