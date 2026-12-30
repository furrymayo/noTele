//! The control -> render link (SPEC §13.3). Control listens on a local Unix
//! socket; the render connects (it is the process the supervisor restarts,
//! so it re-attaches to a stable server). On every new connection control
//! sends the current `SceneSnapshot` and `GateThresholds` ("resent on
//! reconnect"); after that, every change. The render answers with
//! `GATE_STATUS` reports (`GateReport`, newest wins) at 10 Hz and on change,
//! `RENDER_HEALTH` frame counters (newest wins) at 10 Hz, and `RENDER_RT`
//! (its RT monitor's report, newest wins; D-075) on change and every second.
//!
//! One render per channel is expected; more connections are accepted (a
//! monitoring tool may listen) up to [`MAX_CLIENTS`]. A client whose queue
//! would overflow is dropped, never waited for; snapshots travel newest-wins
//! so a slow reader sees the latest scene, never a backlog (D-033).

use std::path::Path;

use notele_core::gate::GateThresholds;
use notele_core::scene::SceneSnapshot;
use notele_ipc::msg::Msg;
use notele_ipc::rtmon::RtReport;
use notele_ipc::scene::{GateReport, RenderHealth};
use notele_ipc::wire::{from_slice, to_vec};
use notele_ipc::{Conn, Error, Listener, MsgKind};

pub const MAX_CLIENTS: usize = 4;

pub struct RenderLink {
    listener: Listener,
    clients: Vec<Conn>,
    scratch: Vec<Msg>,
}

/// What one poll found.
#[derive(Debug, Default)]
pub struct Polled {
    /// New connections (each got the current scene).
    pub connected: usize,
    /// Connections that closed or failed.
    pub dropped: usize,
    /// The newest gate report, if any arrived.
    pub report: Option<GateReport>,
    /// The newest frame counters (`RENDER_HEALTH`), if any arrived.
    pub health: Option<RenderHealth>,
    /// The newest RT report (`RENDER_RT`), if any arrived.
    pub rt: Option<RtReport>,
}

impl RenderLink {
    /// Binds the socket now, so a bad path fails the start.
    pub fn bind(path: &Path) -> Result<RenderLink, Error> {
        Ok(RenderLink {
            listener: Listener::bind(path)?,
            clients: Vec::new(),
            scratch: Vec::new(),
        })
    }

    pub fn client_count(&self) -> usize {
        self.clients.len()
    }

    /// Accepts new renders (sending them the scene), reads reports, drops
    /// dead connections.
    pub fn poll(
        &mut self,
        scene: &SceneSnapshot,
        thresholds: &GateThresholds,
    ) -> Result<Polled, Error> {
        let mut out = Polled::default();
        while let Some(mut conn) = self.listener.accept()? {
            if self.clients.len() >= MAX_CLIENTS {
                drop(conn);
                continue;
            }
            if send_scene(&mut conn, scene, thresholds).is_ok() {
                self.clients.push(conn);
                out.connected += 1;
            } else {
                out.dropped += 1;
            }
        }
        let mut i = 0;
        while i < self.clients.len() {
            let c = &mut self.clients[i];
            self.scratch.clear();
            let alive = c.flush().is_ok() && c.recv(&mut self.scratch).is_ok();
            if !alive {
                self.clients.swap_remove(i);
                out.dropped += 1;
                continue;
            }
            for m in self.scratch.iter().rev() {
                if m.kind == MsgKind::GATE_STATUS
                    && let Ok(r) = from_slice::<GateReport>(&m.payload)
                {
                    // Newest wins: the last report of this client; across
                    // clients the last one polled (one render is expected).
                    out.report = Some(r);
                    break;
                }
            }
            for m in self.scratch.iter().rev() {
                if m.kind == MsgKind::RENDER_RT
                    && let Ok(r) = from_slice::<RtReport>(&m.payload)
                {
                    out.rt = Some(r);
                    break;
                }
            }
            for m in self.scratch.iter().rev() {
                if m.kind == MsgKind::RENDER_HEALTH
                    && let Ok(h) = from_slice::<RenderHealth>(&m.payload)
                {
                    out.health = Some(h);
                    break;
                }
            }
            i += 1;
        }
        Ok(out)
    }

    /// Sends a new scene to every connected render.
    pub fn publish(&mut self, scene: &SceneSnapshot, thresholds: &GateThresholds) -> usize {
        let mut dropped = 0;
        let mut i = 0;
        while i < self.clients.len() {
            if send_scene(&mut self.clients[i], scene, thresholds).is_err() {
                self.clients.swap_remove(i);
                dropped += 1;
            } else {
                i += 1;
            }
        }
        dropped
    }
}

fn send_scene(
    conn: &mut Conn,
    scene: &SceneSnapshot,
    thresholds: &GateThresholds,
) -> Result<(), Error> {
    conn.send(MsgKind::GATE_THRESHOLDS, &to_vec(thresholds))?;
    conn.send(MsgKind::SCENE_SNAPSHOT, &to_vec(scene))?;
    conn.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::scene::GraphicId;
    use notele_core::time::FrameId;
    use notele_ipc::scene::GraphicGate;
    use std::time::Duration;

    #[test]
    fn render_gets_the_scene_on_connect_and_reports_back() {
        let dir = std::env::temp_dir().join(format!("notele-api-rl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("r.sock");
        let mut link = RenderLink::bind(&path).unwrap();
        let scene = SceneSnapshot {
            revision: 4,
            graphics: Vec::new(),
            images: Vec::new(),
        };
        let th = GateThresholds::DEFAULT;
        assert_eq!(link.poll(&scene, &th).unwrap().connected, 0);
        // A render connects.
        let mut render = Conn::connect(&path).unwrap();
        let p = link.poll(&scene, &th).unwrap();
        assert_eq!(p.connected, 1);
        std::thread::sleep(Duration::from_millis(20));
        let mut msgs = Vec::new();
        render.recv(&mut msgs).unwrap();
        let kinds: Vec<MsgKind> = msgs.iter().map(|m| m.kind).collect();
        assert_eq!(kinds, [MsgKind::GATE_THRESHOLDS, MsgKind::SCENE_SNAPSHOT]);
        assert_eq!(
            from_slice::<SceneSnapshot>(&msgs[1].payload).unwrap(),
            scene
        );
        assert_eq!(from_slice::<GateThresholds>(&msgs[0].payload).unwrap(), th);
        // It reports.
        let report = GateReport {
            scene_revision: 4,
            frame: FrameId(77),
            graphics: vec![GraphicGate {
                id: GraphicId(1),
                state: notele_core::gate::GateState::On,
                confidence: None,
                image: notele_ipc::scene::ImageLoad::NoImage,
            }],
        };
        render.send(MsgKind::GATE_STATUS, &to_vec(&report)).unwrap();
        let health = RenderHealth {
            frames_taken: 600,
            frames_not_taken: 1,
            frames_committed: 280,
            frames_late: 20,
            frames_degraded: 300,
            degraded_entries: 5,
        };
        render
            .send(MsgKind::RENDER_HEALTH, &to_vec(&health))
            .unwrap();
        let mut rt = RtReport::off();
        rt.required = true;
        render.send(MsgKind::RENDER_RT, &to_vec(&rt)).unwrap();
        render.flush().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let p = link.poll(&scene, &th).unwrap();
        assert_eq!(p.report, Some(report));
        assert_eq!(p.health, Some(health));
        assert_eq!(p.rt, Some(rt));
        // A new scene is published.
        let scene2 = SceneSnapshot {
            revision: 5,
            ..scene.clone()
        };
        assert_eq!(link.publish(&scene2, &th), 0);
        std::thread::sleep(Duration::from_millis(20));
        msgs.clear();
        render.recv(&mut msgs).unwrap();
        assert_eq!(
            from_slice::<SceneSnapshot>(&msgs[1].payload)
                .unwrap()
                .revision,
            5
        );
        // The render goes away.
        drop(render);
        std::thread::sleep(Duration::from_millis(20));
        let p = link.poll(&scene2, &th).unwrap();
        assert_eq!(p.dropped, 1);
        assert_eq!(link.client_count(), 0);
    }
}
