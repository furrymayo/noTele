//! End-to-end: a real `Server` on a loopback port, a stand-in video core on a
//! Unix socket, a stand-in render on the render link, a show on disk with a
//! real PNG, and the Companion-shaped HTTP requests plus the event socket.

#[cfg(test)]
mod e2e {

    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use notele_api::api::Hub;
    use notele_api::render_link::RenderLink;
    use notele_api::server::{Server, ServerConfig};
    use notele_api::state::Control;
    use notele_api::vcore::VcoreClient;
    use notele_core::gate::{GateState, GateThresholds};
    use notele_core::scene::{GraphicId, SceneSnapshot};
    use notele_core::time::FrameId;
    use notele_ipc::scene::{GateReport, GraphicGate};
    use notele_ipc::status::STATUS_COUNTERS;
    use notele_ipc::vcore::{Reply, VcoreStatus, command, decode_request, encode_reply, result};
    use notele_ipc::wire::{from_slice, to_vec};
    use notele_ipc::{Conn, Listener, MsgKind};
    use serde_json::Value;

    const TOKEN: &str = "test-token-0123456789";

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for b in data {
            c ^= u32::from(*b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for x in data {
            a = (a + u32::from(*x)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }

    /// A valid 2 x 2 RGBA8 PNG (stored deflate), so any PNG reader accepts it.
    fn tiny_png() -> Vec<u8> {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let chunk = |png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
            png.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            png.extend_from_slice(&body);
            png.extend_from_slice(&crc32(&body).to_be_bytes());
        };
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        // Raw scanlines: filter byte 0 then 2 RGBA pixels, two rows.
        let raw: Vec<u8> = vec![
            0, 255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let mut z = vec![0x78, 0x01, 0x01];
        z.extend_from_slice(&(raw.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
        z.extend_from_slice(&raw);
        z.extend_from_slice(&adler32(&raw).to_be_bytes());
        chunk(&mut png, b"IDAT", &z);
        chunk(&mut png, b"IEND", &[]);
        png
    }

    const SPORT: &str = "format = \"notele-sport\"\nschema_version = 1\nid = \"toyish\"\nname = \"Toyish\"\n\n[[source]]\nid = \"book\"\nedition = \"2026\"\n\n[units]\nft = 0.3048\n\n[constants]\nbox_x_min = { value = \"10 ft\", basis = \"choice\", note = \"test\" }\nbox_x_max = { value = \"20 ft\", basis = \"choice\", note = \"test\" }\nbox_y_min = { value = \"-5 ft\", basis = \"choice\", note = \"test\" }\nbox_y_max = { value = \"5 ft\", basis = \"choice\", note = \"test\" }\n\n[frame]\nextent = { x_min = \"-50 ft\", x_max = \"50 ft\", y_min = \"-25 ft\", y_max = \"25 ft\" }\n";

    fn graphics_toml(sha: &str) -> String {
        format!(
            "format = \"notele-graphics\"\nschema_version = 1\nsport = \"toyish\"\n\n[[image]]\nid = \"logo-img\"\npath = \"i.png\"\nsha256 = \"{sha}\"\n\n[[graphic]]\nid = 1001\nname = \"logo\"\nplane = \"under_foreground\"\nvisible = true\ntake_fade_frames = 12\nshape = \"area\"\nvertices = [\n  {{ x = \"box_x_min\", y = \"box_y_min\" }},\n  {{ x = \"box_x_max\", y = \"box_y_min\" }},\n  {{ x = \"box_x_max\", y = \"box_y_max\" }},\n  {{ x = \"box_x_min\", y = \"box_y_max\" }},\n]\nimage = {{ id = \"logo-img\", x_min = \"box_x_min\", x_max = \"box_x_max\", y_min = \"box_y_min\", y_max = \"box_y_max\" }}\ncolour = [0, 0, 0]\nopacity = 1\ntexture_through = 0.2\nedge_px = 1.5\n"
        )
    }

    struct Fixture {
        dir: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            let dir =
                std::env::temp_dir().join(format!("notele-ctl-e2e-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for sub in ["shows", "sports", "graphics", "graphics/images", "sock"] {
                std::fs::create_dir_all(dir.join(sub)).unwrap();
            }
            let png = tiny_png();
            let sha = notele_core::hash::hex(&notele_core::hash::sha256(&png));
            std::fs::write(dir.join("graphics/images/i.png"), &png).unwrap();
            std::fs::write(dir.join("sports/toyish.toml"), SPORT).unwrap();
            std::fs::write(dir.join("graphics/g.toml"), graphics_toml(&sha)).unwrap();
            std::fs::write(
            dir.join("shows/test.toml"),
            "format = \"notele-show\"\nschema_version = 1\nname = \"E2E\"\nsport = \"../sports/toyish.toml\"\ngraphics = [\"../graphics/g.toml\"]\nimages = \"../graphics/images\"\n",
        )
        .unwrap();
            // A show whose image hash is wrong: refused whole.
            std::fs::write(
                dir.join("graphics/bad.toml"),
                graphics_toml(&"0".repeat(64)),
            )
            .unwrap();
            std::fs::write(
            dir.join("shows/bad.toml"),
            "format = \"notele-show\"\nschema_version = 1\nsport = \"../sports/toyish.toml\"\ngraphics = [\"../graphics/bad.toml\"]\nimages = \"../graphics/images\"\n",
        )
        .unwrap();
            Fixture { dir }
        }
        fn p(&self, rel: &str) -> PathBuf {
            self.dir.join(rel)
        }
    }

    /// The stand-in video core: records commands, answers status and mix;
    /// `RT_STATUS` as a core that predates it.
    /// `delay` is added before every mix reply (a slow core, for the order
    /// test); status is answered at once.
    fn fake_core(
        listener: Listener,
        stop_after: usize,
        delay: Duration,
    ) -> std::thread::JoinHandle<Vec<(u8, Option<String>)>> {
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut conns: Vec<Conn> = Vec::new();
            let mut mix = true;
            let mut msgs = Vec::new();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(15) {
                while let Ok(Some(c)) = listener.accept() {
                    conns.push(c);
                }
                let mut i = 0;
                while i < conns.len() {
                    msgs.clear();
                    if conns[i].recv(&mut msgs).is_err() {
                        conns.swap_remove(i);
                        continue;
                    }
                    for m in &msgs {
                        let req = decode_request(&m.payload).unwrap();
                        // Answered as a core older than RT_STATUS answers it
                        // (D-075), and not recorded: control polls it every
                        // second, and its RT state stays unknown.
                        if req.command == command::RT_STATUS {
                            let reply = Reply::new(req.request_id, result::BAD_REQUEST);
                            conns[i]
                                .send(MsgKind::VCORE_REPLY, &encode_reply(&reply))
                                .unwrap();
                            conns[i].flush().unwrap();
                            continue;
                        }
                        seen.push((req.command, req.arg.clone()));
                        let (res, with_status) = match req.command {
                            command::MIX_ENABLE => {
                                std::thread::sleep(delay);
                                mix = true;
                                (result::OK, true)
                            }
                            command::MIX_DISABLE => {
                                std::thread::sleep(delay);
                                mix = false;
                                (result::OK, true)
                            }
                            command::STATUS => (result::OK, true),
                            _ => (result::NOT_AVAILABLE, false),
                        };
                        let mut reply = Reply::new(req.request_id, res);
                        reply.status = with_status.then_some(VcoreStatus {
                            run: 1,
                            state: 2,
                            latency_frames: 4,
                            mix_enabled: mix,
                            input_signal: 0,
                            last_frame_plus_1: 500,
                            counters: [0; STATUS_COUNTERS],
                        });
                        conns[i]
                            .send(MsgKind::VCORE_REPLY, &encode_reply(&reply))
                            .unwrap();
                        conns[i].flush().unwrap();
                    }
                    i += 1;
                }
                if seen.iter().filter(|(c, _)| *c != command::STATUS).count() >= stop_after {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            seen
        })
    }

    struct Http {
        addr: String,
    }

    impl Http {
        fn call(
            &self,
            method: &str,
            path: &str,
            body: Option<&str>,
            token: Option<&str>,
        ) -> (u16, Value, String) {
            let auth = token.map(|t| format!("Bearer {t}"));
            let extra: Vec<(&str, &str)> = auth
                .as_deref()
                .map(|a| vec![("Authorization", a)])
                .unwrap_or_default();
            self.call_with(method, path, body, &extra)
        }

        /// As `call`, with arbitrary extra headers (an `Origin`, a token).
        fn call_with(
            &self,
            method: &str,
            path: &str,
            body: Option<&str>,
            extra: &[(&str, &str)],
        ) -> (u16, Value, String) {
            let mut s = TcpStream::connect(&self.addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut req = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n");
            for (k, v) in extra {
                req.push_str(&format!("{k}: {v}\r\n"));
            }
            if let Some(b) = body {
                req.push_str(&format!(
                    "Content-Type: application/json\r\nContent-Length: {}\r\n",
                    b.len()
                ));
            }
            req.push_str("\r\n");
            if let Some(b) = body {
                req.push_str(b);
            }
            s.write_all(req.as_bytes()).unwrap();
            let mut raw = Vec::new();
            s.read_to_end(&mut raw).unwrap();
            let text = String::from_utf8_lossy(&raw).into_owned();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
            let v = serde_json::from_str(body).unwrap_or(Value::Null);
            (status, v, head.to_owned())
        }
        fn get(&self, path: &str) -> (u16, Value) {
            let (s, v, _) = self.call("GET", path, None, Some(TOKEN));
            (s, v)
        }
        fn post(&self, path: &str, body: Option<&str>) -> (u16, Value) {
            let (s, v, _) = self.call("POST", path, body, Some(TOKEN));
            (s, v)
        }
    }

    /// A minimal WebSocket client for the event socket.
    struct WsClient {
        reader: BufReader<TcpStream>,
        writer: TcpStream,
    }

    impl WsClient {
        fn connect(addr: &str) -> WsClient {
            let s = TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut w = s.try_clone().unwrap();
            w.write_all(
            format!(
                "GET /api/v1/events HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
            let mut reader = BufReader::new(s);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("HTTP/1.1 101"), "{line}");
            let mut accept_ok = false;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line
                    .to_ascii_lowercase()
                    .starts_with("sec-websocket-accept: s3pplmbitxaq9kygzzhzrbk+xoo=")
                {
                    accept_ok = true;
                }
                if line == "\r\n" {
                    break;
                }
            }
            assert!(accept_ok);
            WsClient { reader, writer: w }
        }

        fn read_text(&mut self) -> Value {
            let mut h = [0u8; 2];
            self.reader.read_exact(&mut h).unwrap();
            assert_eq!(h[0], 0x81, "text frame, fin");
            let mut len = usize::from(h[1] & 0x7f);
            if len == 126 {
                let mut b = [0u8; 2];
                self.reader.read_exact(&mut b).unwrap();
                len = usize::from(u16::from_be_bytes(b));
            } else if len == 127 {
                let mut b = [0u8; 8];
                self.reader.read_exact(&mut b).unwrap();
                len = u64::from_be_bytes(b) as usize;
            }
            let mut p = vec![0u8; len];
            self.reader.read_exact(&mut p).unwrap();
            serde_json::from_slice(&p).unwrap()
        }

        /// Reads until a message of `kind` arrives for which `pred` holds.
        fn wait_for_where<F: Fn(&Value) -> bool>(&mut self, kind: &str, pred: F) -> Value {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                let v = self.read_text();
                if v["type"] == kind && pred(&v) {
                    return v;
                }
            }
            panic!("no {kind} message");
        }

        fn ping(&mut self) {
            // Masked ping with payload "hi".
            let mask = [1u8, 2, 3, 4];
            let payload = b"hi";
            let mut f = vec![0x89, 0x80 | 2];
            f.extend_from_slice(&mask);
            f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
            self.writer.write_all(&f).unwrap();
            let mut h = [0u8; 2];
            // The pong may arrive after queued text frames; drain until it does.
            loop {
                self.reader.read_exact(&mut h).unwrap();
                let len = usize::from(h[1] & 0x7f);
                let len = match len {
                    126 => {
                        let mut b = [0u8; 2];
                        self.reader.read_exact(&mut b).unwrap();
                        usize::from(u16::from_be_bytes(b))
                    }
                    127 => {
                        let mut b = [0u8; 8];
                        self.reader.read_exact(&mut b).unwrap();
                        u64::from_be_bytes(b) as usize
                    }
                    n => n,
                };
                let mut p = vec![0u8; len];
                self.reader.read_exact(&mut p).unwrap();
                if h[0] == 0x8A {
                    assert_eq!(p, b"hi");
                    return;
                }
            }
        }
    }

    fn wait_until<F: FnMut() -> bool>(mut f: F, what: &str) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn first_use_path_over_http_and_the_event_socket() {
        let fx = Fixture::new("main");
        let vsock = fx.p("sock/video.sock");
        let rsock = fx.p("sock/render.sock");
        let core = fake_core(Listener::bind(&vsock).unwrap(), 5, Duration::ZERO);
        let hub = Hub::new(
            Control::new(0),
            Some(VcoreClient::new(&vsock)),
            Some(RenderLink::bind(&rsock).unwrap()),
            Some(fx.p("shows")),
        );
        let mut server = Server::start(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                token: Some(TOKEN.to_owned()),
                cors_origins: vec!["http://localhost:8000".to_owned()],
                shm_prefix: None,
                state_file: None,
                state_token: None,
                state_write_tokens: true,
                reassert_clean: false,
            },
            hub,
        )
        .unwrap();
        let http = Http {
            addr: server.local_addr.to_string(),
        };

        // Auth.
        let (s, v, head) = http.call("GET", "/api/v1/health", None, None);
        assert_eq!(s, 401);
        assert_eq!(v["error"]["code"], "unauthorized");
        assert!(head.contains("WWW-Authenticate: Bearer"));
        assert_eq!(
            http.call("GET", "/health", None, Some("wrong-token-xx")).0,
            401
        );
        let (s, v) = http.get("/health");
        assert_eq!(s, 200);
        assert_eq!(v["show"], Value::Null);
        // The poller reaches the core within a few ticks.
        wait_until(
            || http.get("/api/v1/channels/1").1["video_core"]["connected"] == true,
            "video core",
        );
        assert_eq!(
            http.get("/api/v1/channels/1").1["video_core"]["latency_frames"],
            4
        );

        // OpenAPI is served and lists every route.
        let (s, doc) = http.get("/api/v1/openapi.json");
        assert_eq!(s, 200);
        assert!(doc["paths"]["/output/clean"]["post"].is_object());
        assert_eq!(doc["servers"][0]["url"], "/api/v1");

        // Shows: list, refuse the bad one with a location, load the good one.
        let (_, v) = http.get("/api/v1/shows");
        let names: Vec<&str> = v["shows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bad", "test"]);
        let (s, v) = http.post("/api/v1/shows/bad/load", None);
        assert_eq!(s, 422);
        assert_eq!(v["error"]["code"], "show_refused");
        assert!(v["error"]["message"].as_str().unwrap().contains("SHA-256"));
        assert!(
            v["error"]["where"]
                .as_str()
                .unwrap()
                .contains("bad.toml:1:1")
        );
        let (s, v) = http.post("/api/v1/shows/test/load", None);
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["changed"], true);
        let rev_loaded = v["revision"].as_u64().unwrap();
        assert_eq!(v["state"]["show"]["name"], "E2E");
        assert_eq!(v["state"]["show"]["images"][0]["width"], 2);
        assert_eq!(v["state"]["graphics"][0]["name"], "logo");
        assert_eq!(v["state"]["graphics"][0]["tally"], "out");

        // Event socket: first message is the full state.
        let mut ws = WsClient::connect(&http.addr);
        let first = ws.read_text();
        assert_eq!(first["type"], "state");
        assert_eq!(first["state"]["show"]["name"], "E2E");

        // A render connects and gets the scene: nothing taken yet.
        let mut render = Conn::connect(&rsock).unwrap();
        let mut msgs = Vec::new();
        wait_until(
            || {
                let _ = render.recv(&mut msgs);
                msgs.iter().any(|m| m.kind == MsgKind::SCENE_SNAPSHOT)
            },
            "scene on connect",
        );
        let snap = from_slice::<SceneSnapshot>(
            &msgs
                .iter()
                .rev()
                .find(|m| m.kind == MsgKind::SCENE_SNAPSHOT)
                .unwrap()
                .payload,
        )
        .unwrap();
        assert_eq!(snap.revision, rev_loaded);
        assert_eq!(snap.graphics.len(), 1);
        assert!(!snap.graphics[0].taken);
        assert_eq!(snap.images.len(), 1);
        assert!(msgs.iter().any(|m| m.kind == MsgKind::GATE_THRESHOLDS));
        let th = from_slice::<GateThresholds>(
            &msgs
                .iter()
                .find(|m| m.kind == MsgKind::GATE_THRESHOLDS)
                .unwrap()
                .payload,
        )
        .unwrap();
        assert_eq!(
            th,
            GateThresholds::for_limit(notele_core::gate::WRONG_LINE_LIMIT_M)
        );
        wait_until(
            || http.get("/api/v1/channels/1").1["render"]["connected"] == true,
            "render connected",
        );

        // TAKE (panel key 8): the render gets the new scene with taken = true.
        let (s, v) = http.post("/api/v1/take", None);
        assert_eq!(s, 200);
        assert_eq!(v["changed"], true);
        let rev_taken = v["revision"].as_u64().unwrap();
        assert_eq!(rev_taken, rev_loaded + 1);
        assert_eq!(v["state"]["graphics"][0]["taken"], true);
        assert_eq!(v["state"]["graphics"][0]["tally"], "held"); // the render has not reported On yet
        msgs.clear();
        wait_until(
            || {
                let _ = render.recv(&mut msgs);
                msgs.iter().any(|m| {
                    m.kind == MsgKind::SCENE_SNAPSHOT
                        && from_slice::<SceneSnapshot>(&m.payload)
                            .map(|s| s.revision == rev_taken && s.graphics[0].taken)
                            .unwrap_or(false)
                })
            },
            "taken scene",
        );
        let st = ws.wait_for_where("state", |v| v["revision"] == rev_taken);
        assert_eq!(st["state"]["graphics"][0]["taken"], true);

        // The render reports the gate on: on_air, no alarms.
        let report = GateReport {
            scene_revision: rev_taken,
            frame: FrameId(600),
            graphics: vec![GraphicGate {
                id: GraphicId(1001),
                state: GateState::On,
                confidence: None,
                image: notele_ipc::scene::ImageLoad::NoImage,
            }],
        };
        render.send(MsgKind::GATE_STATUS, &to_vec(&report)).unwrap();
        render.flush().unwrap();
        wait_until(
            || http.get("/api/v1/graphics/logo").1["on_air"] == true,
            "on air",
        );
        let g = ws.wait_for_where("gate", |v| v["graphics"][0]["gate"]["state"] == "on");
        assert_eq!(g["graphics"][0]["on_air"], true);
        let (_, a) = http.get("/api/v1/alarms");
        assert_eq!(a["count"], 0, "{a}");
        assert_eq!(http.get("/health").1["status"], "ok");
        // This core predates RT_STATUS and this render sends no RENDER_RT:
        // RT is unknown, with no alarm and no gate (D-075).
        let rt = &http.get("/api/v1/channels/1").1["rt"];
        assert_eq!(
            (rt["state"].as_str(), &rt["take_block"]),
            (Some("unknown"), &serde_json::Value::Null),
            "{rt}"
        );

        // Idempotent take; if_revision mismatch.
        let (_, v) = http.post("/api/v1/graphics/1001/take", None);
        assert_eq!(v["changed"], false);
        let (s, v) = http.post("/api/v1/graphics/logo/out", Some("{\"if_revision\": 1}"));
        assert_eq!(s, 409);
        assert_eq!(v["error"]["code"], "revision_mismatch");

        // EMERGENCY CLEAN (key 32): MIX_DISABLE at the core, all out, mode clean.
        let (s, v) = http.post("/api/v1/output/clean", None);
        assert_eq!(s, 200);
        assert_eq!(v["video_core"], "ok");
        assert_eq!(v["state"]["output"]["mode"], "clean");
        assert_eq!(v["state"]["graphics"][0]["taken"], false);
        assert_eq!(v["state"]["graphics"][0]["tally"], "clean");
        assert_eq!(v["state"]["output"]["mix_enabled"], false);
        let (s, v) = http.post("/api/v1/take", None);
        assert_eq!(s, 409);
        assert_eq!(v["error"]["code"], "clean_on");
        assert!(
            http.get("/api/v1/alarms").1["alarms"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["code"] == "clean_on")
        );
        // The event socket saw the clean state and the alarm.
        let st = ws.wait_for_where("alarms", |v| {
            v["alarms"]["alarms"]
                .as_array()
                .map(|a| a.iter().any(|a| a["code"] == "clean_on"))
                .unwrap_or(false)
        });
        assert!(st["alarms"]["count"].as_u64().unwrap() >= 1);
        // Clean again: idempotent, still ok.
        let (_, v) = http.post("/api/v1/output/clean", None);
        assert_eq!(v["changed"], false);

        // NORMAL (key 31): MIX_ENABLE, graphics stay out; then TAKE works again.
        let (s, v) = http.post("/api/v1/output/normal", None);
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["state"]["output"]["mode"], "normal");
        assert_eq!(v["state"]["output"]["mix_enabled"], true);
        assert_eq!(v["state"]["graphics"][0]["taken"], false);
        let (s, _) = http.post("/api/v1/graphics/logo/toggle", None);
        assert_eq!(s, 200);
        assert_eq!(http.get("/api/v1/graphics/logo").1["taken"], true);

        // Sources: the stand-in core (like the real one before M4-07) says not
        // available; the API says so instead of pretending.
        let (_, v) = http.get("/api/v1/channels/1/sources");
        assert_eq!(v["available"], false);
        let (s, v, _) = http.call(
            "PUT",
            "/api/v1/channels/1/source",
            Some("{\"name\":\"cam 2\"}"),
            Some(TOKEN),
        );
        assert_eq!(s, 503, "{v}");
        assert_eq!(v["error"]["code"], "not_available", "{v}");

        // SEEN (key 24) and the event log.
        let (_, v) = http.post("/api/v1/alarms/ack", None);
        assert_eq!(v["state"]["alarms"]["unseen"], 0);
        let (_, ev) = http.get("/api/v1/events");
        let kinds: Vec<&str> = ev
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        for k in ["show", "take", "clean", "normal", "gate", "render", "vcore"] {
            assert!(kinds.contains(&k), "{kinds:?} lacks {k}");
        }
        // Metrics and misc.
        let (s, _, head) = http.call("GET", "/api/v1/metrics", None, Some(TOKEN));
        assert_eq!(s, 200);
        assert!(head.contains("text/plain"));
        assert_eq!(http.get("/api/v1/nope").0, 404);
        assert_eq!(http.call("OPTIONS", "/api/v1/take", None, None).0, 204);
        // WebSocket ping is answered.
        ws.ping();

        // Keep-alive: two requests on one connection.
        {
            let mut s = TcpStream::connect(&http.addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let one =
                format!("GET /health HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\n\r\n");
            s.write_all(one.as_bytes()).unwrap();
            s.write_all(one.replace("GET /health", "GET /api/v1/output").as_bytes())
                .unwrap();
            let mut r = BufReader::new(s);
            let mut statuses = 0;
            let mut line = String::new();
            let start = Instant::now();
            while statuses < 2 && start.elapsed() < Duration::from_secs(5) {
                line.clear();
                if r.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                if line.starts_with("HTTP/1.1 200") {
                    statuses += 1;
                }
            }
            assert_eq!(statuses, 2);
        }

        // The core saw exactly the mix commands, in order (CLEAN re-asserts
        // MIX_DISABLE even when the state did not change), plus the select.
        let seen = core.join().unwrap();
        let non_status: Vec<(u8, Option<String>)> = seen
            .into_iter()
            .filter(|(c, _)| *c != command::STATUS)
            .collect();
        assert_eq!(
            non_status,
            vec![
                (command::MIX_DISABLE, None),
                (command::MIX_DISABLE, None),
                (command::MIX_ENABLE, None),
                (command::LIST_SOURCES, None),
                (command::SELECT_SOURCE, Some("cam 2".to_owned())),
            ]
        );
        // With the core gone, the alarm appears and CLEAN still clears the scene.
        wait_until(
            || http.get("/api/v1/channels/1").1["video_core"]["connected"] == false,
            "core gone",
        );
        let (s, v) = http.post("/api/v1/output/clean", None);
        assert_eq!(s, 200);
        assert!(
            v["video_core"]
                .as_str()
                .unwrap()
                .starts_with("mix disable not confirmed")
        );
        assert_eq!(v["state"]["output"]["mode"], "clean");
        msgs.clear();
        wait_until(
            || {
                let _ = render.recv(&mut msgs);
                msgs.iter().any(|m| {
                    m.kind == MsgKind::SCENE_SNAPSHOT
                        && from_slice::<SceneSnapshot>(&m.payload)
                            .map(|s| s.graphics.iter().all(|g| !g.taken))
                            .unwrap_or(false)
                })
            },
            "clean scene",
        );
        let (s, v) = http.post("/api/v1/output/normal", None);
        assert_eq!(s, 503);
        assert_eq!(v["error"]["code"], "video_core_unavailable");

        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    #[test]
    fn bad_requests_are_refused_cleanly() {
        let fx = Fixture::new("bad");
        let hub = Hub::new(Control::new(0), None, None, Some(fx.p("shows")));
        let mut server = Server::start(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                token: None,
                cors_origins: Vec::new(),
                shm_prefix: None,
                state_file: None,
                state_token: None,
                state_write_tokens: true,
                reassert_clean: false,
            },
            hub,
        )
        .unwrap();
        let addr = server.local_addr.to_string();
        let raw = |bytes: &[u8]| -> String {
            let mut s = TcpStream::connect(&addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s.write_all(bytes).unwrap();
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        };
        assert!(raw(b"GET / HTTP/1.0\r\n\r\n").starts_with("HTTP/1.1 505"));
        assert!(raw(b"BREW /api/v1/health HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 400"));
        assert!(
            raw(b"POST /api/v1/take HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n")
                .starts_with("HTTP/1.1 411")
        );
        assert!(raw(b"GET /api/v1/events HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 12\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").starts_with("HTTP/1.1 400"));
        assert!(raw(b"GET /elsewhere HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404"));
        // No token configured: open on loopback.
        assert!(raw(b"GET /health HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 200"));
        // The autoload path of the binary is the same loader: a good show loads.
        let show = notele_api::show::load_show(&fx.p("shows/test.toml")).unwrap();
        assert_eq!(show.graphics[0].name, "logo");
        assert_eq!(show.images[0].height, 2);
        assert_eq!(
            Path::new(&show.images[0].path).file_name().unwrap(),
            "i.png"
        );
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// Review r6 N4: no commit token exists while NORMAL's MIX_ENABLE is
    /// still in flight, even after another request's change (a show load)
    /// was saved meanwhile; once the core has answered, the resulting state
    /// is handed out, saved and committed.
    #[test]
    fn no_token_vouches_while_an_output_change_is_pending() {
        use notele_api::api::Step;
        use notele_api::live::{CommitGuard, LiveTrack, Saved, StateSaver, committed_state};
        use notele_api::state::OutputMode;
        let fx = Fixture::new("pending-normal");
        std::fs::create_dir_all(fx.p("tok")).unwrap();
        let (p, t) = (fx.p("state.json"), fx.p("tok/state.commit"));
        let g = std::sync::Arc::new(CommitGuard::new(&p, t.clone(), true));
        let mut sv = StateSaver::new(p.clone(), Some(g.clone()));
        let req = |path: &str| notele_api::http::Request {
            method: "POST".into(),
            path: format!("/api/v1{path}"),
            query: vec![],
            headers: vec![],
            body: b"{}".to_vec(),
        };
        let mut c = Control::new(0);
        c.clean(1);
        let mut h = Hub::new(c, None, None, Some(fx.p("shows")));
        h.live = Some(LiveTrack::with_guard(g.clone()));
        let (g1, s) = h.live_change(1).unwrap();
        assert_eq!(sv.save(g1, &s), Ok(Saved::Committed));
        assert_eq!(
            committed_state(&p, &t).unwrap().unwrap().output,
            OutputMode::Clean
        );
        // NORMAL: its state step, then (held) its core turn.
        let Step::Core { pending, ticket } = h.begin(&req("/output/normal"), "/output/normal", 2)
        else {
            panic!("NORMAL has a core step");
        };
        let held = h.live_change(2).unwrap();
        assert!(!t.exists(), "NORMAL's begin unlinks the token");
        assert_eq!(g.pending_ops(), 1);
        // Another request meanwhile: a show load, handed out and saved.
        let load = h.begin(&req("/shows/test/load"), "/shows/test/load", 3);
        assert!(matches!(load, Step::Done(ref r, _) if r.status == 200));
        let (g3, s) = h.live_change(3).unwrap();
        assert!(g3 > held.0);
        assert_eq!(
            sv.save(g3, &s),
            Ok(Saved::Deferred),
            "N4: committed while MIX_ENABLE is in flight"
        );
        assert!(
            !t.exists(),
            "N4: a token exists before the held MIX_ENABLE reached the core"
        );
        // The core answers; the completion is announced and handed out.
        drop(ticket);
        let (r, _) = h.finish(pending, Ok(notele_ipc::vcore::Reply::new(1, 0)), 4);
        assert_eq!(r.status, 200);
        assert_eq!(g.pending_ops(), 0);
        let (g4, s) = h
            .live_change(4)
            .expect("the completion hands its state out");
        assert!(g4 > g3);
        assert_eq!(sv.save(g4, &s), Ok(Saved::Committed));
        let saved = committed_state(&p, &t).unwrap().unwrap();
        assert_eq!(saved.output, OutputMode::Normal);
        assert_eq!(saved.show.map(|s| s.name).as_deref(), Some("E2E"));
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// D-068 i, SPEC §15 C1: with `[state] file`, every TAKE and CLEAN is on
    /// disk when its reply arrives, and a control started again on the same
    /// show gets the take back, not held by the GPU watch.
    #[test]
    fn the_live_state_is_saved_before_the_reply_and_restored_at_start() {
        let fx = Fixture::new("state");
        let state = fx.p("state.json");
        std::fs::create_dir_all(fx.p("tok")).unwrap();
        let token = fx.p("tok/state.commit");
        let start = |restore: bool| {
            let mut control = Control::new(0);
            let show = notele_api::show::load_show(&fx.p("shows/test.toml")).unwrap();
            control.load_show(0, show, None).unwrap();
            let mut track = None;
            if restore {
                let r = notele_api::live::restore(&mut control, &state, &token, 1);
                assert!(matches!(r, notele_api::live::Restore::Restored(_)), "{r:?}");
                let mut t = notele_api::live::LiveTrack::default();
                t.settle(&control);
                track = Some(t);
            }
            let mut hub = Hub::new(control, None, None, Some(fx.p("shows")));
            hub.live = track;
            Server::start(
                ServerConfig {
                    bind: "127.0.0.1:0".parse().unwrap(),
                    token: Some(TOKEN.to_owned()),
                    cors_origins: Vec::new(),
                    shm_prefix: None,
                    state_file: Some(state.clone()),
                    state_token: Some(token.clone()),
                    state_write_tokens: true,
                    reassert_clean: false,
                },
                hub,
            )
            .unwrap()
        };
        let read = || -> Value {
            serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap()
        };
        let mut server = start(false);
        let http = Http {
            addr: server.local_addr.to_string(),
        };
        // The state control starts in is written at once (nothing taken).
        wait_until(|| state.is_file(), "the first state file");
        assert_eq!(read()["taken"], serde_json::json!([]));
        assert_eq!(read()["show"], "E2E");
        // TAKE: on disk when the reply is.
        let (s, v) = http.post("/api/v1/graphics/logo/take", None);
        assert_eq!(s, 200, "{v}");
        assert_eq!(read()["taken"], serde_json::json!([1001]));
        assert_eq!(read()["output"], "normal");
        // And committed: the token vouches for exactly that file.
        let committed = notele_api::live::committed_state(&state, &token)
            .unwrap()
            .unwrap();
        assert_eq!(committed.taken, [1001]);
        server.stop();
        drop(server);
        // A restarted control on the same show: the logo is still taken.
        let mut server = start(true);
        let http = Http {
            addr: server.local_addr.to_string(),
        };
        let (_, v) = http.get("/api/v1/graphics");
        assert_eq!(v[0]["taken"], true, "{v}");
        let (_, alarms) = http.get("/api/v1/alarms");
        assert!(
            !alarms.to_string().contains("state_not_restored"),
            "{alarms}"
        );
        // CLEAN (no core here: noted, never refused) is saved too.
        let (s, v) = http.post("/api/v1/output/clean", None);
        assert_eq!(s, 200, "{v}");
        assert_eq!(read()["output"], "clean");
        assert_eq!(read()["taken"], serde_json::json!([]));
        let committed = notele_api::live::committed_state(&state, &token)
            .unwrap()
            .unwrap();
        assert_eq!(committed.output, notele_api::state::OutputMode::Clean);
        // No partial or temporary file is left beside it.
        let names: Vec<String> = std::fs::read_dir(fx.dir.clone())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("state"))
            .collect();
        assert_eq!(names, ["state.json"]);
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// Round 7 (found on the first-use workstation, clean-restore round 2):
    /// a control that restored a CLEAN and reasserted it to the core, then
    /// had NORMAL and CLEAN pressed (the rig's sequence), must leave a
    /// commit token vouching for CLEAN, so the next restart restores it.
    #[test]
    fn a_clean_pressed_after_a_restored_clean_is_committed() {
        use notele_api::live::{
            CommitGuard, LiveState, LiveTrack, Restore, StateSaver, committed_state, restore,
        };
        use notele_api::state::OutputMode;
        let fx = Fixture::new("restored-clean");
        std::fs::create_dir_all(fx.p("tok")).unwrap();
        let (state, token) = (fx.p("state.json"), fx.p("tok/state.commit"));
        let vsock = fx.p("sock/video.sock");
        let core = fake_core(
            Listener::bind(&vsock).unwrap(),
            3,
            Duration::from_millis(20),
        );
        let load = || {
            let mut c = Control::new(0);
            c.load_show(
                0,
                notele_api::show::load_show(&fx.p("shows/test.toml")).unwrap(),
                None,
            )
            .unwrap();
            c
        };
        // The previous run committed CLEAN.
        {
            let mut c = load();
            c.clean(0);
            let g = std::sync::Arc::new(CommitGuard::new(&state, token.clone(), true));
            g.publish(1).unwrap();
            StateSaver::new(state.clone(), Some(g))
                .save(1, &LiveState::of(&c))
                .unwrap();
        }
        // This run restores it, as notele-control does.
        let mut control = load();
        assert!(matches!(
            restore(&mut control, &state, &token, 1),
            Restore::Restored(_)
        ));
        assert_eq!(control.output(), OutputMode::Clean);
        let mut track = LiveTrack::default();
        track.settle(&control);
        let mut hub = Hub::new(
            control,
            Some(VcoreClient::new(&vsock)),
            None,
            Some(fx.p("shows")),
        );
        hub.live = Some(track);
        let mut server = Server::start(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                token: Some(TOKEN.to_owned()),
                cors_origins: Vec::new(),
                shm_prefix: None,
                state_file: Some(state.clone()),
                state_token: Some(token.clone()),
                state_write_tokens: true,
                reassert_clean: true,
            },
            hub,
        )
        .unwrap();
        let http = Http {
            addr: server.local_addr.to_string(),
        };
        // The reassertion's state is committed by the poll loop's retry.
        wait_until(
            || committed_state(&state, &token).is_ok_and(|s| s.is_some()),
            "the reasserted CLEAN committed",
        );
        let (s, v) = http.post("/api/v1/output/normal", None);
        assert_eq!(s, 200, "{v}");
        let committed = committed_state(&state, &token);
        assert!(
            matches!(committed, Ok(Some(ref s)) if s.output == OutputMode::Normal),
            "NORMAL after a restored CLEAN left no valid commit token: {committed:?}"
        );
        let (s, v) = http.post("/api/v1/output/clean", None);
        assert_eq!(s, 200, "{v}");
        let committed = committed_state(&state, &token);
        assert!(
            matches!(committed, Ok(Some(ref s)) if s.output == OutputMode::Clean),
            "a CLEAN pressed after a restored CLEAN left no valid commit token: {committed:?}"
        );
        let _ = core.join();
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// Review r3 F2: a restored CLEAN is sent to the core again before any
    /// request's core command. A NORMAL pressed while that MIX_DISABLE is
    /// still in flight (the core answers slowly) is served after it: the core
    /// ends with the mix enabled and control in NORMAL.
    #[test]
    fn a_normal_pressed_during_start_up_comes_after_the_restored_clean() {
        let fx = Fixture::new("f2");
        let vsock = fx.p("sock/video.sock");
        let core = fake_core(
            Listener::bind(&vsock).unwrap(),
            2,
            Duration::from_millis(200),
        );
        let mut control = Control::new(0);
        let show = notele_api::show::load_show(&fx.p("shows/test.toml")).unwrap();
        control.load_show(0, show, None).unwrap();
        // What a restored CLEAN leaves.
        control.clean(0);
        let hub = Hub::new(
            control,
            Some(VcoreClient::new(&vsock)),
            None,
            Some(fx.p("shows")),
        );
        let mut server = Server::start(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                token: Some(TOKEN.to_owned()),
                cors_origins: Vec::new(),
                shm_prefix: None,
                state_file: None,
                state_token: None,
                state_write_tokens: true,
                reassert_clean: true,
            },
            hub,
        )
        .unwrap();
        let http = Http {
            addr: server.local_addr.to_string(),
        };
        let (s, v) = http.post("/api/v1/output/normal", None);
        assert_eq!(s, 200, "{v}");
        let seen = core.join().unwrap();
        let cmds: Vec<u8> = seen
            .iter()
            .map(|(c, _)| *c)
            .filter(|c| *c != command::STATUS)
            .collect();
        assert_eq!(
            cmds,
            [command::MIX_DISABLE, command::MIX_ENABLE],
            "F2: the restored CLEAN's disable must reach the core before the NORMAL's enable"
        );
        let (_, o) = http.get("/api/v1/output");
        assert_eq!(o["mode"], "normal", "{o}");
        assert_eq!(o["mix_enabled"], true, "{o}");
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// Review round 1 F1: on the default token-less loopback bind, a web
    /// page open in a browser on the control host must not be able to drive
    /// the API or read the event socket. Browsers send `Origin` on every
    /// cross-origin request, every POST and every WebSocket upgrade; the
    /// server refuses any `Origin` not in `cors_origins` and never answers
    /// `Access-Control-Allow-Origin: *`. Companion and curl send no
    /// `Origin` and are unaffected.
    #[test]
    fn foreign_origins_are_refused_before_anything_else() {
        let fx = Fixture::new("origin");
        let hub = Hub::new(Control::new(0), None, None, Some(fx.p("shows")));
        let mut server = Server::start(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                token: None,
                cors_origins: vec!["http://localhost:8000".to_owned()],
                shm_prefix: None,
                state_file: None,
                state_token: None,
                state_write_tokens: true,
                reassert_clean: false,
            },
            hub,
        )
        .unwrap();
        let http = Http {
            addr: server.local_addr.to_string(),
        };
        let header = |head: &str, name: &str| -> Option<String> {
            head.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
            })
        };
        // Companion-shaped: no Origin, no token needed on loopback; no CORS
        // header comes back (there is no `*` any more).
        let (s, v, head) = http.call_with("POST", "/api/v1/shows/test/load", None, &[]);
        assert_eq!(s, 200, "{v}");
        assert!(
            header(&head, "access-control-allow-origin").is_none(),
            "{head}"
        );
        let rev = v["revision"].as_u64().unwrap();

        let evil = [("Origin", "http://evil.example")];
        // Preflight from a foreign page: refused, no allow headers.
        let (s, v, head) = http.call_with("OPTIONS", "/api/v1/take", None, &evil);
        assert_eq!(s, 403, "{head}");
        assert_eq!(v["error"]["code"], "forbidden_origin");
        assert!(
            header(&head, "access-control-allow-origin").is_none(),
            "{head}"
        );
        // The fetch() a page would send (JSON body, so it needs the
        // preflight anyway): refused, nothing taken.
        let (s, v, _) = http.call_with("POST", "/api/v1/take", Some("{}"), &evil);
        assert_eq!(s, 403, "{v}");
        assert_eq!(v["error"]["code"], "forbidden_origin");
        let (_, g, _) = http.call_with("GET", "/api/v1/graphics", None, &[]);
        assert!(
            g.as_array().unwrap().iter().all(|g| g["taken"] == false),
            "{g}"
        );
        assert_eq!(
            http.call_with("GET", "/api/v1/state", None, &[]).1["revision"],
            rev
        );
        // The no-preflight form (text/plain) and a GET are refused the same.
        let (s, _, _) = http.call_with(
            "POST",
            "/api/v1/out",
            Some("{}"),
            &[
                ("Origin", "http://evil.example"),
                ("Content-Type", "text/plain"),
            ],
        );
        assert_eq!(s, 403);
        assert_eq!(http.call_with("GET", "/api/v1/state", None, &evil).0, 403);
        // `null` (a file: page) is foreign too.
        assert_eq!(
            http.call_with("POST", "/api/v1/take", None, &[("Origin", "null")])
                .0,
            403
        );
        // The event socket upgrade from a foreign page: refused, no 101.
        {
            let mut s = TcpStream::connect(&http.addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s.write_all(b"GET /api/v1/events HTTP/1.1\r\nHost: x\r\nOrigin: http://evil.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out);
            let text = String::from_utf8_lossy(&out);
            assert!(text.starts_with("HTTP/1.1 403"), "{text}");
        }
        // A listed origin (the future web app): allowed, echoed, never `*`;
        // the match ignores ASCII case; a different port is another origin.
        let ok = [("Origin", "http://localhost:8000")];
        let (s, v, head) = http.call_with("OPTIONS", "/api/v1/take", None, &ok);
        assert_eq!(s, 204, "{v}");
        assert_eq!(
            header(&head, "access-control-allow-origin").as_deref(),
            Some("http://localhost:8000")
        );
        assert_eq!(
            header(&head, "access-control-allow-headers").as_deref(),
            Some("Authorization, Content-Type")
        );
        let (s, v, head) = http.call_with("POST", "/api/v1/take", Some("{}"), &ok);
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["state"]["graphics"][0]["taken"], true);
        assert_eq!(
            header(&head, "access-control-allow-origin").as_deref(),
            Some("http://localhost:8000")
        );
        assert_eq!(header(&head, "vary").as_deref(), Some("Origin"));
        assert_eq!(
            http.call_with(
                "POST",
                "/api/v1/out",
                None,
                &[("Origin", "HTTP://LocalHost:8000")]
            )
            .0,
            200
        );
        assert_eq!(
            http.call_with(
                "POST",
                "/api/v1/out",
                None,
                &[("Origin", "http://localhost:8001")]
            )
            .0,
            403
        );
        // A listed origin may open the event socket.
        {
            let mut s = TcpStream::connect(&http.addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s.write_all(b"GET /api/v1/events HTTP/1.1\r\nHost: x\r\nOrigin: http://localhost:8000\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
            let mut r = BufReader::new(s);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            assert!(line.starts_with("HTTP/1.1 101"), "{line}");
        }
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// A core socket that accepts connections and never answers (the
    /// jammed-core case CLEAN exists for). Keeps the connections open until
    /// dropped.
    struct HungCore {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl HungCore {
        fn start(listener: Listener) -> HungCore {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = stop.clone();
            let thread = std::thread::spawn(move || {
                let mut conns: Vec<Conn> = Vec::new();
                let mut sink = Vec::new();
                while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                    while let Ok(Some(c)) = listener.accept() {
                        conns.push(c);
                    }
                    // Read and drop whatever arrives; never reply.
                    for c in &mut conns {
                        sink.clear();
                        let _ = c.recv(&mut sink);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            HungCore {
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for HungCore {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Review round 1 F2: with a core that accepts and never answers, CLEAN
    /// must still reach the render within a frame and must not hold up
    /// other requests. On aed1ed6 the all-out scene left control only after
    /// the 500 ms core timeout (0.5 to 1.0 s measured) and `GET /health`
    /// queued behind it (0.9 s). Here the render must have the all-out
    /// snapshot well under 50 ms after the request is sent, `/health` must
    /// answer meanwhile, and the CLEAN reply itself still waits for the
    /// core's verdict (not confirmed).
    #[test]
    fn clean_reaches_the_render_before_a_stalled_core_answers() {
        let fx = Fixture::new("hung");
        let vsock = fx.p("sock/video.sock");
        let rsock = fx.p("sock/render.sock");
        let core = HungCore::start(Listener::bind(&vsock).unwrap());
        let hub = Hub::new(
            Control::new(0),
            Some(VcoreClient::new(&vsock)),
            Some(RenderLink::bind(&rsock).unwrap()),
            Some(fx.p("shows")),
        );
        let mut server = Server::start(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                token: None,
                cors_origins: Vec::new(),
                shm_prefix: None,
                state_file: None,
                state_token: None,
                state_write_tokens: true,
                reassert_clean: false,
            },
            hub,
        )
        .unwrap();
        let http = Http {
            addr: server.local_addr.to_string(),
        };
        let post = |path: &str| http.call_with("POST", path, None, &[]);
        let (s, v, _) = post("/api/v1/shows/test/load");
        assert_eq!(s, 200, "{v}");
        let mut render = Conn::connect(&rsock).unwrap();
        let mut msgs = Vec::new();
        wait_until(
            || {
                let _ = render.recv(&mut msgs);
                msgs.iter().any(|m| m.kind == MsgKind::SCENE_SNAPSHOT)
            },
            "scene on connect",
        );
        // TAKE needs no core; the render sees the graphic taken.
        let (s, v, _) = post("/api/v1/take");
        assert_eq!(s, 200, "{v}");
        let rev_taken = v["revision"].as_u64().unwrap();
        msgs.clear();
        wait_until(
            || {
                let _ = render.recv(&mut msgs);
                msgs.iter().any(|m| {
                    m.kind == MsgKind::SCENE_SNAPSHOT
                        && from_slice::<SceneSnapshot>(&m.payload)
                            .map(|s| s.revision == rev_taken && s.graphics[0].taken)
                            .unwrap_or(false)
                })
            },
            "taken scene",
        );
        // Let the poller hit the stalled core at least once, so its 500 ms
        // status round trips are in flight (they hold the client lock,
        // never the hub).
        std::thread::sleep(Duration::from_millis(150));

        // CLEAN from another thread (it will wait for the core's timeout);
        // time the render's all-out snapshot from the moment it is sent.
        let addr = http.addr.clone();
        let t_sent = Instant::now();
        let clean = std::thread::spawn(move || {
            let h = Http { addr };
            let t0 = Instant::now();
            let (s, v, _) = h.call_with("POST", "/api/v1/output/clean", None, &[]);
            (s, v, t0.elapsed())
        });
        msgs.clear();
        let mut t_render = None;
        while t_sent.elapsed() < Duration::from_secs(3) {
            let _ = render.recv(&mut msgs);
            if msgs.iter().any(|m| {
                m.kind == MsgKind::SCENE_SNAPSHOT
                    && from_slice::<SceneSnapshot>(&m.payload)
                        .map(|s| s.graphics.iter().all(|g| !g.taken))
                        .unwrap_or(false)
            }) {
                t_render = Some(t_sent.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let t_render = t_render.expect("the render never got the all-out scene");
        eprintln!("all-out scene reached the render {t_render:?} after CLEAN was sent");
        assert!(
            t_render < Duration::from_millis(50),
            "all-out scene reached the render after {t_render:?}; the core's 500 ms timeout must not be in the way"
        );
        // Meanwhile a read does not queue behind the core round trip.
        let t0 = Instant::now();
        let (s, h, _) = http.call_with("GET", "/api/v1/health", None, &[]);
        let t_health = t0.elapsed();
        assert_eq!(s, 200, "{h}");
        assert!(
            t_health < Duration::from_millis(100),
            "GET /health took {t_health:?} during a CLEAN against a stalled core"
        );
        // The CLEAN reply: 200, clean, the core not confirmed, and it did
        // wait for the core's timeout (the stall was real).
        let (s, v, t_clean) = clean.join().unwrap();
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["state"]["output"]["mode"], "clean");
        assert!(
            v["video_core"]
                .as_str()
                .unwrap()
                .starts_with("mix disable not confirmed"),
            "{v}"
        );
        assert!(
            t_clean >= Duration::from_millis(400),
            "CLEAN answered in {t_clean:?}: the stand-in core must have answered, which it never should"
        );
        // NORMAL is refused while the core stalls; the state stays clean.
        let (s, v, _) = post("/api/v1/output/normal");
        assert_eq!(s, 503, "{v}");
        assert_eq!(v["error"]["code"], "video_core_unavailable");
        assert_eq!(
            http.call_with("GET", "/api/v1/output", None, &[]).1["mode"],
            "clean"
        );
        drop(core);
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// Core commands leave the hub lock but keep request order: a CLEAN
    /// followed at once by a NORMAL reaches a slow core as MIX_DISABLE then
    /// MIX_ENABLE, and the state ends normal with the mix on.
    #[test]
    fn core_commands_keep_request_order_across_threads() {
        let fx = Fixture::new("order");
        let vsock = fx.p("sock/video.sock");
        let core = fake_core(
            Listener::bind(&vsock).unwrap(),
            4,
            Duration::from_millis(150),
        );
        let hub = Hub::new(
            Control::new(0),
            Some(VcoreClient::new(&vsock)),
            None,
            Some(fx.p("shows")),
        );
        let mut server = Server::start(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                token: None,
                cors_origins: Vec::new(),
                shm_prefix: None,
                state_file: None,
                state_token: None,
                state_write_tokens: true,
                reassert_clean: false,
            },
            hub,
        )
        .unwrap();
        let http = Http {
            addr: server.local_addr.to_string(),
        };
        let (s, v, _) = http.call_with("POST", "/api/v1/shows/test/load", None, &[]);
        assert_eq!(s, 200, "{v}");
        wait_until(
            || {
                http.call_with("GET", "/api/v1/channels/1", None, &[]).1["video_core"]["connected"]
                    == true
            },
            "video core",
        );
        // Two rounds of CLEAN then NORMAL, each pair sent 20 ms apart from
        // two threads while the core takes 150 ms per mix reply.
        for _ in 0..2 {
            let a = http.addr.clone();
            let clean = std::thread::spawn(move || {
                Http { addr: a }.call_with("POST", "/api/v1/output/clean", None, &[])
            });
            std::thread::sleep(Duration::from_millis(20));
            let b = http.addr.clone();
            let normal = std::thread::spawn(move || {
                Http { addr: b }.call_with("POST", "/api/v1/output/normal", None, &[])
            });
            let (s, v, _) = clean.join().unwrap();
            assert_eq!(s, 200, "{v}");
            assert_eq!(v["video_core"], "ok");
            let (s, v, _) = normal.join().unwrap();
            assert_eq!(s, 200, "{v}");
            assert_eq!(v["state"]["output"]["mode"], "normal");
            assert_eq!(v["state"]["output"]["mix_enabled"], true);
        }
        let seen: Vec<u8> = core
            .join()
            .unwrap()
            .into_iter()
            .map(|(c, _)| c)
            .filter(|c| *c != command::STATUS)
            .collect();
        assert_eq!(
            seen,
            vec![
                command::MIX_DISABLE,
                command::MIX_ENABLE,
                command::MIX_DISABLE,
                command::MIX_ENABLE
            ]
        );
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// What [`clean_start`] hands back: the fixture, the server, a client
    /// and the stand-in core's command log.
    type Started = (
        Fixture,
        Server,
        Http,
        std::thread::JoinHandle<Vec<(u8, Option<String>)>>,
    );

    /// Starts a server on a stand-in core that takes `delay` per mix reply,
    /// loads the show and presses CLEAN once (the starting point for the
    /// NORMAL-then-CLEAN rounds).
    fn clean_start(name: &str, commands: usize, delay: Duration) -> Started {
        let fx = Fixture::new(name);
        let vsock = fx.p("sock/video.sock");
        let core = fake_core(Listener::bind(&vsock).unwrap(), commands, delay);
        let hub = Hub::new(
            Control::new(0),
            Some(VcoreClient::new(&vsock)),
            None,
            Some(fx.p("shows")),
        );
        let server = Server::start(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                token: None,
                cors_origins: Vec::new(),
                shm_prefix: None,
                state_file: None,
                state_token: None,
                state_write_tokens: true,
                reassert_clean: false,
            },
            hub,
        )
        .unwrap();
        let http = Http {
            addr: server.local_addr.to_string(),
        };
        let (s, v, _) = http.call_with("POST", "/api/v1/shows/test/load", None, &[]);
        assert_eq!(s, 200, "{v}");
        wait_until(
            || {
                http.call_with("GET", "/api/v1/channels/1", None, &[]).1["video_core"]["connected"]
                    == true
            },
            "video core",
        );
        let (s, v, _) = http.call_with("POST", "/api/v1/output/clean", None, &[]);
        assert_eq!(s, 200, "{v}");
        (fx, server, http, core)
    }

    /// NORMAL, then CLEAN `gap` later from another thread; returns both
    /// replies.
    fn normal_then_clean(http: &Http, gap: Duration) -> ((u16, Value), (u16, Value)) {
        let a = http.addr.clone();
        let normal = std::thread::spawn(move || {
            Http { addr: a }.call_with("POST", "/api/v1/output/normal", None, &[])
        });
        std::thread::sleep(gap);
        let b = http.addr.clone();
        let clean = std::thread::spawn(move || {
            Http { addr: b }.call_with("POST", "/api/v1/output/clean", None, &[])
        });
        let (ns, nv, _) = normal.join().unwrap();
        let (cs, cv, _) = clean.join().unwrap();
        ((ns, nv), (cs, cv))
    }

    /// After NORMAL-then-CLEAN the operator's last press was CLEAN: every
    /// surface reads clean, the mix is off with no `mix_disabled` alarm,
    /// and TAKE is refused.
    fn assert_clean_everywhere(http: &Http) {
        let (_, out, _) = http.call_with("GET", "/api/v1/output", None, &[]);
        assert_eq!(out["mode"], "clean", "{out}");
        wait_until(
            || http.call_with("GET", "/api/v1/output", None, &[]).1["mix_enabled"] == false,
            "mix disabled at the core",
        );
        let (_, a, _) = http.call_with("GET", "/api/v1/alarms", None, &[]);
        assert!(
            a["alarms"]
                .as_array()
                .unwrap()
                .iter()
                .all(|x| x["code"] != "mix_disabled"),
            "{a}"
        );
        let (s, v, _) = http.call_with("POST", "/api/v1/take", None, &[]);
        assert_eq!(s, 409, "{v}");
        assert_eq!(v["error"]["code"], "clean_on");
    }

    /// The reverse of the order test: a NORMAL still waiting for a slow
    /// core must not override a CLEAN pressed after it (review r2 F3). The
    /// core sees ENABLE then DISABLE; CLEAN's reply reads clean; NORMAL is
    /// answered 409 `superseded_by_clean`.
    #[test]
    fn a_clean_pressed_during_a_pending_normal_wins() {
        let (fx, mut server, http, core) =
            clean_start("normal-clean", 5, Duration::from_millis(150));
        for _ in 0..2 {
            let ((ns, nv), (cs, cv)) = normal_then_clean(&http, Duration::from_millis(20));
            assert_eq!(cs, 200, "{cv}");
            assert_eq!(cv["state"]["output"]["mode"], "clean", "{cv}");
            assert_eq!(cv["video_core"], "ok");
            assert_eq!(ns, 409, "{nv}");
            assert_eq!(nv["error"]["code"], "superseded_by_clean", "{nv}");
            assert_clean_everywhere(&http);
        }
        let seen: Vec<u8> = core
            .join()
            .unwrap()
            .into_iter()
            .map(|(c, _)| c)
            .filter(|c| *c != command::STATUS)
            .collect();
        assert_eq!(
            seen,
            vec![
                command::MIX_DISABLE,
                command::MIX_ENABLE,
                command::MIX_DISABLE,
                command::MIX_ENABLE,
                command::MIX_DISABLE
            ]
        );
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }

    /// The same at a healthy core's speed and presses 3 ms apart: whether
    /// the CLEAN lands before or after the NORMAL's core reply, the last
    /// press wins.
    #[test]
    fn a_clean_right_after_a_normal_wins_at_core_speed() {
        let rounds = 5;
        let (fx, mut server, http, core) = clean_start(
            "normal-clean-fast",
            1 + 2 * rounds,
            Duration::from_millis(10),
        );
        for _ in 0..rounds {
            let ((ns, nv), (cs, cv)) = normal_then_clean(&http, Duration::from_millis(3));
            assert_eq!(cs, 200, "{cv}");
            assert_eq!(cv["state"]["output"]["mode"], "clean", "{cv}");
            // NORMAL either completed before the CLEAN began (200) or was
            // superseded by it (409); never anything else.
            match ns {
                200 => assert_eq!(nv["state"]["output"]["mode"], "normal", "{nv}"),
                409 => assert_eq!(nv["error"]["code"], "superseded_by_clean", "{nv}"),
                _ => panic!("NORMAL answered {ns}: {nv}"),
            }
            assert_clean_everywhere(&http);
        }
        let seen: Vec<u8> = core
            .join()
            .unwrap()
            .into_iter()
            .map(|(c, _)| c)
            .filter(|c| *c != command::STATUS)
            .collect();
        let mut want = vec![command::MIX_DISABLE];
        for _ in 0..rounds {
            want.extend([command::MIX_ENABLE, command::MIX_DISABLE]);
        }
        assert_eq!(seen, want);
        server.stop();
        let _ = std::fs::remove_dir_all(&fx.dir);
    }
}
