//! `notele-api`: the control process (`notele-control`) and its HTTP +
//! WebSocket control API (docs/SPEC.md §14; design docs/design/UI.md, D-020).
//!
//! Card M5-10 builds the first-use subset: load a show (sport file and
//! preset, graphics files with their images), publish scene snapshots to the
//! render, take and out per graphic with fades, emergency clean through the
//! video core's control socket (so it works with the render down), NDI source
//! listing and selection (forwarded to the video core), status and alarms,
//! the OpenAPI document and the Companion button set
//! (`docs/control/COMPANION.md`). M5-01 extends it to the full §14 surface.
//!
//! Layout:
//!
//! | module | holds |
//! |---|---|
//! | [`state`] | the pure state machine: show, taken set, output mode, alarms, events, JSON views |
//! | [`show`] | show files (`format = "notele-show"`) and their loading with image checks |
//! | [`vcore`] | client of the video core's control socket (SPEC §13.4) |
//! | [`render_link`] | the control -> render link: snapshots and thresholds out, gate reports in |
//! | [`api`] | request routing: paths to state operations |
//! | [`openapi`] | the OpenAPI document |
//! | [`server`] | the TCP listener, per-connection threads, bearer auth, the event socket |
//! | [`http`], [`ws`], [`digest`] | hand-sized HTTP/1.1, WebSocket framing and the handshake digest |
//! | [`config`] | the control process's own configuration file |
//! | [`gpu`] | the GPU clock watch: `nvidia-smi` sampler thread, `gpu_slow` (card t_18ac951a) |
//! | [`live`] | the live take state: saved atomically after every change, restored at start (D-068 i) |
//!
//! Dependencies: `notele-core` and `notele-ipc` only (SPEC §16), plus
//! `serde_json` for bodies and `toml` for files. The HTTP and WebSocket
//! layers are written here on purpose: the API is small, local and
//! operator-facing, and every byte of the server is in this crate (D-040).

pub mod api;
pub mod config;
pub mod digest;
pub mod gpu;
pub mod http;
pub mod live;
pub mod openapi;
pub mod render_link;
pub mod server;
pub mod show;
pub mod state;
pub mod vcore;
pub mod ws;

/// The API version segment: every path is under `/api/v1`.
pub const API_PREFIX: &str = "/api/v1";

/// Milliseconds since the process's own epoch, for timestamps the API shows
/// (`at_ms`, `age_ms`). Monotonic, not wall-clock: ages are what matter.
pub fn now_ms() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[cfg(test)]
mod tests {
    #[test]
    fn identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-api");
        assert_eq!(super::API_PREFIX, "/api/v1");
    }
}
