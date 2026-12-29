//! The control process's configuration file (`format = "notele-control"`,
//! schema 1). Nothing in it is secret: the bearer token is in a separate
//! file the config points to (SPEC §14 "the token lives in a file referenced
//! by path, never in the repo"). Unknown keys are errors.
//!
//! ```toml
//! format = "notele-control"
//! schema_version = 1
//!
//! [api]
//! bind = "127.0.0.1:8750"        # default; a non-loopback bind needs a token
//! token_file = "/etc/notele/control.token"   # optional: bearer token, one line
//! allow_insecure_bind = false    # true: non-loopback bind with no token (bench only)
//! cors_origins = []              # web origins whose pages may call the API from a browser
//!                                # (e.g. ["http://localhost:8000"]); default none
//!
//! [video_core]
//! socket = "/run/notele/video-1.sock"   # the core's control socket (its [control] socket)
//!
//! [render]
//! socket = "/run/notele/control-1.sock"   # control listens here; the render connects
//!
//! [shows]
//! dir = "/var/lib/notele/shows"  # show files (*.toml) the API may load
//! autoload = "court-a"           # optional: load <dir>/court-a.toml at start
//!
//! [status]
//! shm_prefix = "ntl"             # optional: write the control status block (SPEC §13.3)
//!
//! [state]                        # optional: the live take state (D-068 i)
//! file = "/var/lib/notele/control-state.json"   # saved after every TAKE/OUT/CLEAN/NORMAL/load, restored at start
//! token = "/run/user/1000/notele-control-state.commit"   # optional: the commit token, on tmpfs (default $XDG_RUNTIME_DIR, else /dev/shm)
//!
//! [gpu]                          # optional: the GPU clock watch (card t_18ac951a, D-058)
//! sampler = "nvidia-smi"         # or "none"
//! min_mem_clock_mhz = 6000       # below this: alarm gpu_slow (red); justify it in a comment
//! refuse_take = true             # default true: TAKE refused while gpu_slow, and until the clock has held
//! settle_ms = 10000              # default 10000 (0 to 300000): how long it must hold with the render running
//! period_ms = 2000               # default 2000 (500 to 60000)
//! device = 0                     # default 0: nvidia-smi's GPU index
//! ```

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::gpu::{GpuSampler, GpuWatch};

pub const FORMAT: &str = "notele-control";
pub const SCHEMA_VERSION: i64 = 1;
pub const DEFAULT_BIND: &str = "127.0.0.1:8750";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlConfig {
    pub bind: SocketAddr,
    pub token_file: Option<PathBuf>,
    pub allow_insecure_bind: bool,
    /// Web origins allowed to call the API from a browser page, lower-cased
    /// `scheme://host[:port]`. Default: none.
    pub cors_origins: Vec<String>,
    pub video_core_socket: Option<PathBuf>,
    pub render_socket: Option<PathBuf>,
    pub shows_dir: Option<PathBuf>,
    pub autoload: Option<String>,
    pub shm_prefix: Option<String>,
    /// The GPU clock watch (`[gpu]`); `None` = no watch.
    pub gpu: Option<GpuWatch>,
    /// The live take state file (`[state] file`, D-068 i); `None` = not
    /// saved, nothing restored (every graphic starts out).
    pub state_file: Option<PathBuf>,
    /// The commit token (`[state] token`, review r5); `None` = the default
    /// under `$XDG_RUNTIME_DIR` ([`crate::live::default_token`]).
    pub state_token: Option<PathBuf>,
}

/// `[gpu] period_ms` default: one reading every 2 s.
pub const DEFAULT_GPU_PERIOD_MS: u64 = 2_000;
/// `[gpu] settle_ms` default: how long the memory clock must hold at or
/// above the threshold, with the render connected, before TAKE. On the
/// first-use workstation the driver's start-up P0 lasted 2.6 to 3.3 s
/// (sampled every 0.5 s) and up to about 5 s as control saw it, then the
/// clock fell to 810 MHz; 10 s is twice the longest, so a start-up P0 is
/// over before TAKE can open (review r1 of card t_18ac951a, D-058).
pub const DEFAULT_GPU_SETTLE_MS: u64 = 10_000;

impl Default for ControlConfig {
    fn default() -> Self {
        ControlConfig {
            bind: DEFAULT_BIND
                .parse()
                .unwrap_or(SocketAddr::from(([127, 0, 0, 1], 8750))),
            token_file: None,
            allow_insecure_bind: false,
            cors_origins: Vec::new(),
            video_core_socket: None,
            render_socket: None,
            shows_dir: None,
            autoload: None,
            shm_prefix: None,
            gpu: None,
            state_file: None,
            state_token: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub problems: Vec<String>,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.problems.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{p}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

fn line_col(text: &str, offset: usize) -> (u32, u32) {
    let upto = &text[..offset.min(text.len())];
    let line = upto.matches('\n').count() as u32 + 1;
    let col = upto.rsplit('\n').next().map_or(0, |s| s.chars().count()) as u32 + 1;
    (line, col)
}

struct Sink<'a> {
    origin: &'a str,
    text: &'a str,
    problems: Vec<String>,
}

impl Sink<'_> {
    fn at(&mut self, span: std::ops::Range<usize>, message: impl fmt::Display) {
        let (l, c) = line_col(self.text, span.start);
        self.problems
            .push(format!("{}:{l}:{c}: {message}", self.origin));
    }
    fn top(&mut self, message: impl fmt::Display) {
        self.problems
            .push(format!("{}:1:1: {message}", self.origin));
    }
}

fn string(v: &Spanned<DeValue<'_>>, key: &str, sink: &mut Sink<'_>) -> Option<String> {
    match v.get_ref() {
        DeValue::String(s) if !s.is_empty() => Some(s.to_string()),
        _ => {
            sink.at(v.span(), format!("{key}: expected a non-empty string"));
            None
        }
    }
}

fn boolean(v: &Spanned<DeValue<'_>>, key: &str, sink: &mut Sink<'_>) -> Option<bool> {
    match v.get_ref() {
        DeValue::Boolean(b) => Some(*b),
        _ => {
            sink.at(v.span(), format!("{key}: expected true or false"));
            None
        }
    }
}

fn integer(
    v: &Spanned<DeValue<'_>>,
    key: &str,
    range: std::ops::RangeInclusive<i64>,
    sink: &mut Sink<'_>,
) -> Option<i64> {
    match v.get_ref() {
        DeValue::Integer(i) => match i64::from_str_radix(i.as_str(), i.radix()) {
            Ok(n) if range.contains(&n) => Some(n),
            _ => {
                sink.at(
                    v.span(),
                    format!(
                        "{key}: expected an integer from {} to {}",
                        range.start(),
                        range.end()
                    ),
                );
                None
            }
        },
        _ => {
            sink.at(v.span(), format!("{key}: expected an integer"));
            None
        }
    }
}

fn table<'a, 'de>(
    v: &'a Spanned<DeValue<'de>>,
    key: &str,
    sink: &mut Sink<'_>,
) -> Option<&'a DeTable<'de>> {
    match v.get_ref() {
        DeValue::Table(t) => Some(t),
        _ => {
            sink.at(v.span(), format!("{key}: expected a table"));
            None
        }
    }
}

impl ControlConfig {
    /// Parses the file's text; relative paths resolve against `base` (the
    /// config file's directory).
    pub fn from_toml_str(
        origin: &str,
        text: &str,
        base: &Path,
    ) -> Result<ControlConfig, ConfigError> {
        let mut sink = Sink {
            origin,
            text,
            problems: Vec::new(),
        };
        let table_ = match DeTable::parse(text) {
            Ok(t) => t,
            Err(e) => {
                let off = e.span().map_or(0, |s| s.start);
                sink.at(off..off, format!("TOML syntax: {}", e.message()));
                return Err(ConfigError {
                    problems: sink.problems,
                });
            }
        };
        let mut cfg = ControlConfig::default();
        let mut format_ok = false;
        let mut schema_ok = false;
        let rel = |p: String| -> PathBuf {
            let p = PathBuf::from(p);
            if p.is_absolute() { p } else { base.join(p) }
        };
        for (k, v) in table_.get_ref().iter() {
            match k.get_ref().as_ref() {
                "format" => match v.get_ref() {
                    DeValue::String(s) if s.as_ref() == FORMAT => format_ok = true,
                    _ => sink.at(
                        v.span(),
                        format!("format: expected the string \"{FORMAT}\""),
                    ),
                },
                "schema_version" => match v.get_ref() {
                    DeValue::Integer(i)
                        if i64::from_str_radix(i.as_str(), i.radix()) == Ok(SCHEMA_VERSION) =>
                    {
                        schema_ok = true
                    }
                    _ => sink.at(
                        v.span(),
                        format!("schema_version: expected the integer {SCHEMA_VERSION}"),
                    ),
                },
                "api" => {
                    if let Some(t) = table(v, "api", &mut sink) {
                        for (k2, v2) in t.iter() {
                            match k2.get_ref().as_ref() {
                                "bind" => {
                                    if let Some(s) = string(v2, "api.bind", &mut sink) {
                                        match s.parse::<SocketAddr>() {
                                            Ok(a) => cfg.bind = a,
                                            Err(e) => sink.at(
                                                v2.span(),
                                                format!("api.bind: not an address:port: {e}"),
                                            ),
                                        }
                                    }
                                }
                                "token_file" => {
                                    cfg.token_file =
                                        string(v2, "api.token_file", &mut sink).map(rel);
                                }
                                "allow_insecure_bind" => {
                                    cfg.allow_insecure_bind =
                                        boolean(v2, "api.allow_insecure_bind", &mut sink)
                                            .unwrap_or(false);
                                }
                                "cors_origins" => match v2.get_ref() {
                                    DeValue::Array(items) => {
                                        for item in items {
                                            match item.get_ref() {
                                                DeValue::String(s) => match web_origin(s) {
                                                    Ok(o) => cfg.cors_origins.push(o),
                                                    Err(why) => sink.at(
                                                        item.span(),
                                                        format!("api.cors_origins: `{s}`: {why}"),
                                                    ),
                                                },
                                                _ => sink.at(
                                                    item.span(),
                                                    "api.cors_origins: expected a string",
                                                ),
                                            }
                                        }
                                    }
                                    _ => sink.at(
                                        v2.span(),
                                        "api.cors_origins: expected an array of strings",
                                    ),
                                },
                                other => sink.at(k2.span(), format!("unknown key `api.{other}`")),
                            }
                        }
                    }
                }
                "video_core" => {
                    if let Some(t) = table(v, "video_core", &mut sink) {
                        for (k2, v2) in t.iter() {
                            match k2.get_ref().as_ref() {
                                "socket" => {
                                    cfg.video_core_socket =
                                        string(v2, "video_core.socket", &mut sink).map(rel);
                                }
                                other => {
                                    sink.at(k2.span(), format!("unknown key `video_core.{other}`"))
                                }
                            }
                        }
                    }
                }
                "render" => {
                    if let Some(t) = table(v, "render", &mut sink) {
                        for (k2, v2) in t.iter() {
                            match k2.get_ref().as_ref() {
                                "socket" => {
                                    cfg.render_socket =
                                        string(v2, "render.socket", &mut sink).map(rel);
                                }
                                other => {
                                    sink.at(k2.span(), format!("unknown key `render.{other}`"))
                                }
                            }
                        }
                    }
                }
                "shows" => {
                    if let Some(t) = table(v, "shows", &mut sink) {
                        for (k2, v2) in t.iter() {
                            match k2.get_ref().as_ref() {
                                "dir" => {
                                    cfg.shows_dir = string(v2, "shows.dir", &mut sink).map(rel);
                                }
                                "autoload" => {
                                    cfg.autoload = string(v2, "shows.autoload", &mut sink);
                                }
                                other => sink.at(k2.span(), format!("unknown key `shows.{other}`")),
                            }
                        }
                    }
                }
                "status" => {
                    if let Some(t) = table(v, "status", &mut sink) {
                        for (k2, v2) in t.iter() {
                            match k2.get_ref().as_ref() {
                                "shm_prefix" => {
                                    cfg.shm_prefix = string(v2, "status.shm_prefix", &mut sink);
                                }
                                other => {
                                    sink.at(k2.span(), format!("unknown key `status.{other}`"))
                                }
                            }
                        }
                    }
                }
                "gpu" => {
                    if let Some(t) = table(v, "gpu", &mut sink) {
                        cfg.gpu = gpu_table(t, k.span(), &mut sink);
                    }
                }
                "state" => {
                    if let Some(t) = table(v, "state", &mut sink) {
                        for (k2, v2) in t.iter() {
                            match k2.get_ref().as_ref() {
                                "file" => {
                                    cfg.state_file = string(v2, "state.file", &mut sink).map(rel);
                                }
                                "token" => {
                                    cfg.state_token = string(v2, "state.token", &mut sink).map(rel);
                                }
                                other => sink.at(k2.span(), format!("unknown key `state.{other}`")),
                            }
                        }
                    }
                }
                other => sink.at(k.span(), format!("unknown key `{other}`")),
            }
        }
        if !format_ok {
            sink.top(format!("format = \"{FORMAT}\" is required"));
        }
        if !schema_ok {
            sink.top(format!("schema_version = {SCHEMA_VERSION} is required"));
        }
        if cfg.autoload.is_some() && cfg.shows_dir.is_none() {
            sink.top("shows.autoload needs shows.dir");
        }
        if let Some(name) = &cfg.autoload
            && !is_show_name(name)
        {
            sink.top(format!(
                "shows.autoload `{name}`: a show name is 1 to 64 of [A-Za-z0-9._-], not starting with a dot"
            ));
        }
        if cfg.state_token.is_some() && cfg.state_file.is_none() {
            sink.top("state.token needs state.file");
        }
        if let (Some(f), Some(t)) = (&cfg.state_file, &cfg.state_token)
            && same_path(f, t)
        {
            sink.top(format!(
                "state.token {} is the state file itself; it must be another file, on tmpfs",
                t.display()
            ));
        }
        if !cfg.bind.ip().is_loopback() && cfg.token_file.is_none() && !cfg.allow_insecure_bind {
            sink.top(format!(
                "api.bind {} is not loopback and no api.token_file is set; set one, or api.allow_insecure_bind = true on a bench",
                cfg.bind
            ));
        }
        if sink.problems.is_empty() {
            Ok(cfg)
        } else {
            Err(ConfigError {
                problems: sink.problems,
            })
        }
    }

    /// The commit token of the state file, if there is one.
    pub fn token(&self) -> Option<PathBuf> {
        let file = self.state_file.as_ref()?;
        Some(
            self.state_token
                .clone()
                .unwrap_or_else(|| crate::live::default_token(file)),
        )
    }

    pub fn load(path: &Path) -> Result<ControlConfig, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError {
            problems: vec![format!("{}:1:1: cannot read: {e}", path.display())],
        })?;
        let base = path.parent().unwrap_or(Path::new("."));
        ControlConfig::from_toml_str(&path.display().to_string(), &text, base)
    }
}

/// The `[gpu]` table: the GPU clock watch (card t_18ac951a, D-058).
/// `sampler` and `min_mem_clock_mhz` are required once the table is there;
/// `sampler = "none"` turns the watch off explicitly.
fn gpu_table(t: &DeTable<'_>, at: std::ops::Range<usize>, sink: &mut Sink<'_>) -> Option<GpuWatch> {
    let mut sampler: Option<bool> = None; // Some(false) = "none"
    let mut device = 0u32;
    let mut min = None;
    let mut refuse_take = true;
    let mut period_ms = DEFAULT_GPU_PERIOD_MS;
    let mut settle_ms = DEFAULT_GPU_SETTLE_MS;
    for (k, v) in t.iter() {
        match k.get_ref().as_ref() {
            "sampler" => match string(v, "gpu.sampler", sink).as_deref() {
                Some("nvidia-smi") => sampler = Some(true),
                Some("none") => sampler = Some(false),
                Some(other) => sink.at(
                    v.span(),
                    format!("gpu.sampler: `{other}`: expected \"nvidia-smi\" or \"none\""),
                ),
                None => {}
            },
            "device" => {
                device = integer(v, "gpu.device", 0..=15, sink).unwrap_or(0) as u32;
            }
            "min_mem_clock_mhz" => {
                min = integer(v, "gpu.min_mem_clock_mhz", 1..=100_000, sink).map(|n| n as u32);
            }
            "refuse_take" => {
                refuse_take = boolean(v, "gpu.refuse_take", sink).unwrap_or(true);
            }
            "period_ms" => {
                period_ms = integer(v, "gpu.period_ms", 500..=60_000, sink)
                    .unwrap_or(DEFAULT_GPU_PERIOD_MS as i64) as u64;
            }
            "settle_ms" => {
                settle_ms = integer(v, "gpu.settle_ms", 0..=300_000, sink)
                    .unwrap_or(DEFAULT_GPU_SETTLE_MS as i64) as u64;
            }
            other => sink.at(k.span(), format!("unknown key `gpu.{other}`")),
        }
    }
    let sampler = match sampler {
        None => {
            sink.at(at, "gpu.sampler is required: \"nvidia-smi\" or \"none\"");
            return None;
        }
        Some(false) => return None,
        Some(true) => GpuSampler::NvidiaSmi { gpu: device },
    };
    let Some(min) = min else {
        sink.at(
            at,
            "gpu.min_mem_clock_mhz is required with a sampler (the host's threshold, with its justification in a comment)",
        );
        return None;
    };
    Some(GpuWatch {
        sampler,
        min_mem_clock_mhz: min,
        refuse_take,
        period: Duration::from_millis(period_ms),
        settle: Duration::from_millis(settle_ms),
    })
}

/// A show name as the API and `shows.autoload` accept it: a file stem.
pub fn is_show_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Checks one `api.cors_origins` entry: a serialised web origin,
/// `http://host[:port]` or `https://host[:port]`, nothing after the
/// authority (no path, query, fragment or trailing slash), no spaces, no
/// credentials, no wildcard. Returned lower-cased. `null` (what a browser
/// sends for a `file:` page) is refused: it would let any local file in.
pub fn web_origin(s: &str) -> Result<String, String> {
    let lower = s.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .ok_or("must start with http:// or https://")?;
    if rest.is_empty() {
        return Err("has no host".to_owned());
    }
    if let Some(c) = rest
        .chars()
        .find(|c| matches!(c, '/' | '?' | '#' | '@' | '*') || c.is_whitespace())
    {
        return Err(format!(
            "`{c}` is not allowed: an origin is scheme://host[:port] only"
        ));
    }
    let (host, port) = match rest.rsplit_once(':') {
        // An IPv6 literal keeps its colons inside brackets.
        Some((h, p)) if !rest.starts_with('[') || h.ends_with(']') => (h, Some(p)),
        _ => (rest, None),
    };
    if host.is_empty() {
        return Err("has no host".to_owned());
    }
    if let Some(p) = port
        && !matches!(p.parse::<u16>(), Ok(n) if n != 0)
    {
        return Err(format!("port `{p}` is not 1 to 65535"));
    }
    Ok(lower)
}

/// Two paths name the same file: equal once made absolute and lexically
/// normalised (`.` and `..` folded), or both resolving to one file.
fn same_path(a: &Path, b: &Path) -> bool {
    fn norm(p: &Path) -> PathBuf {
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let mut out = PathBuf::new();
        for c in abs.components() {
            match c {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other),
            }
        }
        out
    }
    if norm(a) == norm(b) {
        return true;
    }
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(x), Ok(y)) if x == y
    )
}

/// Reads the bearer token: the file's first line, trimmed. The value is
/// never logged or echoed; only its length is checked (8 to 256 bytes).
pub fn read_token(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("token file {}: cannot read: {e}", path.display()))?;
    let token = text.lines().next().unwrap_or("").trim().to_owned();
    if token.len() < 8 || token.len() > 256 {
        return Err(format!(
            "token file {}: the first line must be 8 to 256 characters",
            path.display()
        ));
    }
    if !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!(
            "token file {}: the token must be printable ASCII without spaces",
            path.display()
        ));
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_resolves_paths() {
        let text = "format = \"notele-control\"\nschema_version = 1\n[api]\nbind = \"0.0.0.0:9000\"\ntoken_file = \"control.token\"\n[video_core]\nsocket = \"/run/v.sock\"\n[render]\nsocket = \"sock/r.sock\"\n[shows]\ndir = \"shows\"\nautoload = \"court-a\"\n[status]\nshm_prefix = \"ntl\"\n";
        let c = ControlConfig::from_toml_str("c.toml", text, Path::new("/etc/notele")).unwrap();
        assert_eq!(c.bind.port(), 9000);
        assert_eq!(
            c.token_file,
            Some(PathBuf::from("/etc/notele/control.token"))
        );
        assert_eq!(c.video_core_socket, Some(PathBuf::from("/run/v.sock")));
        assert_eq!(
            c.render_socket,
            Some(PathBuf::from("/etc/notele/sock/r.sock"))
        );
        assert_eq!(c.shows_dir, Some(PathBuf::from("/etc/notele/shows")));
        assert_eq!(c.autoload.as_deref(), Some("court-a"));
        assert_eq!(c.shm_prefix.as_deref(), Some("ntl"));
        assert_eq!(c.state_file, None);
        let c = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[state]\nfile = \"run/state.json\"\n",
            Path::new("/etc/notele"),
        )
        .unwrap();
        assert_eq!(
            c.state_file,
            Some(PathBuf::from("/etc/notele/run/state.json"))
        );
        let e = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[state]\nfile = \"\"\npath = 1\n",
            Path::new("/x"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("c.toml:4:8: state.file: expected a non-empty string"),
            "{e}"
        );
        assert!(e.contains("c.toml:5:1: unknown key `state.path`"), "{e}");
        // The commit token (review r5): explicit, defaulted, refused
        // without a state file, refused as the state file itself (R4).
        let c = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[state]\nfile = \"s.json\"\ntoken = \"/run/t.commit\"\n",
            Path::new("/etc/notele"),
        )
        .unwrap();
        assert_eq!(c.token(), Some(PathBuf::from("/run/t.commit")));
        let c = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[state]\nfile = \"s.json\"\n",
            Path::new("/etc/notele"),
        )
        .unwrap();
        assert_eq!(
            c.token(),
            Some(crate::live::default_token(Path::new("/etc/notele/s.json")))
        );
        let e = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[state]\ntoken = \"/run/t\"\n",
            Path::new("/x"),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("state.token needs state.file"), "{e}");
        for token in ["/x/s.json", "s.json", "/x/./s.json", "/x/y/../s.json"] {
            let e = ControlConfig::from_toml_str(
                "c.toml",
                &format!(
                    "format = \"notele-control\"\nschema_version = 1\n[state]\nfile = \"/x/s.json\"\ntoken = \"{token}\"\n"
                ),
                Path::new("/x"),
            )
            .unwrap_err()
            .to_string();
            assert!(
                e.contains("is the state file itself"),
                "R4: token {token} equal to the state file accepted: {e}"
            );
        }
        // Defaults.
        let c = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n",
            Path::new("/x"),
        )
        .unwrap();
        assert_eq!(c.bind.to_string(), DEFAULT_BIND);
        assert!(c.video_core_socket.is_none());
    }

    #[test]
    fn refusals_are_located() {
        let e = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"x\"\nschema_version = 1\n[api]\nbind = \"nope\"\nbogus = 1\n[shows]\nautoload = \"../etc\"\n",
            Path::new("/x"),
        )
        .unwrap_err();
        let s = e.to_string();
        assert!(s.contains("c.toml:1:10: format"), "{s}");
        assert!(
            s.contains("c.toml:4:8: api.bind: not an address:port"),
            "{s}"
        );
        assert!(s.contains("c.toml:5:1: unknown key `api.bogus`"), "{s}");
        assert!(s.contains("shows.autoload needs shows.dir"), "{s}");
        assert!(s.contains("shows.autoload `../etc`"), "{s}");
        // Non-loopback without a token is refused unless allowed.
        let e = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[api]\nbind = \"0.0.0.0:8750\"\n",
            Path::new("/x"),
        )
        .unwrap_err();
        assert!(e.to_string().contains("not loopback"));
        let c = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[api]\nbind = \"0.0.0.0:8750\"\nallow_insecure_bind = true\n",
            Path::new("/x"),
        )
        .unwrap();
        assert!(c.allow_insecure_bind);
    }

    #[test]
    fn cors_origins_are_checked_and_lower_cased() {
        let c = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[api]\ncors_origins = [\"http://localhost:8000\", \"HTTPS://Panel.Example\"]\n",
            Path::new("/x"),
        )
        .unwrap();
        assert_eq!(
            c.cors_origins,
            ["http://localhost:8000", "https://panel.example"]
        );
        assert!(
            ControlConfig::from_toml_str(
                "c.toml",
                "format = \"notele-control\"\nschema_version = 1\n",
                Path::new("/x"),
            )
            .unwrap()
            .cors_origins
            .is_empty()
        );
        let e = ControlConfig::from_toml_str(
            "c.toml",
            "format = \"notele-control\"\nschema_version = 1\n[api]\ncors_origins = [\"http://ok.example\", \"null\", \"http://a.example/\", \"*\", 7]\n",
            Path::new("/x"),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("c.toml:4:38: api.cors_origins: `null`"), "{e}");
        assert!(e.contains("`http://a.example/`: `/` is not allowed"), "{e}");
        assert!(e.contains("`*`: must start with http://"), "{e}");
        assert!(e.contains("expected a string"), "{e}");
        assert!(
            ControlConfig::from_toml_str(
                "c.toml",
                "format = \"notele-control\"\nschema_version = 1\n[api]\ncors_origins = \"http://a.example\"\n",
                Path::new("/x"),
            )
            .unwrap_err()
            .to_string()
            .contains("expected an array")
        );
        // The entry check alone.
        assert_eq!(
            web_origin("http://[::1]:8000").unwrap(),
            "http://[::1]:8000"
        );
        assert_eq!(web_origin(" https://A.B ").unwrap(), "https://a.b");
        for bad in [
            "http://",
            "http://:80",
            "http://a.b:0",
            "http://a.b:70000",
            "http://a.b:x",
            "http://u@a.b",
            "http://a.b?x",
            "http://a.b#x",
            "http://a b",
            "ws://a.b",
            "a.b",
            "null",
        ] {
            assert!(web_origin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn gpu_table_is_checked() {
        let base = "format = \"notele-control\"\nschema_version = 1\n";
        let c = ControlConfig::from_toml_str(
            "c.toml",
            &format!("{base}[gpu]\nsampler = \"nvidia-smi\"\nmin_mem_clock_mhz = 6000\n"),
            Path::new("/x"),
        )
        .unwrap();
        assert_eq!(
            c.gpu,
            Some(GpuWatch {
                sampler: GpuSampler::NvidiaSmi { gpu: 0 },
                min_mem_clock_mhz: 6000,
                refuse_take: true,
                period: Duration::from_millis(DEFAULT_GPU_PERIOD_MS),
                settle: Duration::from_millis(DEFAULT_GPU_SETTLE_MS),
            })
        );
        let c = ControlConfig::from_toml_str(
            "c.toml",
            &format!(
                "{base}[gpu]\nsampler = \"nvidia-smi\"\nmin_mem_clock_mhz = 5000\nrefuse_take = false\nperiod_ms = 1000\ndevice = 1\nsettle_ms = 15000\n"
            ),
            Path::new("/x"),
        )
        .unwrap();
        let g = c.gpu.unwrap();
        assert_eq!(g.sampler, GpuSampler::NvidiaSmi { gpu: 1 });
        assert!(!g.refuse_take);
        assert_eq!(g.period, Duration::from_secs(1));
        assert_eq!(g.settle, Duration::from_secs(15));
        // "none" turns it off; no table = off.
        let c = ControlConfig::from_toml_str(
            "c.toml",
            &format!("{base}[gpu]\nsampler = \"none\"\n"),
            Path::new("/x"),
        )
        .unwrap();
        assert!(c.gpu.is_none());
        assert!(
            ControlConfig::from_toml_str("c.toml", base, Path::new("/x"))
                .unwrap()
                .gpu
                .is_none()
        );
        // A sampler needs a threshold; bad values are located.
        let e = ControlConfig::from_toml_str(
            "c.toml",
            &format!("{base}[gpu]\nsampler = \"nvidia-smi\"\n"),
            Path::new("/x"),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("gpu.min_mem_clock_mhz is required"), "{e}");
        let e = ControlConfig::from_toml_str(
            "c.toml",
            &format!(
                "{base}[gpu]\nsampler = \"nvml\"\nmin_mem_clock_mhz = \"6000\"\nperiod_ms = 10\nbogus = 1\nsettle_ms = -1\n"
            ),
            Path::new("/x"),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("c.toml:4:11: gpu.sampler: `nvml`"), "{e}");
        assert!(
            e.contains("c.toml:5:21: gpu.min_mem_clock_mhz: expected an integer"),
            "{e}"
        );
        assert!(
            e.contains("gpu.period_ms: expected an integer from 500 to 60000"),
            "{e}"
        );
        assert!(e.contains("unknown key `gpu.bogus`"), "{e}");
        assert!(
            e.contains("gpu.settle_ms: expected an integer from 0 to 300000"),
            "{e}"
        );
        assert!(e.contains("gpu.sampler is required"), "{e}");
    }

    #[test]
    fn show_names_and_tokens() {
        assert!(is_show_name("court-a.v2"));
        assert!(!is_show_name(".hidden"));
        assert!(!is_show_name("a/b"));
        assert!(!is_show_name(""));
        let dir = std::env::temp_dir().join(format!("notele-api-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t");
        std::fs::write(&p, "abcdefghij\nsecond line\n").unwrap();
        assert_eq!(read_token(&p).unwrap(), "abcdefghij");
        std::fs::write(&p, "short\n").unwrap();
        assert!(read_token(&p).unwrap_err().contains("8 to 256"));
        std::fs::write(&p, "has a space in it\n").unwrap();
        assert!(read_token(&p).is_err());
        assert!(read_token(&dir.join("missing")).is_err());
    }
}
