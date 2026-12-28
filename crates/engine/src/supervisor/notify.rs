//! The supervisor's liveness to systemd (D-067 e): `READY=1` once control
//! is spawned and `WATCHDOG=1` every 500 ms, sent as datagrams to
//! `$NOTIFY_SOCKET` with a std `UnixDatagram` (no new crate). systemd gives
//! either a path or an abstract name (`@...`, Linux only). With no
//! `NOTIFY_SOCKET` (a run outside systemd) every send is a no-op; an
//! abstract name off Linux is a no-op too.

use std::ffi::OsStr;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;

/// Where `$NOTIFY_SOCKET` points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotifyAddr {
    Path(PathBuf),
    /// The name after the `@`.
    Abstract(Vec<u8>),
}

impl NotifyAddr {
    /// Reads a `NOTIFY_SOCKET` value; `None` for an empty or unusable one.
    pub fn parse(v: &OsStr) -> Option<NotifyAddr> {
        use std::os::unix::ffi::OsStrExt;
        let b = v.as_bytes();
        match b.first() {
            Some(b'@') if b.len() > 1 => Some(NotifyAddr::Abstract(b[1..].to_vec())),
            Some(b'/') => Some(NotifyAddr::Path(PathBuf::from(v))),
            _ => None,
        }
    }
}

/// The sender. Never blocks: a datagram socket's send to a full queue
/// fails at once (counted by the caller).
#[derive(Debug, Default)]
pub struct Notifier {
    addr: Option<NotifyAddr>,
    sock: Option<UnixDatagram>,
}

impl Notifier {
    /// From `$NOTIFY_SOCKET`.
    pub fn from_env() -> Notifier {
        Notifier::new(std::env::var_os("NOTIFY_SOCKET").and_then(|v| NotifyAddr::parse(&v)))
    }

    pub fn new(addr: Option<NotifyAddr>) -> Notifier {
        Notifier { addr, sock: None }
    }

    /// Whether there is a systemd to tell.
    pub fn enabled(&self) -> bool {
        self.addr.is_some()
    }

    /// Sends `msg` (for example `"WATCHDOG=1"`). `Ok(false)`: nothing to
    /// send to.
    pub fn send(&mut self, msg: &str) -> Result<bool, String> {
        let Some(addr) = &self.addr else {
            return Ok(false);
        };
        if self.sock.is_none() {
            let s = UnixDatagram::unbound().map_err(|e| format!("notify socket: {e}"))?;
            let _ = s.set_nonblocking(true);
            self.sock = Some(s);
        }
        let Some(sock) = &self.sock else {
            return Ok(false);
        };
        match addr {
            NotifyAddr::Path(p) => sock
                .send_to(msg.as_bytes(), p)
                .map(|_| true)
                .map_err(|e| format!("notify {}: {e}", p.display())),
            NotifyAddr::Abstract(name) => send_abstract(sock, name, msg),
        }
    }
}

#[cfg(target_os = "linux")]
fn send_abstract(sock: &UnixDatagram, name: &[u8], msg: &str) -> Result<bool, String> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::SocketAddr;
    let addr = SocketAddr::from_abstract_name(name).map_err(|e| format!("notify @: {e}"))?;
    sock.send_to_addr(msg.as_bytes(), &addr)
        .map(|_| true)
        .map_err(|e| format!("notify @{}: {e}", String::from_utf8_lossy(name)))
}

#[cfg(not(target_os = "linux"))]
fn send_abstract(_sock: &UnixDatagram, _name: &[u8], _msg: &str) -> Result<bool, String> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn notify_socket_values() {
        assert_eq!(
            NotifyAddr::parse(OsStr::new("/run/user/1/systemd/notify")),
            Some(NotifyAddr::Path(PathBuf::from(
                "/run/user/1/systemd/notify"
            )))
        );
        assert_eq!(
            NotifyAddr::parse(OsStr::new("@/org/freedesktop/systemd1/notify/1")),
            Some(NotifyAddr::Abstract(
                b"/org/freedesktop/systemd1/notify/1".to_vec()
            ))
        );
        assert_eq!(NotifyAddr::parse(OsStr::new("")), None);
        assert_eq!(NotifyAddr::parse(OsStr::new("@")), None);
        assert_eq!(NotifyAddr::parse(OsStr::new("relative")), None);
        let mut off = Notifier::new(None);
        assert!(!off.enabled());
        assert_eq!(off.send("WATCHDOG=1"), Ok(false));
    }

    #[test]
    fn notify_reaches_a_path_socket() {
        let dir = std::env::temp_dir().join(format!("ntl-ntf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("n.sock");
        let _ = std::fs::remove_file(&path);
        let rx = UnixDatagram::bind(&path).unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut n = Notifier::new(Some(NotifyAddr::Path(path.clone())));
        assert_eq!(n.send("READY=1"), Ok(true));
        assert_eq!(n.send("WATCHDOG=1"), Ok(true));
        let mut buf = [0u8; 64];
        let k = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..k], b"READY=1");
        let k = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..k], b"WATCHDOG=1");
        drop(rx);
        // The listener gone: the send fails and says where, never blocks.
        let _ = std::fs::remove_file(&path);
        assert!(n.send("WATCHDOG=1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn notify_reaches_an_abstract_socket() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::SocketAddr;
        let name = format!("ntl-ntf-test-{}", std::process::id());
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let rx = UnixDatagram::bind_addr(&addr).unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut n = Notifier::new(NotifyAddr::parse(OsStr::new(&format!("@{name}"))));
        assert_eq!(n.send("WATCHDOG=1"), Ok(true));
        let mut buf = [0u8; 64];
        let k = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..k], b"WATCHDOG=1");
    }
}
