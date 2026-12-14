//! The annotator's local web server: one page, the chosen frames, and a
//! small JSON API (std only, no HTTP crate). It binds to the loopback
//! interface only, answers one request at a time, and refuses requests
//! whose `Host` is not this server (DNS rebinding) and JSON posts without
//! a JSON content type (cross-site form posts). On a remote machine,
//! forward the port over ssh.
//!
//! Routes: `GET /` (the page), `GET /api/session` (clip, frames, markings
//! with their stripes and arcs, current annotations), `GET /frame/<n>.bmp`,
//! `POST /api/snap` (`curved` for an arc marking), `POST /api/candidates`
//! (where two markings cross, for `which`, card M2-13a), `POST /api/save`
//! (validate, then write the file atomically), `POST /api/quit`.

use super::check::{FieldIndex, class_name, validate};
use super::clip::ClipSource;
use super::format::{self, Annotations};
use super::snap::{self, Luma};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

const PAGE: &str = include_str!("ui.html");
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Everything one annotation session serves.
pub struct Session {
    pub clip: ClipSource,
    pub idx: FieldIndex,
    pub out: PathBuf,
    pub frames: Vec<u32>,
    pub luma: BTreeMap<u32, Luma>,
    pub bmp: BTreeMap<u32, Vec<u8>>,
    pub ann: Annotations,
}

struct Request {
    method: String,
    path: String,
    host: String,
    content_type: String,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    let mut total = 0;
    let mut lines = Vec::new();
    loop {
        head.clear();
        let n = reader
            .read_line(&mut head)
            .map_err(|e| format!("reading request: {e}"))?;
        total += n;
        if n == 0 || total > MAX_HEADER_BYTES {
            return Err("request header too long or connection closed".into());
        }
        let line = head.trim_end_matches(['\r', '\n']).to_owned();
        if line.is_empty() {
            break;
        }
        lines.push(line);
    }
    let first = lines.first().ok_or("empty request")?;
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut host = String::new();
    let mut content_type = String::new();
    let mut length = 0usize;
    for l in &lines[1..] {
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "host" => host = v.to_owned(),
                "content-type" => content_type = v.to_ascii_lowercase(),
                "content-length" => length = v.parse().map_err(|_| "bad content-length")?,
                _ => {}
            }
        }
    }
    if length > MAX_BODY_BYTES {
        return Err("request body too large".into());
    }
    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .map_err(|e| format!("reading request body: {e}"))?;
    Ok(Request {
        method,
        path,
        host,
        content_type,
        body,
    })
}

fn respond(stream: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn respond_json(stream: &mut TcpStream, v: &Value) {
    respond(
        stream,
        "200 OK",
        "application/json",
        v.to_string().as_bytes(),
    );
}

/// Host header values this server accepts.
fn allowed_hosts(port: u16) -> Vec<String> {
    vec![
        format!("localhost:{port}"),
        format!("{}:{port}", Ipv4Addr::LOCALHOST),
    ]
}

impl Session {
    fn session_json(&self) -> Value {
        let markings: Vec<Value> = self
            .idx
            .markings
            .iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "label": m.label,
                    "class": class_name(m.class),
                    "ordinal": m.ordinal,
                    "stripe": m.stripe.map(|s| json!({
                        "a": [s.a.0, s.a.1], "b": [s.b.0, s.b.1], "width_m": s.width_m,
                    })),
                    "arc": m.arc.map(|a| json!({
                        "centre": [a.centre.x, a.centre.y], "radius_m": a.radius_m,
                        "start_rad": a.start_rad, "sweep_rad": a.sweep_rad, "width_m": a.width_m,
                    })),
                    "outline": m.outline.iter().map(|p| json!([p.0, p.1])).collect::<Vec<_>>(),
                })
            })
            .collect();
        let (x0, x1, y0, y1) = self.idx.extent;
        json!({
            "clip": {
                "path": self.clip.rel,
                "video": self.clip.video.display().to_string(),
                "frames": self.clip.frames,
                "width": self.clip.width,
                "height": self.clip.height,
                "notes": self.clip.notes,
            },
            "out": self.out.display().to_string(),
            "frames": self.frames,
            "sport": { "id": self.ann.sport.id, "preset": self.ann.sport.preset },
            "split": self.ann.split.map(|s| s.as_str()),
            "extent": [x0, x1, y0, y1],
            "markings": markings,
            "annotations": format::to_json(&self.ann),
        })
    }

    fn snap(&self, body: &Value) -> Value {
        let n = body["frame"].as_u64().and_then(|n| u32::try_from(n).ok());
        let (Some(n), Some(u), Some(v)) = (n, body["u"].as_f64(), body["v"].as_f64()) else {
            return json!({ "ok": false, "error": "snap needs frame, u and v" });
        };
        let Some(img) = self.luma.get(&n) else {
            return json!({ "ok": false, "error": format!("frame {n} is not loaded") });
        };
        // The line's earlier samples on this frame: [[u, v], [u, v]].
        let pt = |k: usize| match (body["hint"][k][0].as_f64(), body["hint"][k][1].as_f64()) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some((x, y)),
            _ => None,
        };
        let hint = match (pt(0), pt(1)) {
            (Some(a), Some(b)) => Some(snap::LineHint { a, b }),
            _ => None,
        };
        let curved = body["curved"].as_bool().unwrap_or(false);
        let r = match body["kind"].as_str() {
            Some("line") => snap::snap_line(img, (u, v), hint, curved),
            Some("crossing") => snap::snap_crossing(img, (u, v), curved),
            Some("centre") => snap::snap_centre(img, (u, v)),
            _ => Err("kind must be line, crossing or centre".into()),
        };
        match r {
            Ok(s) => json!({ "ok": true, "u": s.u, "v": s.v, "detail": s.detail }),
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    /// Where markings `a` and `b` cross (`crossing_candidates`): the field
    /// positions a `which` indexes, or why there is no crossing.
    fn candidates(&self, body: &Value) -> Value {
        let (Some(a), Some(b)) = (body["a"].as_str(), body["b"].as_str()) else {
            return json!({ "ok": false, "error": "candidates needs a and b" });
        };
        match self.idx.crossing_candidates(a, b) {
            Ok(c) => json!({
                "ok": true,
                "candidates": c.iter().map(|p| json!([p.0, p.1])).collect::<Vec<_>>(),
            }),
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    fn save(&mut self, body: &Value) -> Value {
        let a = match format::from_json(body) {
            Ok(a) => a,
            Err(e) => return json!({ "ok": false, "problems": [e] }),
        };
        let mut problems = validate(&a, &self.idx);
        if a.clip != self.ann.clip || a.sport != self.ann.sport {
            problems
                .push("the clip or sport in the posted annotations is not this session's".into());
        }
        if a.split != self.ann.split {
            problems.push("the split is fixed on the command line (--split) and cannot be changed by the page".into());
        }
        if !problems.is_empty() {
            return json!({ "ok": false, "problems": problems });
        }
        if let Err(e) = format::write(&self.out, &a) {
            return json!({ "ok": false, "problems": [e] });
        }
        let (mut p, mut s, mut o, mut r) = (0, 0, 0, 0);
        for f in a.frames.values() {
            p += f.spots.len();
            s += f.traces.iter().map(|t| t.samples.len()).sum::<usize>();
            o += f.occluders.len();
            r += f.reflections.len();
        }
        println!(
            "annotate: saved {p} points, {s} line samples, {o} occluders, {r} reflections on {} frames -> {}",
            a.frames.values().filter(|f| !f.is_empty()).count(),
            self.out.display()
        );
        self.ann = a;
        json!({ "ok": true, "path": self.out.display().to_string() })
    }

    /// Handles one connection; `false` once the page asked to quit.
    fn handle(&mut self, stream: &mut TcpStream, port: u16) -> bool {
        let req = match read_request(stream) {
            Ok(r) => r,
            Err(e) => {
                respond(stream, "400 Bad Request", "text/plain", e.as_bytes());
                return true;
            }
        };
        if !allowed_hosts(port).contains(&req.host) {
            respond(
                stream,
                "403 Forbidden",
                "text/plain",
                b"unexpected Host header",
            );
            return true;
        }
        if req.method == "POST" && req.content_type != "application/json" {
            respond(
                stream,
                "415 Unsupported Media Type",
                "text/plain",
                b"POST bodies must be application/json",
            );
            return true;
        }
        let body = || serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/") => respond(
                stream,
                "200 OK",
                "text/html; charset=utf-8",
                PAGE.as_bytes(),
            ),
            ("GET", "/api/session") => respond_json(stream, &self.session_json()),
            ("GET", p) if p.starts_with("/frame/") && p.ends_with(".bmp") => {
                let n = p["/frame/".len()..p.len() - ".bmp".len()]
                    .parse::<u32>()
                    .ok();
                match n.and_then(|n| self.bmp.get(&n)) {
                    Some(b) => respond(stream, "200 OK", "image/bmp", b),
                    None => respond(stream, "404 Not Found", "text/plain", b"no such frame"),
                }
            }
            ("POST", "/api/snap") => {
                let r = self.snap(&body());
                respond_json(stream, &r);
            }
            ("POST", "/api/candidates") => {
                let r = self.candidates(&body());
                respond_json(stream, &r);
            }
            ("POST", "/api/save") => {
                let r = self.save(&body());
                respond_json(stream, &r);
            }
            ("POST", "/api/quit") => {
                respond_json(stream, &json!({ "ok": true }));
                return false;
            }
            _ => respond(stream, "404 Not Found", "text/plain", b"not found"),
        }
        true
    }
}

/// Binds the loopback port: `port` (0 = any free port), else the next
/// free one of the 20 after it.
pub fn bind(port: u16) -> Result<TcpListener, String> {
    if port == 0 {
        return TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| format!("bind: {e}"));
    }
    let mut last = String::new();
    for p in port..port.saturating_add(20) {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, p)) {
            Ok(l) => return Ok(l),
            Err(e) => last = format!("port {p}: {e}"),
        }
    }
    Err(format!("no free port from {port}: {last}"))
}

/// Serves until the page sends quit (or the process is stopped).
pub fn serve(mut s: Session, listener: TcpListener) -> Result<(), String> {
    let port = listener
        .local_addr()
        .map_err(|e| format!("local address: {e}"))?
        .port();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
        if !s.handle(&mut stream, port) {
            break;
        }
    }
    Ok(())
}
