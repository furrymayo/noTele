//! The only `unsafe` code in `notele-ipc` (docs/SPEC.md §16, D-033): POSIX
//! shared memory (`shm_open`, `ftruncate`, `mmap`, `munmap`, `shm_unlink`),
//! raw byte copies into and out of a mapping, atomic views of 8-byte words in
//! it, `clock_gettime(CLOCK_MONOTONIC)`, and the real-time thread setup the
//! video core applies to its capture, mix and output threads (D-035:
//! [`set_thread_fifo`], [`pin_thread`], [`lock_memory`]).
//!
//! Everything here is wrapped in a safe, bounds-checked interface. No Rust
//! reference to mapped bytes ever leaves this module: callers copy in and out
//! with [`Mapping::read`] and [`Mapping::write`], and see the sequence words
//! through [`Mapping::atomic`]. Another process may write the same bytes at
//! any time; the rings detect that with their sequence locks (§13.1, §13.2)
//! and discard what they copied, so a racing copy is never used.
#![deny(clippy::undocumented_unsafe_blocks)]

use crate::Error;
use notele_core::time::MonoNs;
use std::ffi::CString;
use std::io;
use std::ptr::NonNull;
use std::sync::atomic::AtomicU64;

/// Longest shared-memory object name accepted, including the leading `/`.
/// macOS limits names to 31 bytes (`PSHMNAMLEN`); Linux allows 255. The
/// tighter limit is applied everywhere so a name that works on one host works
/// on the other.
pub const MAX_SHM_NAME_LEN: usize = 30;

/// Reads `CLOCK_MONOTONIC` (SPEC §5.1). Every process reads the same clock, so
/// times written into shared memory by one process compare with another's.
pub fn now() -> MonoNs {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable `timespec` that outlives the call;
    // `CLOCK_MONOTONIC` is a valid clock id on Linux and macOS.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc != 0 {
        // POSIX: fails only for an invalid clock id or pointer, neither of
        // which can happen here. Report the epoch rather than panic.
        return MonoNs(0);
    }
    let secs = u64::try_from(ts.tv_sec).unwrap_or(0);
    let nanos = u64::try_from(ts.tv_nsec).unwrap_or(0);
    MonoNs(secs.saturating_mul(1_000_000_000).saturating_add(nanos))
}

/// Waits up to `timeout` for `fd` to become readable (or hung up), with
/// `poll(2)`. Returns `Ok(true)` when it is, `Ok(false)` on timeout. The
/// descriptor's blocking mode is untouched. For non-real-time clients only
/// (card M5-10: the control process waiting for a video-core reply).
pub fn wait_readable(fd: std::os::fd::RawFd, timeout: std::time::Duration) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    loop {
        // SAFETY: `pfd` is one valid, writable `pollfd` and the count is 1;
        // `poll` writes only `revents`. The descriptor is owned by the caller's
        // open socket for the duration of the call.
        let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        // Readable, or an error/hang-up the following read will report.
        return Ok(rc > 0);
    }
}

#[cfg(not(target_os = "linux"))]
fn unsupported(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("{what} is applied on Linux only"),
    )
}

/// Puts the calling thread under `SCHED_FIFO` at `priority` (1..=99) with
/// `pthread_setschedparam` (SPEC §3.4, D-035). Linux only; elsewhere
/// `ErrorKind::Unsupported`. Without the capability the kernel answers
/// `EPERM`, which comes back as `ErrorKind::PermissionDenied`.
pub fn set_thread_fifo(priority: i32) -> Result<(), io::Error> {
    #[cfg(target_os = "linux")]
    {
        if !(1..=99).contains(&priority) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("SCHED_FIFO priority {priority} is outside 1..=99"),
            ));
        }
        let param = libc::sched_param {
            sched_priority: priority,
        };
        // SAFETY: `pthread_self()` is the calling thread, which is alive;
        // `param` is a valid, initialised `sched_param` that outlives the
        // call and is only read.
        let rc =
            unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) };
        if rc == 0 {
            Ok(())
        } else {
            // pthread functions return the errno value instead of setting it.
            Err(io::Error::from_raw_os_error(rc))
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = priority;
        Err(unsupported("SCHED_FIFO"))
    }
}

/// Pins the calling thread to `cpus` with `sched_setaffinity` (D-035).
/// Linux only; elsewhere `ErrorKind::Unsupported`. An empty list or a CPU
/// index at or above `CPU_SETSIZE` is `ErrorKind::InvalidInput`.
pub fn pin_thread(cpus: &[usize]) -> Result<(), io::Error> {
    #[cfg(target_os = "linux")]
    {
        if cpus.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no CPUs given to pin the thread to",
            ));
        }
        let limit = usize::try_from(libc::CPU_SETSIZE).unwrap_or(0);
        // SAFETY: `cpu_set_t` is a plain bit array; all-zero is the empty set.
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        for &cpu in cpus {
            if cpu >= limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("CPU index {cpu} is at or above CPU_SETSIZE {limit}"),
                ));
            }
            // SAFETY: `cpu < CPU_SETSIZE` (checked above), so `CPU_SET` writes a
            // bit inside `set`, a valid, exclusively borrowed `cpu_set_t`.
            unsafe { libc::CPU_SET(cpu, &mut set) };
        }
        // SAFETY: pid 0 names the calling thread; `set` is a valid
        // `cpu_set_t` of exactly the size passed, read only by the call.
        let rc =
            unsafe { libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cpus;
        Err(unsupported("CPU pinning"))
    }
}

/// Locks every current and future page of the process in memory with
/// `mlockall(MCL_CURRENT | MCL_FUTURE)` (D-035). Linux only; elsewhere
/// `ErrorKind::Unsupported`. Tests never call this.
pub fn lock_memory() -> Result<(), io::Error> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `mlockall` takes flags only and touches no memory of ours.
        let rc = unsafe { libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(unsupported("mlockall"))
    }
}

/// The kernel thread id of the calling thread (`gettid`), the id `rtkit`
/// takes (D-075). Linux only; elsewhere `ErrorKind::Unsupported`.
pub fn current_thread_id() -> Result<u64, io::Error> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `gettid` takes no arguments, touches no memory and cannot fail.
        let tid = unsafe { libc::gettid() };
        u64::try_from(tid).map_err(|_| io::Error::other(format!("gettid returned {tid}")))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(unsupported("gettid"))
    }
}

/// The effective user id of the process (`geteuid`), which a D-Bus
/// `EXTERNAL` login names (D-075).
pub fn effective_uid() -> u32 {
    // SAFETY: `geteuid` takes no arguments, touches no memory and cannot fail.
    unsafe { libc::geteuid() }
}

/// `RLIMIT_RTTIME` of the process, `(soft, hard)` in microseconds (D-075).
/// Linux only; elsewhere `ErrorKind::Unsupported`.
pub fn rt_time_limit() -> Result<(u64, u64), io::Error> {
    #[cfg(target_os = "linux")]
    {
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `lim` is a valid, writable `rlimit` that outlives the call;
        // `RLIMIT_RTTIME` is a valid resource on Linux.
        let rc = unsafe { libc::getrlimit(libc::RLIMIT_RTTIME, &mut lim) };
        if rc == 0 {
            Ok((lim.rlim_cur, lim.rlim_max))
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(unsupported("RLIMIT_RTTIME"))
    }
}

/// What [`ensure_rt_time_limit`] sets, given the limit `(cur, max)` now and
/// the wanted `(soft, hard)`: `None` when it already holds. The hard limit
/// is only ever lowered (raising it needs a privilege); the soft one is
/// re-armed whenever it differs, also above the hard one, where the kernel
/// puts it after a `SIGXCPU` (it adds 1 s to the soft limit each time).
pub fn rt_time_target(cur: u64, max: u64, soft: u64, hard: u64) -> Option<(u64, u64)> {
    let max2 = max.min(hard);
    let cur2 = soft.min(max2);
    (cur != cur2 || max != max2).then_some((cur2, max2))
}

/// Sets `RLIMIT_RTTIME` of the process to `soft` and `hard` microseconds
/// unless it already is, and returns whether it set it (D-075): the CPU
/// time a real-time thread may use without a blocking system call before
/// the kernel sends `SIGXCPU` (soft, then again every second) and
/// `SIGKILL` (hard). Called before every `rtkit` request and on every pass
/// of the RT monitor, because a `SIGXCPU` leaves the soft limit 1 s higher.
/// Linux only; elsewhere `ErrorKind::Unsupported`.
pub fn ensure_rt_time_limit(soft: u64, hard: u64) -> Result<bool, io::Error> {
    let (cur, max) = rt_time_limit()?;
    let Some((cur2, max2)) = rt_time_target(cur, max, soft, hard) else {
        return Ok(false);
    };
    #[cfg(target_os = "linux")]
    {
        // `rlim_t` is `u64` on Linux.
        let lim = libc::rlimit {
            rlim_cur: cur2,
            rlim_max: max2,
        };
        // SAFETY: `lim` is a valid, initialised `rlimit` that outlives the call
        // and is only read; `RLIMIT_RTTIME` is a valid resource on Linux.
        let rc = unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &lim) };
        if rc == 0 {
            Ok(true)
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (cur2, max2);
        Err(unsupported("RLIMIT_RTTIME"))
    }
}

static XCPU_COUNT: AtomicU64 = AtomicU64::new(0);
static XCPU_MSG: std::sync::atomic::AtomicPtr<u8> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
static XCPU_MSG_LEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The `SIGXCPU` handler: async-signal-safe only, one `write(2)` of the
/// fixed message and one atomic increment.
extern "C" fn on_xcpu(_sig: libc::c_int) {
    use std::sync::atomic::Ordering;
    XCPU_COUNT.fetch_add(1, Ordering::Relaxed);
    let p = XCPU_MSG.load(Ordering::Acquire);
    let n = XCPU_MSG_LEN.load(Ordering::Acquire);
    if !p.is_null() && n > 0 {
        // SAFETY: `p` and `n` describe a `&'static [u8]` stored by
        // `install_xcpu_handler` (length stored before the pointer, read
        // after it); `write(2)` is async-signal-safe and only reads it.
        let _ = unsafe { libc::write(2, p.cast::<libc::c_void>(), n) };
    }
}

/// Installs the process's `SIGXCPU` handler (D-075), which writes `msg` to
/// stderr and counts the signal ([`xcpu_count`]). Its default action would
/// end the process with a core dump at the soft `RLIMIT_RTTIME`; the hard
/// limit's `SIGKILL` is the watchdog. Call before the first real-time
/// request; a later call only replaces the message.
pub fn install_xcpu_handler(msg: &'static [u8]) -> Result<(), io::Error> {
    use std::sync::atomic::Ordering;
    XCPU_MSG_LEN.store(msg.len(), Ordering::Release);
    XCPU_MSG.store(msg.as_ptr().cast_mut(), Ordering::Release);
    // SAFETY: an all-zero `sigaction` is a valid value (no handler, empty
    // flags) that is filled in below before use.
    let mut sa: libc::sigaction = unsafe { std::mem::zeroed() };
    sa.sa_sigaction = on_xcpu as extern "C" fn(libc::c_int) as libc::sighandler_t;
    sa.sa_flags = libc::SA_RESTART;
    // SAFETY: `sa.sa_mask` is a valid, writable `sigset_t` inside `sa`.
    unsafe { libc::sigemptyset(&mut sa.sa_mask) };
    // SAFETY: `sa` is a valid `sigaction` that outlives the call; the old
    // action is not asked for (null); `SIGXCPU` is a valid signal.
    let rc = unsafe { libc::sigaction(libc::SIGXCPU, &sa, std::ptr::null_mut()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `SIGXCPU` signals the handler has counted in this process.
pub fn xcpu_count() -> u64 {
    XCPU_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

/// The calling thread's scheduling policy and priority, read back with
/// `sched_getscheduler` and `sched_getparam` (D-075: what `rtkit` actually
/// granted). The policy as the kernel's number (`SCHED_OTHER` 0, `SCHED_FIFO`
/// 1, `SCHED_RR` 2, without `SCHED_RESET_ON_FORK`). Linux only; elsewhere
/// `ErrorKind::Unsupported`.
pub fn current_thread_sched() -> Result<(i32, i32), io::Error> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: pid 0 names the calling thread; no memory is passed.
        let policy = unsafe { libc::sched_getscheduler(0) };
        if policy < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut param = libc::sched_param { sched_priority: 0 };
        // SAFETY: pid 0 names the calling thread; `param` is a valid, writable
        // `sched_param` that outlives the call.
        let rc = unsafe { libc::sched_getparam(0, &mut param) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((policy & !libc::SCHED_RESET_ON_FORK, param.sched_priority))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(unsupported("sched_getscheduler"))
    }
}

/// Checks a shared-memory object name: a leading `/`, then 1 to 29 of
/// `[A-Za-z0-9._-]`.
pub fn check_name(name: &str) -> Result<CString, Error> {
    let body = name.strip_prefix('/').unwrap_or("");
    let ok = !body.is_empty()
        && name.len() <= MAX_SHM_NAME_LEN
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !ok {
        return Err(Error::Name(name.to_owned()));
    }
    CString::new(name).map_err(|_| Error::Name(name.to_owned()))
}

/// How an existing object is mapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Readers: the operating system refuses any write, so a reader can never
    /// corrupt what the video core puts on air.
    ReadOnly,
    /// The single writer of the object.
    ReadWrite,
}

/// One `mmap` of a POSIX shared-memory object, unmapped on drop. The object
/// itself stays until it is unlinked (SPEC §3.3: shared memory outlives the
/// processes).
#[derive(Debug)]
pub struct Mapping {
    ptr: NonNull<u8>,
    len: usize,
    writable: bool,
}

// SAFETY: a `Mapping` owns its mapping (unmapped once, in `drop`) and hands out
// no references into it except `&AtomicU64`, which is `Sync`. Moving it to
// another thread moves only the address and length.
unsafe impl Send for Mapping {}
// SAFETY: every access through `&Mapping` is a bounds-checked raw copy or an
// atomic. Concurrent copies of the same bytes are the shared-memory race the
// sequence locks exist to detect; no Rust reference to those bytes exists.
unsafe impl Sync for Mapping {}

fn os_err(op: &'static str, name: &str) -> Error {
    Error::Os {
        op,
        name: name.to_owned(),
        source: io::Error::last_os_error(),
    }
}

fn shm_open_raw(c: &CString, flags: libc::c_int) -> libc::c_int {
    #[cfg(target_os = "linux")]
    {
        let mode: libc::mode_t = 0o600;
        // SAFETY: `c` is a valid NUL-terminated string that outlives the call.
        unsafe { libc::shm_open(c.as_ptr(), flags, mode) }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // macOS declares `shm_open` variadic; the mode is passed promoted to
        // an unsigned int, as C does.
        let mode: libc::c_uint = 0o600;
        // SAFETY: `c` is a valid NUL-terminated string that outlives the call;
        // the variadic mode argument has the promoted C type.
        unsafe { libc::shm_open(c.as_ptr(), flags, mode) }
    }
}

fn close_fd(fd: libc::c_int) {
    // SAFETY: `fd` is a descriptor this module opened and has not closed.
    unsafe {
        libc::close(fd);
    }
}

/// Removes the object's name. Existing mappings stay valid until unmapped.
/// Returns `Ok(false)` if no object had that name.
pub fn unlink(name: &str) -> Result<bool, Error> {
    let c = check_name(name)?;
    // SAFETY: `c` is a valid NUL-terminated string that outlives the call.
    let rc = unsafe { libc::shm_unlink(c.as_ptr()) };
    if rc == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::NotFound {
        Ok(false)
    } else {
        Err(Error::Os {
            op: "shm_unlink",
            name: name.to_owned(),
            source: e,
        })
    }
}

fn map_fd(fd: libc::c_int, len: usize, writable: bool, name: &str) -> Result<Mapping, Error> {
    let prot = if writable {
        libc::PROT_READ | libc::PROT_WRITE
    } else {
        libc::PROT_READ
    };
    // SAFETY: `fd` is an open shared-memory descriptor of at least `len`
    // bytes; a null hint lets the kernel choose the address; the result is
    // checked against `MAP_FAILED` before use.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), len, prot, libc::MAP_SHARED, fd, 0) };
    if p == libc::MAP_FAILED {
        return Err(os_err("mmap", name));
    }
    match NonNull::new(p.cast::<u8>()) {
        Some(ptr) => Ok(Mapping { ptr, len, writable }),
        None => Err(Error::Os {
            op: "mmap",
            name: name.to_owned(),
            source: io::Error::other("null mapping"),
        }),
    }
}

impl Mapping {
    /// Creates a new zero-filled object of `len` bytes under `name`, replacing
    /// any object of that name (readers still mapping the old one keep it
    /// until they re-attach), and maps it read-write.
    pub fn create(name: &str, len: usize) -> Result<Mapping, Error> {
        let c = check_name(name)?;
        if len == 0 {
            return Err(Error::Geometry {
                name: name.to_owned(),
                detail: "zero-length object".into(),
            });
        }
        let _ = unlink(name)?;
        let fd = shm_open_raw(&c, libc::O_CREAT | libc::O_EXCL | libc::O_RDWR);
        if fd < 0 {
            return Err(os_err("shm_open", name));
        }
        let Ok(off) = libc::off_t::try_from(len) else {
            close_fd(fd);
            let _ = unlink(name);
            return Err(Error::Geometry {
                name: name.to_owned(),
                detail: format!("{len} bytes does not fit off_t"),
            });
        };
        // SAFETY: `fd` is the descriptor just opened read-write.
        let rc = unsafe { libc::ftruncate(fd, off) };
        if rc != 0 {
            let e = os_err("ftruncate", name);
            close_fd(fd);
            let _ = unlink(name);
            return Err(e);
        }
        let m = map_fd(fd, len, true, name);
        close_fd(fd);
        if m.is_err() {
            let _ = unlink(name);
        }
        m
    }

    /// Maps an existing object. Its size is taken from the object (macOS
    /// rounds it up to a whole page); callers check their own header for the
    /// size they expect.
    pub fn open(name: &str, access: Access) -> Result<Mapping, Error> {
        let c = check_name(name)?;
        let writable = access == Access::ReadWrite;
        let flags = if writable {
            libc::O_RDWR
        } else {
            libc::O_RDONLY
        };
        let fd = shm_open_raw(&c, flags);
        if fd < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::NotFound {
                return Err(Error::NotFound {
                    name: name.to_owned(),
                });
            }
            return Err(Error::Os {
                op: "shm_open",
                name: name.to_owned(),
                source: e,
            });
        }
        // SAFETY: `libc::stat` is plain old data; all-zero is a valid value.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `fd` is open and `st` is a valid, writable `stat`.
        let rc = unsafe { libc::fstat(fd, &mut st) };
        if rc != 0 {
            let e = os_err("fstat", name);
            close_fd(fd);
            return Err(e);
        }
        let len = usize::try_from(st.st_size).unwrap_or(0);
        if len == 0 {
            close_fd(fd);
            // Created but not sized yet: the creator is still initialising.
            return Err(Error::NotReady {
                name: name.to_owned(),
            });
        }
        let m = map_fd(fd, len, writable, name);
        close_fd(fd);
        m
    }

    /// Mapped length in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Never true: objects are created with a non-zero size.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn is_writable(&self) -> bool {
        self.writable
    }

    fn check(&self, off: usize, len: usize) -> Result<(), Error> {
        match off.checked_add(len) {
            Some(end) if end <= self.len => Ok(()),
            _ => Err(Error::Bounds {
                offset: off,
                len,
                size: self.len,
            }),
        }
    }

    /// Copies `dst.len()` bytes at `off` out of the mapping. Another process
    /// may be writing them: the caller validates the copy with a sequence
    /// lock before using it.
    pub fn read(&self, off: usize, dst: &mut [u8]) -> Result<(), Error> {
        self.check(off, dst.len())?;
        // SAFETY: `off + dst.len() <= self.len` (checked above), so the source
        // range lies inside the live mapping; `dst` is a distinct Rust buffer,
        // so the ranges cannot overlap.
        unsafe {
            std::ptr::copy_nonoverlapping(self.ptr.as_ptr().add(off), dst.as_mut_ptr(), dst.len());
        }
        Ok(())
    }

    /// Copies `src` into the mapping at `off`. Only the object's single
    /// writer calls this, inside its sequence lock (odd sequence) or before
    /// the object is published.
    pub fn write(&self, off: usize, src: &[u8]) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        self.check(off, src.len())?;
        // SAFETY: the range is inside the live, writable mapping (checked
        // above); `src` is a Rust buffer outside the mapping, so the ranges
        // cannot overlap; no Rust reference to the destination bytes exists.
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr(), self.ptr.as_ptr().add(off), src.len());
        }
        Ok(())
    }

    /// Fills `len` bytes at `off` with `byte` (writer only).
    pub fn fill(&self, off: usize, len: usize, byte: u8) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        self.check(off, len)?;
        // SAFETY: the range is inside the live, writable mapping (checked
        // above) and no Rust reference to it exists.
        unsafe {
            std::ptr::write_bytes(self.ptr.as_ptr().add(off), byte, len);
        }
        Ok(())
    }

    /// The 8-byte word at `off` as an atomic. `off` must be a multiple of 8
    /// (the mapping starts on a page boundary, so the word is aligned).
    /// Loads work on a read-only mapping; stores need a writable one, which
    /// only the writer types use.
    pub fn atomic(&self, off: usize) -> Result<&AtomicU64, Error> {
        if !off.is_multiple_of(8) {
            return Err(Error::Bounds {
                offset: off,
                len: 8,
                size: self.len,
            });
        }
        self.check(off, 8)?;
        // SAFETY: the word is inside the mapping (checked), 8-byte aligned
        // (page-aligned base, `off % 8 == 0`), and lives as long as `&self`
        // because the mapping is only unmapped in `drop`. `AtomicU64` has the
        // same layout as `u64` and tolerates concurrent access from other
        // processes; all other accesses to sequence words are atomic too.
        Ok(unsafe { &*self.ptr.as_ptr().add(off).cast::<AtomicU64>() })
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: `ptr`/`len` are exactly what `mmap` returned, unmapped only
        // here; no reference into the mapping outlives `self` (`atomic`
        // borrows `self`).
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast::<libc::c_void>(), self.len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked_for_both_hosts() {
        assert!(check_name("/ntl-fr-0").is_ok());
        assert!(check_name("ntl-fr-0").is_err());
        assert!(check_name("/").is_err());
        assert!(check_name("/a/b").is_err());
        assert!(check_name(&format!("/{}", "x".repeat(29))).is_ok());
        assert!(check_name(&format!("/{}", "x".repeat(30))).is_err());
    }

    #[test]
    fn clock_is_monotonic() {
        let a = now();
        let b = now();
        assert!(a.0 > 0 && b >= a);
    }

    /// D-035: on Linux the call either succeeds (a host that grants
    /// `SCHED_FIFO`) or is refused with `EPERM`; it never panics. A bad
    /// priority is refused before the kernel is asked.
    #[cfg(target_os = "linux")]
    #[test]
    fn fifo_is_granted_or_denied_never_a_panic() {
        let r = std::thread::spawn(|| set_thread_fifo(1)).join().unwrap();
        match r {
            Ok(()) => {}
            Err(e) => assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}"),
        }
        assert_eq!(
            set_thread_fifo(0).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            pin_thread(&[]).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            pin_thread(&[usize::MAX]).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        // Pinning to the CPU we already run on is always allowed.
        let r = std::thread::spawn(|| pin_thread(&[0])).join().unwrap();
        if let Err(e) = r {
            assert_ne!(e.kind(), io::ErrorKind::Unsupported, "{e}");
        }
    }

    /// Off Linux every real-time setting is reported as unsupported, so the
    /// video core records it and goes on (D-035).
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn rt_setup_is_unsupported_off_linux() {
        for e in [
            set_thread_fifo(50).unwrap_err(),
            pin_thread(&[0]).unwrap_err(),
            lock_memory().unwrap_err(),
        ] {
            assert_eq!(e.kind(), io::ErrorKind::Unsupported, "{e}");
            assert!(e.to_string().contains("Linux only"), "{e}");
        }
    }

    #[test]
    fn rt_time_target_rearms_the_soft_limit_and_never_raises_the_hard_one() {
        const S: u64 = 100_000;
        const H: u64 = 200_000;
        // Unlimited (the usual start): both set.
        assert_eq!(rt_time_target(u64::MAX, u64::MAX, S, H), Some((S, H)));
        assert_eq!(rt_time_target(S, H, S, H), None);
        // After a SIGXCPU the kernel put the soft limit 1 s up, past hard.
        assert_eq!(rt_time_target(S + 1_000_000, H, S, H), Some((S, H)));
        // The earlier code's 200/200: the soft one comes down.
        assert_eq!(rt_time_target(H, H, S, H), Some((S, H)));
        // A lower hard limit set by someone else is kept; soft under it.
        assert_eq!(rt_time_target(50_000, 50_000, S, H), None);
        assert_eq!(
            rt_time_target(u64::MAX, 50_000, S, H),
            Some((50_000, 50_000))
        );
    }

    /// On Linux: after the ensure the soft limit is below the hard one, and
    /// a soft limit moved (as a SIGXCPU moves it) is re-armed by the next
    /// ensure. Elsewhere: unsupported.
    #[test]
    fn ensure_rt_time_limit_sets_and_rearms() {
        if !cfg!(target_os = "linux") {
            assert_eq!(
                ensure_rt_time_limit(100_000, 200_000).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
            return;
        }
        ensure_rt_time_limit(100_000, 200_000).unwrap();
        let (soft, hard) = rt_time_limit().unwrap();
        assert!(soft < hard, "{soft} {hard}");
        assert_eq!((soft, hard), (100_000, 200_000));
        assert!(!ensure_rt_time_limit(100_000, 200_000).unwrap());
        #[cfg(target_os = "linux")]
        {
            let lim = libc::rlimit {
                rlim_cur: 150_000,
                rlim_max: 200_000,
            };
            // SAFETY: a valid `rlimit` read by the call; lowering is allowed.
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &lim) }, 0);
        }
        assert!(ensure_rt_time_limit(100_000, 200_000).unwrap());
        assert_eq!(rt_time_limit().unwrap(), (100_000, 200_000));
    }

    /// The handler replaces SIGXCPU's default action (a core dump): a raised
    /// SIGXCPU is counted and the process lives on.
    #[test]
    fn xcpu_handler_counts_instead_of_dumping_core() {
        install_xcpu_handler(b"notele-ipc test: rt: SIGXCPU: raised by a test\n").unwrap();
        let before = xcpu_count();
        // SAFETY: `raise` sends a valid signal to this thread; the handler
        // installed above only writes and counts.
        assert_eq!(unsafe { libc::raise(libc::SIGXCPU) }, 0);
        assert_eq!(xcpu_count(), before + 1);
    }
}
