//! The render's side of the control link (SPEC §13.3, `notele-api`'s
//! `render_link`): the render connects to control's Unix socket (so a
//! restarted render re-attaches by itself), receives `GATE_THRESHOLDS` and
//! `SCENE_SNAPSHOT` (newest wins; control resends both on every connect)
//! and answers with `GATE_STATUS` on change and at 10 Hz, and with
//! `RENDER_HEALTH` (frame counters for control's degraded-rate alarm) at
//! 10 Hz, and with `RENDER_RT` (the RT monitor's report, D-075) on change
//! and every second. Nothing here
//! blocks: a missing or dead control socket leaves the render on its last
//! scene, retrying the connection once a second.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use notele_core::gate::GateThresholds;
use notele_core::scene::SceneSnapshot;
use notele_ipc::rtmon::RtReport;
use notele_ipc::scene::{GateReport, RenderHealth};
use notele_ipc::wire::{from_slice, to_vec};
use notele_ipc::{Conn, MsgKind};

/// How often the render reports while nothing changes (SPEC §13.3).
pub const REPORT_EVERY: Duration = Duration::from_millis(100);
/// How often a missing control socket is retried.
pub const RECONNECT_EVERY: Duration = Duration::from_secs(1);
/// How often the RT report is resent while it does not change (D-075).
pub const RT_EVERY: Duration = Duration::from_secs(1);

/// What one poll received.
#[derive(Debug, Default)]
pub struct Received {
    pub scene: Option<SceneSnapshot>,
    pub thresholds: Option<GateThresholds>,
    /// Messages that did not decode (counted, ignored).
    pub bad: u32,
}

pub struct ControlLink {
    path: PathBuf,
    conn: Option<Conn>,
    last_try: Option<Instant>,
    last_report: Option<(Instant, GateReport)>,
    last_rt: Option<(Instant, RtReport)>,
    pub connects: u64,
    pub drops: u64,
}

impl ControlLink {
    pub fn new(path: PathBuf) -> ControlLink {
        ControlLink {
            path,
            conn: None,
            last_try: None,
            last_report: None,
            last_rt: None,
            connects: 0,
            drops: 0,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.conn.is_some()
    }

    /// Connects if needed and reads everything waiting. Never blocks.
    pub fn poll(&mut self) -> Received {
        let mut out = Received::default();
        if self.conn.is_none() {
            let due = self.last_try.is_none_or(|t| t.elapsed() >= RECONNECT_EVERY);
            if !due {
                return out;
            }
            self.last_try = Some(Instant::now());
            match Conn::connect(&self.path) {
                Ok(c) => {
                    self.conn = Some(c);
                    self.connects += 1;
                    self.last_report = None;
                    self.last_rt = None;
                }
                Err(_) => return out,
            }
        }
        let Some(conn) = self.conn.as_mut() else {
            return out;
        };
        match conn.recv_newest() {
            Ok(msgs) => {
                for m in msgs {
                    if m.kind == MsgKind::SCENE_SNAPSHOT {
                        match from_slice::<SceneSnapshot>(&m.payload) {
                            Ok(s) => out.scene = Some(s),
                            Err(_) => out.bad += 1,
                        }
                    } else if m.kind == MsgKind::GATE_THRESHOLDS {
                        match from_slice::<GateThresholds>(&m.payload) {
                            Ok(t) => out.thresholds = Some(t),
                            Err(_) => out.bad += 1,
                        }
                    }
                }
            }
            Err(_) => {
                self.conn = None;
                self.drops += 1;
            }
        }
        out
    }

    /// Sends `report` if it changed or [`REPORT_EVERY`] passed. Never
    /// blocks; a send failure drops the connection.
    pub fn report(&mut self, report: &GateReport) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let due = match &self.last_report {
            None => true,
            Some((t, last)) => last != report || t.elapsed() >= REPORT_EVERY,
        };
        if !due {
            return;
        }
        if conn.send(MsgKind::GATE_STATUS, &to_vec(report)).is_err() || conn.flush().is_err() {
            self.conn = None;
            self.drops += 1;
            return;
        }
        self.last_report = Some((Instant::now(), report.clone()));
    }

    /// Sends the frame counters (`RENDER_HEALTH`, newest wins; card
    /// t_18ac951a). The caller sends at the heartbeat, 10 Hz; the counters
    /// change every frame, so there is nothing to deduplicate. Never blocks;
    /// a send failure drops the connection.
    pub fn health(&mut self, health: &RenderHealth) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        if conn.send(MsgKind::RENDER_HEALTH, &to_vec(health)).is_err() || conn.flush().is_err() {
            self.conn = None;
            self.drops += 1;
        }
    }
}

impl ControlLink {
    /// Sends the RT report (`RENDER_RT`, newest wins; D-075) if it changed,
    /// [`RT_EVERY`] passed or the link is new. Never blocks; a send failure
    /// drops the connection.
    pub fn rt(&mut self, report: &RtReport) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let due = match &self.last_rt {
            None => true,
            Some((t, last)) => last != report || t.elapsed() >= RT_EVERY,
        };
        if !due {
            return;
        }
        if conn.send(MsgKind::RENDER_RT, &to_vec(report)).is_err() || conn.flush().is_err() {
            self.conn = None;
            self.drops += 1;
            return;
        }
        self.last_rt = Some((Instant::now(), report.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::time::FrameId;
    use notele_ipc::Listener;

    #[test]
    fn receives_scene_and_thresholds_and_reports() {
        let dir = std::env::temp_dir().join(format!("ntl-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("render.sock");
        let _ = std::fs::remove_file(&path);
        let listener = Listener::bind(&path).unwrap();
        let mut link = ControlLink::new(path.clone());
        assert!(link.poll().scene.is_none());
        assert!(link.is_connected());
        let mut server = loop {
            if let Some(c) = listener.accept().unwrap() {
                break c;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let scene = SceneSnapshot {
            revision: 9,
            graphics: Vec::new(),
            images: Vec::new(),
        };
        server
            .send(MsgKind::GATE_THRESHOLDS, &to_vec(&GateThresholds::DEFAULT))
            .unwrap();
        server
            .send(MsgKind::SCENE_SNAPSHOT, &to_vec(&scene))
            .unwrap();
        server.flush().unwrap();
        let t0 = Instant::now();
        let mut got = Received::default();
        while got.scene.is_none() && t0.elapsed() < Duration::from_secs(5) {
            let r = link.poll();
            if r.scene.is_some() {
                got = r;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(got.scene.map(|s| s.revision), Some(9));
        assert_eq!(got.thresholds, Some(GateThresholds::DEFAULT));
        let report = GateReport {
            scene_revision: 9,
            frame: FrameId(3),
            graphics: Vec::new(),
        };
        link.report(&report);
        let t0 = Instant::now();
        let mut seen = None;
        while seen.is_none() && t0.elapsed() < Duration::from_secs(5) {
            let mut msgs = Vec::new();
            server.recv(&mut msgs).unwrap();
            seen = msgs
                .iter()
                .find(|m| m.kind == MsgKind::GATE_STATUS)
                .and_then(|m| from_slice::<GateReport>(&m.payload).ok());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(seen, Some(report));
        let health = RenderHealth {
            frames_taken: 10,
            frames_not_taken: 0,
            frames_committed: 2,
            frames_late: 3,
            frames_degraded: 5,
            degraded_entries: 1,
        };
        link.health(&health);
        let t0 = Instant::now();
        let mut got_health = None;
        while got_health.is_none() && t0.elapsed() < Duration::from_secs(5) {
            let mut msgs = Vec::new();
            server.recv(&mut msgs).unwrap();
            got_health = msgs
                .iter()
                .find(|m| m.kind == MsgKind::RENDER_HEALTH)
                .and_then(|m| from_slice::<RenderHealth>(&m.payload).ok());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(got_health, Some(health));
        // The RT report: sent once, not again while unchanged and young,
        // again when it changes.
        let mut rt = RtReport::off();
        rt.required = true;
        link.rt(&rt);
        link.rt(&rt);
        let mut rt2 = rt.clone();
        rt2.state = notele_ipc::rtmon::State::Incomplete;
        link.rt(&rt2);
        let t0 = Instant::now();
        let mut got_rt = Vec::new();
        while got_rt.len() < 2 && t0.elapsed() < Duration::from_secs(5) {
            let mut msgs = Vec::new();
            server.recv(&mut msgs).unwrap();
            got_rt.extend(
                msgs.iter()
                    .filter(|m| m.kind == MsgKind::RENDER_RT)
                    .filter_map(|m| from_slice::<RtReport>(&m.payload).ok()),
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        // Newest wins: the unsent first report may be superseded by the
        // second; the newest is always the incomplete one.
        assert_eq!(got_rt.last(), Some(&rt2), "{got_rt:?}");
        assert!(got_rt.len() <= 2, "{got_rt:?}");
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
