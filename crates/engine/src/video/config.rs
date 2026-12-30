//! The video-core run configuration (SPEC §3.5): a TOML file read with
//! `toml::de::DeTable`, parse-only (no serde), the way the keyer presets and
//! sport files are read (D-021). Unknown keys are errors naming the key
//! path; every error names the file (`origin`) and the key. Defaults are
//! those of [`Config::default`].
//!
//! ```toml
//! channel = 1                 # ChannelId, 0..=65535
//! mode = "realtime"           # "realtime" | "offline"
//! latency_frames = 4          # 3..=5
//! frames = 600                # stop after this many input frames; 0 = until end of stream
//! shm_prefix = "ntl"          # 1..8 of [a-z0-9]
//!
//! [input]
//! kind = "sim"                # "sim" | "file" | "ndi" (file/ndi need --features file/ndi)
//! path = "..."                # file only
//! source = "HOST (Cam 1)"     # ndi only, optional: the sender name, or "ndi://host:port";
//!                             #   omit = no sender until one is selected over the control socket
//! layout = "planar16"         # sim only: "planar16" | "v210"
//! width = 1920                # sim only
//! height = 1080               # sim only
//! audio_channels = 16         # sim and ndi, 0..=16
//! anc = true                  # sim only
//! trace = "input-trace.csv"   # file and ndi only, optional: the input trace (D-069):
//!                             #   per-buffer records at every input stage and the
//!                             #   scheduling state of their threads, to this CSV;
//!                             #   appended to, one run per core start, and
//!                             #   unbounded: for bounded diagnostic runs;
//!                             #   omit = no trace (no probe, thread or buffer added)
//! [input.faults]              # optional; wraps the input in notele_io::sim::Scripted
//! no_signal = [[120, 150]]    # half-open frame ranges [a, b)
//! wrong_format = [[300, 320]]
//! timeout = []
//! end_at = 900
//!
//! [output]
//! kind = "null"               # "null" | "check" | "file" | "ndi"
//! path = "..."                # file only (.mov)
//! codec = "v210"              # file only: "v210" | "prores-hq"
//! name = "noTele"             # ndi only: the sender name shown on the network
//! lead_frames = 1             # device lead of a host-clock output
//!
//! [layers]
//! source = "ring"             # "none" | "ring" | "test"
//! offline_wait_ms = 10000     # offline only
//!
//! [test_render]               # only with layers.source = "test"
//! late_every = 0              # every k-th frame commits after the layer deadline; 0 = never
//! die_at_frame = -1           # the test render dies in the slot of the first frame >= N; -1 = never
//!
//! [control]
//! socket = "/tmp/notele-video-1.sock"   # omit = no control socket
//!
//! [rt]
//! policy = "none"             # "none" | "fifo" | "rtkit" (SCHED_RR through rtkit, no root; D-075)
//! priority = 70               # fifo or rtkit priority 1..=99 (rtkit grants at most its MaxRealtimePriority, 20 on Ubuntu)
//! cpus = []                   # pin RT threads to these CPUs (Linux only)
//! lock_memory = false         # mlockall at start (Linux only)
//! require = false             # the go-live posture (D-075): TAKE needs this process's RT report complete;
//!                             # fifo: also refuse to start if a requested setting fails (D-035)
//! input_threads = []          # rtkit only: threads the core does not create, by name, at priority - 1 (D-075);
//!                             # only "ndir:video", "ndisrc:src", "ndir:conn"
//!
//! [fault]                     # qualification only: needs a build with --features fault-inject (D-075)
//! rt = "out:spin:150"         # <cap|mix|out>:<spin|sleep|duty>:<ms>[:<for_ms>], on that RT thread
//! trigger = "/run/user/1000/notele-fault" # absolute; when it appears the monitor removes it and arms the fault once
//!
//! [report]
//! dir = "target/notele-video" # frames.csv and summary.json; omit = summary on stdout only
//! ```
//!
//! A relative `report.dir`, `input.path`, `input.trace` or `output.path` is relative to the
//! current directory of the process, not to the configuration file.

use std::fmt;
use std::path::{Path, PathBuf};

use notele_core::ChannelId;
use notele_core::geometry::ImageSize;
use notele_core::time::{ASSUMED_DEVICE_LEAD_FRAMES, OutputLatency};
use notele_core::video::{LAYER_TILE_HEIGHT_PX, LAYER_TILE_WIDTH_PX, PixelLayout};
use notele_io::sim::{FaultScript, MAX_CHANNELS};
use notele_ipc::ShmNames;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// Largest configuration file, bytes.
pub const MAX_FILE_BYTES: usize = 256 * 1024;
/// Smallest raster the built-in test render draws into (its box must fit
/// with a margin of whole tiles).
pub const TEST_RENDER_MIN_WIDTH: u32 = 384;
/// See [`TEST_RENDER_MIN_WIDTH`].
pub const TEST_RENDER_MIN_HEIGHT: u32 = 288;
/// Default wait for an external render's layer in offline mode.
pub const DEFAULT_OFFLINE_WAIT_MS: u64 = 10_000;

/// How the output clock runs (SPEC §3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Frames leave on a real host clock at the fixed latency.
    RealTime,
    /// Frames are processed as fast as the inputs allow, deterministically.
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Sim,
    File,
    /// A live NDI sender (card M4-07; SPEC §12.3).
    Ndi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    Null,
    Check,
    File,
    /// An NDI sender (card M4-07).
    Ndi,
}

/// Where the layer tiles come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerSource {
    /// No layer ring: clean pass-through.
    None,
    /// The layer ring, written by an external render.
    Ring,
    /// The layer ring, written by the built-in test render.
    Test,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtPolicy {
    None,
    Fifo,
    /// `SCHED_RR` granted by `rtkit` over D-Bus: no capability, no limits.conf
    /// (D-075).
    Rtkit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputConfig {
    pub kind: InputKind,
    /// File input only.
    pub path: Option<PathBuf>,
    /// NDI input only: the sender, by name or `ndi://host:port`; `None` =
    /// no sender until one is selected at run time (SPEC §12.3).
    pub source: Option<String>,
    /// Sim only; file input is always Planar16.
    pub layout: PixelLayout,
    /// Sim only.
    pub raster: ImageSize,
    /// Sim and NDI.
    pub audio_channels: u16,
    /// Sim only.
    pub anc: bool,
    /// Wraps the input in `notele_io::sim::Scripted`.
    pub faults: Option<FaultScript>,
    /// File and NDI only: the input trace's CSV (D-069; `notele_io::trace`).
    /// `None` = no trace.
    pub trace: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputConfig {
    pub kind: OutputKind,
    /// File output only.
    pub path: Option<PathBuf>,
    /// File output only; parsed by `notele_io::file::FileCodec::parse`.
    pub codec: String,
    /// NDI output only: the sender name shown on the network.
    pub name: String,
    /// Device lead of a host-clock output, frames.
    pub lead_frames: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayersConfig {
    pub source: LayerSource,
    pub offline_wait_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestRenderConfig {
    /// Every k-th frame (`N % k == k - 1`) commits after the layer deadline;
    /// 0 = never.
    pub late_every: u64,
    /// The test render begins the slot of the first frame it sees at or
    /// after this one and exits without a commit.
    pub die_at_frame: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlConfig {
    pub socket: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtConfig {
    pub policy: RtPolicy,
    pub priority: i32,
    pub cpus: Vec<usize>,
    pub lock_memory: bool,
    pub require: bool,
    /// `rtkit` only (D-075): threads of this process the core does not
    /// create, by name (`comm`), that get `SCHED_RR` at `priority - 1`
    /// (the NDI receiver's `ndir:video`, `ndisrc:src` and `ndir:conn`). Empty = none.
    pub input_threads: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportConfig {
    pub dir: Option<PathBuf>,
}

/// One video-core run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub channel: ChannelId,
    pub mode: Mode,
    pub latency: OutputLatency,
    /// Stop after this many input frames; 0 = until the end of the stream.
    pub frames: u64,
    pub shm_prefix: String,
    pub input: InputConfig,
    pub output: OutputConfig,
    pub layers: LayersConfig,
    pub test_render: TestRenderConfig,
    pub control: ControlConfig,
    pub rt: RtConfig,
    /// `[fault]`: qualification-only fault injection (D-075).
    pub fault: FaultConfig,
    pub report: ReportConfig,
}

/// `[fault]` (D-075, card t_91918edb): a fault on one real-time thread,
/// armed once when `trigger` appears. Only a build with the `fault-inject`
/// feature accepts it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaultConfig {
    /// The thread (`notele-cap`, `notele-mix`, `notele-out`) and the fault.
    pub rt: Option<(&'static str, notele_ipc::rtmon::FaultSpec)>,
    pub trigger: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            channel: ChannelId(1),
            mode: Mode::RealTime,
            latency: DEFAULT_LATENCY,
            frames: 0,
            shm_prefix: ShmNames::DEFAULT_PREFIX.to_owned(),
            input: InputConfig {
                kind: InputKind::Sim,
                path: None,
                source: None,
                layout: PixelLayout::Planar16,
                raster: ImageSize::HD_1080,
                audio_channels: MAX_CHANNELS,
                anc: true,
                faults: None,
                trace: None,
            },
            output: OutputConfig {
                kind: OutputKind::Null,
                path: None,
                codec: "v210".to_owned(),
                name: "noTele".to_owned(),
                lead_frames: ASSUMED_DEVICE_LEAD_FRAMES,
            },
            layers: LayersConfig {
                source: LayerSource::Ring,
                offline_wait_ms: DEFAULT_OFFLINE_WAIT_MS,
            },
            test_render: TestRenderConfig {
                late_every: 0,
                die_at_frame: None,
            },
            control: ControlConfig { socket: None },
            rt: RtConfig {
                policy: RtPolicy::None,
                priority: 70,
                cpus: Vec::new(),
                lock_memory: false,
                require: false,
                input_threads: Vec::new(),
            },
            fault: FaultConfig::default(),
            report: ReportConfig { dir: None },
        }
    }
}

/// The default latency as an `OutputLatency`. Evaluated at compile time: if
/// `DEFAULT_LATENCY_FRAMES` ever left the legal range this would be a build
/// error, not a runtime panic.
const DEFAULT_LATENCY: OutputLatency =
    match OutputLatency::new(notele_core::time::DEFAULT_LATENCY_FRAMES) {
        Some(l) => l,
        None => panic!("DEFAULT_LATENCY_FRAMES is outside MIN..=MAX"),
    };

impl Config {
    /// `D`: ticks between a frame's capture and its hand-off on the host
    /// clock (`latency_frames - lead_frames`).
    pub fn handoff_ticks(&self) -> u64 {
        u64::from(
            self.latency
                .frames()
                .saturating_sub(self.output.lead_frames),
        )
    }

    /// Checks everything a parse cannot (cross-field rules). Also for configs
    /// built in code.
    pub fn validate(&self, origin: &str) -> Result<(), ConfigError> {
        let mut sink = Sink {
            text: "",
            problems: Vec::new(),
        };
        validate_into(self, &mut sink);
        if sink.problems.is_empty() {
            Ok(())
        } else {
            Err(ConfigError {
                origin: origin.to_owned(),
                problems: sink.problems,
            })
        }
    }

    /// Parses and validates TOML text; `origin` names the file in errors.
    pub fn from_toml_str(text: &str, origin: &str) -> Result<Config, ConfigError> {
        let mut sink = Sink {
            text,
            problems: Vec::new(),
        };
        let cfg = parse_inner(&mut sink);
        if let Some(cfg) = &cfg
            && sink.problems.is_empty()
        {
            validate_into(cfg, &mut sink);
        }
        match cfg {
            Some(c) if sink.problems.is_empty() => Ok(c),
            _ => {
                if sink.problems.is_empty() {
                    sink.at(Span { start: 0 }, "file", "the file could not be loaded");
                }
                let mut problems = sink.problems;
                problems.sort_by_key(|p| (p.line, p.col));
                Err(ConfigError {
                    origin: origin.to_owned(),
                    problems,
                })
            }
        }
    }

    /// Reads and parses a configuration file.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let origin = path.to_string_lossy().into_owned();
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError {
            origin: origin.clone(),
            problems: vec![ConfigProblem {
                line: 0,
                col: 0,
                key: "file".into(),
                message: e.to_string(),
            }],
        })?;
        Config::from_toml_str(&text, &origin)
    }
}

/// One located problem: `origin:line:col: key: message` (line and column
/// 0 when the problem has no place in the text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigProblem {
    pub line: u32,
    pub col: u32,
    pub key: String,
    pub message: String,
}

/// Every independent problem of one file, in file order. Never empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub origin: String,
    pub problems: Vec<ConfigProblem>,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.problems.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            if p.line == 0 {
                write!(f, "{}: {}: {}", self.origin, p.key, p.message)?;
            } else {
                write!(
                    f,
                    "{}:{}:{}: {}: {}",
                    self.origin, p.line, p.col, p.key, p.message
                )?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

/// 1-based line and character column of a byte offset.
pub fn line_col(text: &str, offset: usize) -> (u32, u32) {
    let mut o = offset.min(text.len());
    while !text.is_char_boundary(o) {
        o -= 1;
    }
    let before = &text[..o];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |p| p + 1);
    let col = before[line_start..].chars().count() + 1;
    (
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(col).unwrap_or(u32::MAX),
    )
}

// ---- the value tree -------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: usize,
}

#[derive(Clone, Debug)]
enum Node {
    Str(String),
    Int(i64),
    Bool(bool),
    Array(Vec<Item>),
    Table(Vec<Entry>),
    Other(&'static str),
}

impl Node {
    fn type_name(&self) -> &'static str {
        match self {
            Node::Str(_) => "string",
            Node::Int(_) => "integer",
            Node::Bool(_) => "boolean",
            Node::Array(_) => "array",
            Node::Table(_) => "table",
            Node::Other(s) => s,
        }
    }
}

#[derive(Clone, Debug)]
struct Item {
    span: Span,
    node: Node,
}

#[derive(Clone, Debug)]
struct Entry {
    key: String,
    key_span: Span,
    value: Item,
}

fn to_span(r: std::ops::Range<usize>) -> Span {
    Span { start: r.start }
}

fn convert(v: &Spanned<DeValue<'_>>) -> Item {
    let span = to_span(v.span());
    let node = match v.get_ref() {
        DeValue::String(s) => Node::Str(s.to_string()),
        DeValue::Integer(i) => match i64::from_str_radix(i.as_str(), i.radix()) {
            Ok(n) => Node::Int(n),
            Err(_) => Node::Other("integer beyond 64 bits"),
        },
        DeValue::Float(_) => Node::Other("float"),
        DeValue::Boolean(b) => Node::Bool(*b),
        DeValue::Datetime(_) => Node::Other("date-time"),
        DeValue::Array(a) => Node::Array(a.iter().map(convert).collect()),
        DeValue::Table(t) => convert_table(t),
    };
    Item { span, node }
}

fn convert_table(t: &DeTable<'_>) -> Node {
    let mut entries: Vec<Entry> = t
        .iter()
        .map(|(k, v)| Entry {
            key: k.get_ref().to_string(),
            key_span: to_span(k.span()),
            value: convert(v),
        })
        .collect();
    entries.sort_by_key(|e| e.key_span.start);
    Node::Table(entries)
}

// ---- the loader -----------------------------------------------------------

struct Sink<'t> {
    text: &'t str,
    problems: Vec<ConfigProblem>,
}

impl Sink<'_> {
    fn at(&mut self, span: Span, key: &str, message: impl Into<String>) {
        let (line, col) = if self.text.is_empty() {
            (0, 0)
        } else {
            line_col(self.text, span.start)
        };
        self.problems.push(ConfigProblem {
            line,
            col,
            key: key.to_owned(),
            message: message.into(),
        });
    }

    /// A problem with no place in the text (cross-field validation).
    fn rule(&mut self, key: &str, message: impl Into<String>) {
        self.problems.push(ConfigProblem {
            line: 0,
            col: 0,
            key: key.to_owned(),
            message: message.into(),
        });
    }
}

/// A table being read: every key read is marked, unread keys are errors.
struct Table<'a> {
    entries: &'a [Entry],
    read: Vec<bool>,
    path: String,
}

impl<'a> Table<'a> {
    fn new(item: &'a Item, path: &str, sink: &mut Sink<'_>) -> Option<Table<'a>> {
        match &item.node {
            Node::Table(entries) => Some(Table {
                entries,
                read: vec![false; entries.len()],
                path: path.to_owned(),
            }),
            other => {
                sink.at(
                    item.span,
                    path,
                    format!("expected a table, found {}", other.type_name()),
                );
                None
            }
        }
    }

    fn key_path(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    fn get(&mut self, key: &str) -> Option<&'a Item> {
        let i = self.entries.iter().position(|e| e.key == key)?;
        self.read[i] = true;
        Some(&self.entries[i].value)
    }

    /// Reads a string key through `f`; absent = `None`, a bad value is
    /// reported and `None`.
    fn text(&mut self, key: &str, sink: &mut Sink<'_>) -> Option<(&'a Item, &'a str)> {
        let item = self.get(key)?;
        let path = self.key_path(key);
        match &item.node {
            Node::Str(s) => Some((item, s.as_str())),
            other => {
                sink.at(
                    item.span,
                    &path,
                    format!("expected a string, found {}", other.type_name()),
                );
                None
            }
        }
    }

    /// An integer in `lo..=hi`.
    fn int(&mut self, key: &str, lo: i64, hi: i64, sink: &mut Sink<'_>) -> Option<i64> {
        let item = self.get(key)?;
        let path = self.key_path(key);
        match &item.node {
            Node::Int(n) if (lo..=hi).contains(n) => Some(*n),
            Node::Int(n) => {
                sink.at(item.span, &path, format!("{n} is outside {lo}..={hi}"));
                None
            }
            other => {
                sink.at(
                    item.span,
                    &path,
                    format!("expected an integer, found {}", other.type_name()),
                );
                None
            }
        }
    }

    fn bool(&mut self, key: &str, sink: &mut Sink<'_>) -> Option<bool> {
        let item = self.get(key)?;
        let path = self.key_path(key);
        match &item.node {
            Node::Bool(b) => Some(*b),
            other => {
                sink.at(
                    item.span,
                    &path,
                    format!("expected a boolean, found {}", other.type_name()),
                );
                None
            }
        }
    }

    /// A string from a fixed set, mapped by `choices`.
    fn choice<T: Copy>(
        &mut self,
        key: &str,
        choices: &[(&str, T)],
        sink: &mut Sink<'_>,
    ) -> Option<T> {
        let (item, s) = self.text(key, sink)?;
        let path = self.key_path(key);
        match choices.iter().find(|(name, _)| *name == s) {
            Some((_, v)) => Some(*v),
            None => {
                let names: Vec<String> = choices.iter().map(|(n, _)| format!("\"{n}\"")).collect();
                sink.at(
                    item.span,
                    &path,
                    format!("unknown value \"{s}\" (one of {})", names.join(" | ")),
                );
                None
            }
        }
    }

    /// `[[a, b], ...]`: half-open frame ranges, `a <= b`, both `>= 0`.
    fn ranges(&mut self, key: &str, sink: &mut Sink<'_>) -> Option<Vec<(u64, u64)>> {
        let item = self.get(key)?;
        let path = self.key_path(key);
        let Node::Array(a) = &item.node else {
            sink.at(
                item.span,
                &path,
                format!(
                    "expected an array of [a, b] frame ranges, found {}",
                    item.node.type_name()
                ),
            );
            return None;
        };
        let mut out = Vec::with_capacity(a.len());
        let mut ok = true;
        for (i, it) in a.iter().enumerate() {
            let k = format!("{path}[{i}]");
            let Node::Array(pair) = &it.node else {
                sink.at(
                    it.span,
                    &k,
                    format!("expected [a, b], found {}", it.node.type_name()),
                );
                ok = false;
                continue;
            };
            let vals: Vec<Option<u64>> = pair
                .iter()
                .map(|p| match &p.node {
                    Node::Int(n) if *n >= 0 => Some(*n as u64),
                    _ => None,
                })
                .collect();
            match vals.as_slice() {
                [Some(a), Some(b)] if a <= b => out.push((*a, *b)),
                [Some(_), Some(_)] => {
                    sink.at(it.span, &k, "range start is after its end");
                    ok = false;
                }
                _ => {
                    sink.at(it.span, &k, "expected two integers >= 0");
                    ok = false;
                }
            }
        }
        ok.then_some(out)
    }

    fn finish(self, sink: &mut Sink<'_>) {
        for (e, read) in self.entries.iter().zip(&self.read) {
            if !read {
                sink.at(
                    e.key_span,
                    &self.key_path(&e.key),
                    format!("unknown key '{}'", e.key),
                );
            }
        }
    }
}

const MODES: &[(&str, Mode)] = &[("realtime", Mode::RealTime), ("offline", Mode::Offline)];
const INPUT_KINDS: &[(&str, InputKind)] = &[
    ("sim", InputKind::Sim),
    ("file", InputKind::File),
    ("ndi", InputKind::Ndi),
];
const LAYOUTS: &[(&str, PixelLayout)] = &[
    ("planar16", PixelLayout::Planar16),
    ("v210", PixelLayout::V210),
];
const OUTPUT_KINDS: &[(&str, OutputKind)] = &[
    ("null", OutputKind::Null),
    ("check", OutputKind::Check),
    ("file", OutputKind::File),
    ("ndi", OutputKind::Ndi),
];
const LAYER_SOURCES: &[(&str, LayerSource)] = &[
    ("none", LayerSource::None),
    ("ring", LayerSource::Ring),
    ("test", LayerSource::Test),
];
const RT_POLICIES: &[(&str, RtPolicy)] = &[
    ("none", RtPolicy::None),
    ("fifo", RtPolicy::Fifo),
    ("rtkit", RtPolicy::Rtkit),
];

fn parse_inner(sink: &mut Sink<'_>) -> Option<Config> {
    let text = sink.text;
    if text.len() > MAX_FILE_BYTES {
        sink.at(
            Span { start: 0 },
            "file",
            format!(
                "file is {} bytes; the limit is {MAX_FILE_BYTES}",
                text.len()
            ),
        );
        return None;
    }
    let root = match DeTable::parse(text) {
        Ok(table) => Item {
            span: to_span(table.span()),
            node: convert_table(table.get_ref()),
        },
        Err(e) => {
            sink.at(
                Span {
                    start: e.span().map_or(0, |s| s.start),
                },
                "toml",
                format!("TOML syntax: {}", e.message()),
            );
            return None;
        }
    };
    let mut cfg = Config::default();
    let mut top = Table::new(&root, "", sink)?;

    if let Some(n) = top.int("channel", 0, i64::from(u16::MAX), sink) {
        cfg.channel = ChannelId(n as u16);
    }
    if let Some(m) = top.choice("mode", MODES, sink) {
        cfg.mode = m;
    }
    if let Some(item) = top.get("latency_frames") {
        match &item.node {
            Node::Int(n) => match u32::try_from(*n).ok().and_then(OutputLatency::new) {
                Some(l) => cfg.latency = l,
                None => sink.at(
                    item.span,
                    "latency_frames",
                    format!(
                        "{n} is outside {}..={} (SPEC §5.2)",
                        notele_core::time::MIN_LATENCY_FRAMES,
                        notele_core::time::MAX_LATENCY_FRAMES
                    ),
                ),
            },
            other => sink.at(
                item.span,
                "latency_frames",
                format!("expected an integer, found {}", other.type_name()),
            ),
        }
    }
    if let Some(n) = top.int("frames", 0, i64::MAX, sink) {
        cfg.frames = n as u64;
    }
    if let Some((item, s)) = top.text("shm_prefix", sink) {
        match ShmNames::new(s) {
            Ok(_) => cfg.shm_prefix = s.to_owned(),
            Err(_) => sink.at(
                item.span,
                "shm_prefix",
                format!("\"{s}\" is not 1 to 8 of [a-z0-9]"),
            ),
        }
    }

    if let Some(item) = top.get("input")
        && let Some(mut t) = Table::new(item, "input", sink)
    {
        if let Some(k) = t.choice("kind", INPUT_KINDS, sink) {
            cfg.input.kind = k;
        }
        if let Some((_, s)) = t.text("path", sink) {
            cfg.input.path = Some(PathBuf::from(s));
        }
        if let Some((_, s)) = t.text("source", sink) {
            cfg.input.source = Some(s.to_owned());
        }
        if let Some(l) = t.choice("layout", LAYOUTS, sink) {
            cfg.input.layout = l;
        }
        if let Some(w) = t.int("width", 1, i64::from(u32::MAX), sink) {
            cfg.input.raster.width = w as u32;
        }
        if let Some(h) = t.int("height", 1, i64::from(u32::MAX), sink) {
            cfg.input.raster.height = h as u32;
        }
        if let Some(c) = t.int("audio_channels", 0, i64::from(MAX_CHANNELS), sink) {
            cfg.input.audio_channels = c as u16;
        }
        if let Some(b) = t.bool("anc", sink) {
            cfg.input.anc = b;
        }
        if let Some((item, s)) = t.text("trace", sink) {
            if s.trim().is_empty() {
                sink.at(
                    item.span,
                    "input.trace",
                    "an empty path; omit the key for no trace",
                );
            } else {
                cfg.input.trace = Some(PathBuf::from(s));
            }
        }
        if let Some(fi) = t.get("faults")
            && let Some(mut f) = Table::new(fi, "input.faults", sink)
        {
            let mut script = FaultScript::default();
            if let Some(r) = f.ranges("no_signal", sink) {
                script.no_signal = r;
            }
            if let Some(r) = f.ranges("wrong_format", sink) {
                script.wrong_format = r;
            }
            if let Some(r) = f.ranges("timeout", sink) {
                script.timeout = r;
            }
            if let Some(e) = f.int("end_at", 0, i64::MAX, sink) {
                script.end_at = Some(e as u64);
            }
            f.finish(sink);
            cfg.input.faults = Some(script);
        }
        t.finish(sink);
    }

    if let Some(item) = top.get("output")
        && let Some(mut t) = Table::new(item, "output", sink)
    {
        if let Some(k) = t.choice("kind", OUTPUT_KINDS, sink) {
            cfg.output.kind = k;
        }
        if let Some((_, s)) = t.text("path", sink) {
            cfg.output.path = Some(PathBuf::from(s));
        }
        if let Some((_, s)) = t.text("codec", sink) {
            cfg.output.codec = s.to_owned();
        }
        if let Some((_, s)) = t.text("name", sink) {
            cfg.output.name = s.to_owned();
        }
        if let Some(n) = t.int("lead_frames", 0, i64::from(u32::MAX), sink) {
            cfg.output.lead_frames = n as u32;
        }
        t.finish(sink);
    }

    if let Some(item) = top.get("layers")
        && let Some(mut t) = Table::new(item, "layers", sink)
    {
        if let Some(s) = t.choice("source", LAYER_SOURCES, sink) {
            cfg.layers.source = s;
        }
        if let Some(n) = t.int("offline_wait_ms", 0, i64::MAX, sink) {
            cfg.layers.offline_wait_ms = n as u64;
        }
        t.finish(sink);
    }

    let mut test_render_present = false;
    if let Some(item) = top.get("test_render")
        && let Some(mut t) = Table::new(item, "test_render", sink)
    {
        test_render_present = true;
        if let Some(n) = t.int("late_every", 0, i64::MAX, sink) {
            cfg.test_render.late_every = n as u64;
        }
        if let Some(n) = t.int("die_at_frame", -1, i64::MAX, sink) {
            cfg.test_render.die_at_frame = (n >= 0).then_some(n as u64);
        }
        t.finish(sink);
    }
    if test_render_present && cfg.layers.source != LayerSource::Test {
        sink.rule(
            "test_render",
            "only meaningful with layers.source = \"test\"",
        );
    }

    if let Some(item) = top.get("control")
        && let Some(mut t) = Table::new(item, "control", sink)
    {
        if let Some((_, s)) = t.text("socket", sink) {
            cfg.control.socket = Some(PathBuf::from(s));
        }
        t.finish(sink);
    }

    if let Some(item) = top.get("rt")
        && let Some(mut t) = Table::new(item, "rt", sink)
    {
        if let Some(p) = t.choice("policy", RT_POLICIES, sink) {
            cfg.rt.policy = p;
        }
        if let Some(n) = t.int("priority", 1, 99, sink) {
            cfg.rt.priority = n as i32;
        }
        if let Some(ci) = t.get("cpus") {
            match &ci.node {
                Node::Array(a) => {
                    let mut cpus = Vec::with_capacity(a.len());
                    for (i, it) in a.iter().enumerate() {
                        match &it.node {
                            Node::Int(n) if *n >= 0 && *n < 4096 => cpus.push(*n as usize),
                            _ => sink.at(
                                it.span,
                                &format!("rt.cpus[{i}]"),
                                "expected a CPU index 0..4096",
                            ),
                        }
                    }
                    cfg.rt.cpus = cpus;
                }
                other => sink.at(
                    ci.span,
                    "rt.cpus",
                    format!("expected an array of integers, found {}", other.type_name()),
                ),
            }
        }
        if let Some(b) = t.bool("lock_memory", sink) {
            cfg.rt.lock_memory = b;
        }
        if let Some(b) = t.bool("require", sink) {
            cfg.rt.require = b;
        }
        if let Some(ti) = t.get("input_threads") {
            match &ti.node {
                Node::Array(a) => {
                    let mut names = Vec::with_capacity(a.len());
                    for (i, it) in a.iter().enumerate() {
                        match &it.node {
                            // Only the measured NDI receive threads (D-075).
                            Node::Str(s) => match notele_ipc::rtmon::check_eligible(
                                s,
                                notele_ipc::rtmon::CORE_INPUT_THREADS,
                            ) {
                                Ok(()) => names.push(s.clone()),
                                Err(e) => sink.at(it.span, &format!("rt.input_threads[{i}]"), e),
                            },
                            _ => sink.at(
                                it.span,
                                &format!("rt.input_threads[{i}]"),
                                "expected a thread name",
                            ),
                        }
                    }
                    cfg.rt.input_threads = names;
                }
                other => sink.at(
                    ti.span,
                    "rt.input_threads",
                    format!("expected an array of strings, found {}", other.type_name()),
                ),
            }
        }
        t.finish(sink);
    }

    if let Some(item) = top.get("fault")
        && let Some(mut t) = Table::new(item, "fault", sink)
    {
        // Reported with the file's other problems, not only as a rule
        // after a clean parse: a file with any other problem still says
        // that this build takes no faults (fault-inject-probe.sh).
        if !cfg!(feature = "fault-inject") {
            sink.at(item.span, "fault", notele_ipc::rtmon::FAULT_FEATURE_REFUSAL);
        }
        if let Some((it, v)) = t.text("rt", sink) {
            match notele_ipc::rtmon::parse_core_fault(v) {
                Ok(f) => cfg.fault.rt = Some(f),
                Err(e) => sink.at(it.span, "fault.rt", e),
            }
        }
        if let Some((it, v)) = t.text("trigger", sink) {
            match notele_ipc::rtmon::check_trigger(Path::new(v)) {
                Ok(()) => cfg.fault.trigger = Some(PathBuf::from(v)),
                Err(e) => sink.at(it.span, "fault.trigger", e),
            }
        }
        t.finish(sink);
    }

    if let Some(item) = top.get("report")
        && let Some(mut t) = Table::new(item, "report", sink)
    {
        if let Some((_, s)) = t.text("dir", sink) {
            cfg.report.dir = Some(PathBuf::from(s));
        }
        t.finish(sink);
    }

    top.finish(sink);
    Some(cfg)
}

/// Cross-field rules (SPEC §3.5, §5.2, §11.3).
fn validate_into(cfg: &Config, sink: &mut Sink<'_>) {
    let l = cfg.latency.frames();
    if cfg.output.lead_frames + 1 >= l {
        sink.rule(
            "output.lead_frames",
            format!(
                "{} must be < latency_frames - 1 = {} (the host window must be at least one frame, SPEC §5.2)",
                cfg.output.lead_frames,
                l.saturating_sub(1)
            ),
        );
    }
    // Always true for 3..=5 and lead >= 0; kept as a rule so the output
    // buffer capacity (`core::OUT_BUFFERS`) can never be outrun by a
    // configuration (review round 4, F1).
    if cfg.handoff_ticks() > super::core::MAX_HANDOFF_TICKS {
        sink.rule(
            "latency_frames",
            format!(
                "handoff {} (latency_frames - lead_frames) exceeds MAX_HANDOFF_TICKS {}",
                cfg.handoff_ticks(),
                super::core::MAX_HANDOFF_TICKS
            ),
        );
    }
    if ShmNames::new(&cfg.shm_prefix).is_err() {
        sink.rule(
            "shm_prefix",
            format!("\"{}\" is not 1 to 8 of [a-z0-9]", cfg.shm_prefix),
        );
    }
    match cfg.input.kind {
        InputKind::Sim => {
            let w = cfg.input.raster.width;
            let h = cfg.input.raster.height;
            if !w.is_multiple_of(6) || w < 64 {
                sink.rule(
                    "input.width",
                    format!(
                        "{w} must be a multiple of 6 (v210 groups) and at least 64 (frame code)"
                    ),
                );
            }
            if h == 0 {
                sink.rule("input.height", "must be at least 1");
            }
            if cfg.input.audio_channels > MAX_CHANNELS {
                sink.rule(
                    "input.audio_channels",
                    format!("{} is more than {MAX_CHANNELS}", cfg.input.audio_channels),
                );
            }
            if cfg.input.path.is_some() {
                sink.rule("input.path", "only for input.kind = \"file\"");
            }
            if cfg.input.source.is_some() {
                sink.rule("input.source", "only for input.kind = \"ndi\"");
            }
            if cfg.input.trace.is_some() {
                sink.rule(
                    "input.trace",
                    "only for input.kind = \"file\" or \"ndi\" (the simulator has no pipeline to trace)",
                );
            }
        }
        InputKind::File => {
            if cfg!(not(feature = "file")) {
                sink.rule("input.kind", "built without the `file` feature");
            }
            if cfg.input.path.is_none() {
                sink.rule("input.path", "required for input.kind = \"file\"");
            }
            if cfg.input.layout != PixelLayout::Planar16 {
                sink.rule("input.layout", "file input is always planar16");
            }
            if cfg.input.source.is_some() {
                sink.rule("input.source", "only for input.kind = \"ndi\"");
            }
        }
        InputKind::Ndi => {
            if cfg!(not(feature = "ndi")) {
                sink.rule("input.kind", "built without the `ndi` feature");
            }
            if cfg.input.path.is_some() {
                sink.rule("input.path", "only for input.kind = \"file\"");
            }
            if cfg.input.layout != PixelLayout::Planar16 {
                sink.rule("input.layout", "NDI input is always planar16");
            }
            if cfg.input.audio_channels > MAX_CHANNELS {
                sink.rule(
                    "input.audio_channels",
                    format!("{} is more than {MAX_CHANNELS}", cfg.input.audio_channels),
                );
            }
            #[cfg(feature = "ndi")]
            if let Some(s) = &cfg.input.source
                && let Err(e) = notele_io::ndi::SenderRef::parse(s)
            {
                sink.rule("input.source", e.to_string());
            }
            if cfg.mode == Mode::Offline {
                sink.rule("mode", "a live NDI input runs in realtime mode only");
            }
        }
    }
    match cfg.output.kind {
        OutputKind::File => {
            if cfg!(not(feature = "file")) {
                sink.rule("output.kind", "built without the `file` feature");
            }
            if cfg.output.path.is_none() {
                sink.rule("output.path", "required for output.kind = \"file\"");
            }
            #[cfg(feature = "file")]
            if let Err(e) = notele_io::file::FileCodec::parse(&cfg.output.codec) {
                sink.rule("output.codec", e.to_string());
            }
        }
        OutputKind::Ndi => {
            if cfg!(not(feature = "ndi")) {
                sink.rule("output.kind", "built without the `ndi` feature");
            }
            if cfg.output.path.is_some() {
                sink.rule("output.path", "only for output.kind = \"file\"");
            }
            if cfg.output.name.trim().is_empty() {
                sink.rule("output.name", "the NDI sender needs a name");
            }
            if cfg.mode == Mode::Offline {
                sink.rule("mode", "an NDI output runs in realtime mode only");
            }
        }
        OutputKind::Null | OutputKind::Check => {
            if cfg.output.path.is_some() {
                sink.rule("output.path", "only for output.kind = \"file\"");
            }
        }
    }
    if cfg.layers.source != LayerSource::None && cfg.input.kind == InputKind::Sim {
        let w = cfg.input.raster.width;
        let h = cfg.input.raster.height;
        if !w.is_multiple_of(LAYER_TILE_WIDTH_PX) || !h.is_multiple_of(LAYER_TILE_HEIGHT_PX) {
            sink.rule(
                "input.width",
                format!(
                    "{w}x{h} is not whole layer tiles of {LAYER_TILE_WIDTH_PX}x{LAYER_TILE_HEIGHT_PX} (SPEC §11.3); use layers.source = \"none\" or a tile-aligned raster"
                ),
            );
        }
    }
    if cfg.layers.source == LayerSource::Test {
        let w = cfg.input.raster.width;
        let h = cfg.input.raster.height;
        if w < TEST_RENDER_MIN_WIDTH || h < TEST_RENDER_MIN_HEIGHT {
            sink.rule(
                "layers.source",
                format!(
                    "the test render needs a raster of at least {TEST_RENDER_MIN_WIDTH}x{TEST_RENDER_MIN_HEIGHT}, got {w}x{h}"
                ),
            );
        }
    }
    if cfg.mode == Mode::Offline
        && cfg.layers.source != LayerSource::None
        && cfg.layers.offline_wait_ms == 0
    {
        sink.rule(
            "layers.offline_wait_ms",
            "must be > 0 when a layer source is configured",
        );
    }
    if cfg.rt.policy != RtPolicy::None && !(1..=99).contains(&cfg.rt.priority) {
        sink.rule(
            "rt.priority",
            format!("{} is outside 1..=99", cfg.rt.priority),
        );
    }
    if !cfg.rt.input_threads.is_empty() && cfg.rt.policy != RtPolicy::Rtkit {
        sink.rule("rt.input_threads", "needs rt.policy = \"rtkit\"");
    }
    if cfg.fault.rt.is_some() != cfg.fault.trigger.is_some() {
        sink.rule("fault", "needs both rt and trigger");
    }
    if (cfg.fault.rt.is_some() || cfg.fault.trigger.is_some()) && !cfg!(feature = "fault-inject") {
        sink.rule("fault", notele_ipc::rtmon::FAULT_FEATURE_REFUSAL);
    }
    if !cfg.rt.input_threads.is_empty() && cfg.rt.priority < 2 {
        sink.rule(
            "rt.input_threads",
            "needs rt.priority >= 2 (input threads run at priority - 1)",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"
channel = 3
mode = "realtime"
latency_frames = 4
frames = 900
shm_prefix = "t42"

[input]
kind = "sim"
layout = "v210"
width = 384
height = 288
audio_channels = 8
anc = false
[input.faults]
no_signal = [[300, 330]]
wrong_format = [[450, 460]]
timeout = [[520, 522]]
end_at = 900

[output]
kind = "check"
lead_frames = 1

[layers]
source = "test"
offline_wait_ms = 500

[test_render]
late_every = 13
die_at_frame = 700

[control]
socket = "/tmp/notele-video-test.sock"

[rt]
policy = "fifo"
priority = 55
cpus = [2, 3]
lock_memory = true
require = false

[report]
dir = "target/notele-video/t"
"#;

    #[test]
    fn full_file_parses() {
        let c = Config::from_toml_str(FULL, "full.toml").unwrap();
        assert_eq!(c.channel, ChannelId(3));
        assert_eq!(c.mode, Mode::RealTime);
        assert_eq!(c.latency.frames(), 4);
        assert_eq!(c.frames, 900);
        assert_eq!(c.shm_prefix, "t42");
        assert_eq!(c.input.kind, InputKind::Sim);
        assert_eq!(c.input.layout, PixelLayout::V210);
        assert_eq!((c.input.raster.width, c.input.raster.height), (384, 288));
        assert_eq!(c.input.audio_channels, 8);
        assert!(!c.input.anc);
        let f = c.input.faults.clone().unwrap();
        assert_eq!(f.no_signal, vec![(300, 330)]);
        assert_eq!(f.wrong_format, vec![(450, 460)]);
        assert_eq!(f.timeout, vec![(520, 522)]);
        assert_eq!(f.end_at, Some(900));
        assert_eq!(c.output.kind, OutputKind::Check);
        assert_eq!(c.output.lead_frames, 1);
        assert_eq!(c.layers.source, LayerSource::Test);
        assert_eq!(c.layers.offline_wait_ms, 500);
        assert_eq!(c.test_render.late_every, 13);
        assert_eq!(c.test_render.die_at_frame, Some(700));
        assert_eq!(
            c.control.socket.as_deref(),
            Some(Path::new("/tmp/notele-video-test.sock"))
        );
        assert_eq!(c.rt.policy, RtPolicy::Fifo);
        assert_eq!(c.rt.priority, 55);
        assert_eq!(c.rt.cpus, vec![2, 3]);
        assert!(c.rt.lock_memory);
        assert!(!c.rt.require);
        assert_eq!(
            c.report.dir.as_deref(),
            Some(Path::new("target/notele-video/t"))
        );
        assert_eq!(c.handoff_ticks(), 3);
    }

    #[test]
    fn defaults_are_filled() {
        let c = Config::from_toml_str("", "empty.toml").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.channel, ChannelId(1));
        assert_eq!(c.mode, Mode::RealTime);
        assert_eq!(c.latency.frames(), 4);
        assert_eq!(c.frames, 0);
        assert_eq!(c.shm_prefix, "ntl");
        assert_eq!(c.input.kind, InputKind::Sim);
        assert_eq!(c.input.layout, PixelLayout::Planar16);
        assert_eq!(c.input.raster, ImageSize::HD_1080);
        assert_eq!(c.input.audio_channels, 16);
        assert!(c.input.anc);
        assert_eq!(c.input.faults, None);
        assert_eq!(c.output.kind, OutputKind::Null);
        assert_eq!(c.output.lead_frames, 1);
        assert_eq!(c.output.codec, "v210");
        assert_eq!(c.layers.source, LayerSource::Ring);
        assert_eq!(c.layers.offline_wait_ms, 10_000);
        assert_eq!(c.test_render.late_every, 0);
        assert_eq!(c.test_render.die_at_frame, None);
        assert_eq!(c.control.socket, None);
        assert_eq!(c.rt.policy, RtPolicy::None);
        assert_eq!(c.report.dir, None);
        Config::default().validate("default").unwrap();
        // A partial table keeps the other defaults.
        let c = Config::from_toml_str(
            "[input]\nwidth = 960\nheight = 540\n[layers]\nsource = \"none\"\n",
            "p",
        )
        .unwrap();
        assert_eq!((c.input.raster.width, c.input.raster.height), (960, 540));
        assert_eq!(c.input.audio_channels, 16);
        let c = Config::from_toml_str(
            "[test_render]\ndie_at_frame = -1\n[layers]\nsource = \"test\"\n",
            "p",
        )
        .unwrap();
        assert_eq!(c.test_render.die_at_frame, None);
    }

    #[test]
    fn unknown_key_names_the_path() {
        let e =
            Config::from_toml_str("[input]\nkind = \"sim\"\nwidht = 1920\n", "c.toml").unwrap_err();
        assert_eq!(e.problems.len(), 1);
        assert_eq!(e.problems[0].key, "input.widht");
        assert_eq!(
            e.to_string(),
            "c.toml:3:1: input.widht: unknown key 'widht'"
        );
        let e = Config::from_toml_str("bogus = 1\n", "c.toml").unwrap_err();
        assert_eq!(e.to_string(), "c.toml:1:1: bogus: unknown key 'bogus'");
        let e = Config::from_toml_str("[input.faults]\nnosignal = []\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("input.faults.nosignal: unknown key 'nosignal'"),
            "{e}"
        );
        let e = Config::from_toml_str("[rt]\nnice = 3\n", "c.toml").unwrap_err();
        assert!(e.to_string().contains("rt.nice: unknown key 'nice'"), "{e}");
    }

    #[test]
    fn latency_bounds() {
        let e = Config::from_toml_str("latency_frames = 2\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("c.toml:1:18: latency_frames: 2 is outside 3..=5"),
            "{e}"
        );
        let e = Config::from_toml_str("latency_frames = 6\n", "c.toml").unwrap_err();
        assert!(
            e.to_string().contains("latency_frames: 6 is outside 3..=5"),
            "{e}"
        );
        for l in 3..=5 {
            let c = Config::from_toml_str(&format!("latency_frames = {l}\n"), "c").unwrap();
            assert_eq!(c.latency.frames(), l);
        }
        let e = Config::from_toml_str("latency_frames = \"4\"\n", "c.toml").unwrap_err();
        assert!(
            e.to_string().contains("expected an integer, found string"),
            "{e}"
        );
    }

    #[test]
    fn lead_must_leave_a_host_window() {
        // lead >= L - 1 is rejected; lead = L - 2 is the largest allowed.
        let e = Config::from_toml_str("latency_frames = 4\n[output]\nlead_frames = 3\n", "c.toml")
            .unwrap_err();
        assert!(
            e.to_string()
                .contains("c.toml: output.lead_frames: 3 must be < latency_frames - 1 = 3"),
            "{e}"
        );
        let e = Config::from_toml_str("latency_frames = 4\n[output]\nlead_frames = 4\n", "c.toml")
            .unwrap_err();
        assert_eq!(e.problems[0].key, "output.lead_frames");
        let c = Config::from_toml_str("latency_frames = 4\n[output]\nlead_frames = 2\n", "c.toml")
            .unwrap();
        assert_eq!(c.handoff_ticks(), 2);
        let c = Config::from_toml_str("latency_frames = 3\n[output]\nlead_frames = 1\n", "c.toml")
            .unwrap();
        assert_eq!(c.handoff_ticks(), 2);
        let e = Config::from_toml_str("latency_frames = 3\n[output]\nlead_frames = 2\n", "c.toml")
            .unwrap_err();
        assert_eq!(e.problems[0].key, "output.lead_frames");
        // The same rule through validate() on a built config.
        let mut c = Config::default();
        c.output.lead_frames = 3;
        let e = c.validate("built").unwrap_err();
        assert_eq!(
            e.to_string(),
            "built: output.lead_frames: 3 must be < latency_frames - 1 = 3 (the host window must be at least one frame, SPEC §5.2)"
        );
    }

    #[cfg(not(feature = "file"))]
    #[test]
    fn file_kinds_need_the_feature() {
        let e = Config::from_toml_str("[input]\nkind = \"file\"\npath = \"a.mov\"\n", "c.toml")
            .unwrap_err();
        assert!(
            e.to_string()
                .contains("input.kind: built without the `file` feature"),
            "{e}"
        );
        let e = Config::from_toml_str("[output]\nkind = \"file\"\npath = \"a.mov\"\n", "c.toml")
            .unwrap_err();
        assert!(
            e.to_string()
                .contains("output.kind: built without the `file` feature"),
            "{e}"
        );
    }

    /// `[input] trace` (D-069 a): a path for a file or NDI input, a
    /// located error otherwise.
    #[test]
    fn input_trace_is_parsed_and_checked() {
        assert_eq!(Config::default().input.trace, None);
        let e = Config::from_toml_str("[input]\ntrace = \"t.csv\"\n", "c.toml").unwrap_err();
        assert!(
            e.to_string().contains(
                "input.trace: only for input.kind = \"file\" or \"ndi\" (the simulator has no pipeline to trace)"
            ),
            "{e}"
        );
        let e =
            Config::from_toml_str("[input]\nkind = \"sim\"\ntrace = 3\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("c.toml:3:9: input.trace: expected a string, found integer"),
            "{e}"
        );
        let e = Config::from_toml_str("[input]\ntrace = \" \"\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("c.toml:2:9: input.trace: an empty path; omit the key for no trace"),
            "{e}"
        );
        if cfg!(feature = "file") {
            let c = Config::from_toml_str(
                "[input]\nkind = \"file\"\npath = \"a.mov\"\ntrace = \"t/in.csv\"\n[layers]\nsource = \"none\"\n",
                "c.toml",
            )
            .unwrap();
            assert_eq!(c.input.trace, Some(PathBuf::from("t/in.csv")));
        }
    }

    #[test]
    fn file_kinds_need_a_path() {
        let e = Config::from_toml_str("[input]\nkind = \"file\"\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("input.path: required for input.kind = \"file\""),
            "{e}"
        );
        let e = Config::from_toml_str("[output]\nkind = \"file\"\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("output.path: required for output.kind = \"file\""),
            "{e}"
        );
        let e = Config::from_toml_str("[output]\nkind = \"null\"\npath = \"x\"\n", "c.toml")
            .unwrap_err();
        assert!(
            e.to_string()
                .contains("output.path: only for output.kind = \"file\""),
            "{e}"
        );
    }

    #[test]
    fn value_checks() {
        let e = Config::from_toml_str("mode = \"fast\"\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("mode: unknown value \"fast\" (one of \"realtime\" | \"offline\")"),
            "{e}"
        );
        let e = Config::from_toml_str("channel = 70000\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("channel: 70000 is outside 0..=65535"),
            "{e}"
        );
        let e = Config::from_toml_str("shm_prefix = \"Toolong12\"\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("shm_prefix: \"Toolong12\" is not 1 to 8 of [a-z0-9]"),
            "{e}"
        );
        let e = Config::from_toml_str(
            "[input]\nwidth = 100\n[layers]\nsource = \"none\"\n",
            "c.toml",
        )
        .unwrap_err();
        assert!(
            e.to_string()
                .contains("input.width: 100 must be a multiple of 6"),
            "{e}"
        );
        let e =
            Config::from_toml_str("[input]\nwidth = 960\nheight = 540\n", "c.toml").unwrap_err();
        assert!(e.to_string().contains("not whole layer tiles"), "{e}");
        let e = Config::from_toml_str(
            "[input]\nwidth = 192\nheight = 144\n[layers]\nsource = \"test\"\n",
            "c.toml",
        )
        .unwrap_err();
        assert!(
            e.to_string()
                .contains("test render needs a raster of at least 384x288"),
            "{e}"
        );
        let e = Config::from_toml_str("[input]\naudio_channels = 17\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("input.audio_channels: 17 is outside 0..=16"),
            "{e}"
        );
        let e = Config::from_toml_str("[test_render]\nlate_every = 2\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("test_render: only meaningful with layers.source = \"test\""),
            "{e}"
        );
        let e =
            Config::from_toml_str("[input.faults]\nno_signal = [[5, 2]]\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("input.faults.no_signal[0]: range start is after its end"),
            "{e}"
        );
        let e = Config::from_toml_str("[input.faults]\ntimeout = [[1]]\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("input.faults.timeout[0]: expected two integers >= 0"),
            "{e}"
        );
        let e = Config::from_toml_str("[rt]\npriority = 100\n", "c.toml").unwrap_err();
        assert!(
            e.to_string().contains("rt.priority: 100 is outside 1..=99"),
            "{e}"
        );
        let e = Config::from_toml_str("[rt]\ncpus = [1, -1]\n", "c.toml").unwrap_err();
        let c =
            Config::from_toml_str("[rt]\npolicy = \"rtkit\"\npriority = 20\n", "c.toml").unwrap();
        assert_eq!((c.rt.policy, c.rt.priority), (RtPolicy::Rtkit, 20));
        let c = Config::from_toml_str(
            "[rt]\npolicy = \"rtkit\"\npriority = 20\ninput_threads = [\"ndir:video\", \"ndisrc:src\"]\n",
            "c.toml",
        )
        .unwrap();
        assert_eq!(c.rt.input_threads, vec!["ndir:video", "ndisrc:src"]);
        for (bad_toml, want) in [
            (
                "[rt]\ninput_threads = [\"ndir:video\"]\n",
                "needs rt.policy = \"rtkit\"",
            ),
            (
                "[rt]\npolicy = \"rtkit\"\npriority = 1\ninput_threads = [\"ndir:video\"]\n",
                "priority >= 2",
            ),
            (
                "[rt]\npolicy = \"rtkit\"\ninput_threads = [\"a-name-of-16-byt\"]\n",
                "rt.input_threads[0]",
            ),
            (
                "[rt]\npolicy = \"rtkit\"\ninput_threads = \"x\"\n",
                "expected an array of strings",
            ),
        ] {
            let err = Config::from_toml_str(bad_toml, "c.toml").unwrap_err();
            assert!(err.to_string().contains(want), "{bad_toml}: {err}");
        }
        // Only the measured NDI receive threads; never an engine thread
        // (review round 1 of D-075, R3).
        for (name, want) in [
            ("notele-rtw", "is reserved"),
            ("notele-log", "is reserved"),
            ("gst-worker", "needs a measurement and a code change"),
            (
                "[vkps] Update",
                "eligible: \"ndir:video\", \"ndisrc:src\", \"ndir:conn\"",
            ),
        ] {
            let toml = format!(
                "[rt]\npolicy = \"rtkit\"\npriority = 20\ninput_threads = [\"ndir:video\", {name:?}]\n"
            );
            let err = Config::from_toml_str(&toml, "c.toml")
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("rt.input_threads[1]") && err.contains(want),
                "{name}: {err}"
            );
        }
        let bad = Config::from_toml_str("[rt]\npolicy = \"rr\"\n", "c.toml").unwrap_err();
        assert!(bad.to_string().contains("rt.policy"), "{bad}");
        assert!(
            e.to_string().contains("rt.cpus[1]: expected a CPU index"),
            "{e}"
        );
        let e = Config::from_toml_str("frames = 1.5\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("frames: expected an integer, found float"),
            "{e}"
        );
        let e = Config::from_toml_str("[input]\nanc = \"yes\"\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("input.anc: expected a boolean, found string"),
            "{e}"
        );
        let e = Config::from_toml_str("input = 3\n", "c.toml").unwrap_err();
        assert!(
            e.to_string()
                .contains("input: expected a table, found integer"),
            "{e}"
        );
        let e = Config::from_toml_str("mode = \n", "c.toml").unwrap_err();
        assert_eq!(e.problems[0].key, "toml");
        // Several problems are all reported, in file order.
        let e = Config::from_toml_str("bogus = 1\nlatency_frames = 9\n", "c.toml").unwrap_err();
        assert_eq!(e.problems.len(), 2);
        assert_eq!(e.problems[0].key, "bogus");
        assert_eq!(e.problems[1].key, "latency_frames");
    }

    /// The repo's Prove configurations parse and validate (DESIGN §11).
    #[test]
    fn repo_prove_configs_parse() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
        let c = Config::load(&root.join("rtfile.toml")).unwrap();
        assert_eq!(
            (c.mode, c.frames, c.latency.frames()),
            (Mode::RealTime, 900, 4)
        );
        assert_eq!(c.input.layout, PixelLayout::Planar16);
        assert_eq!(c.input.raster, ImageSize::HD_1080);
        assert_eq!((c.input.audio_channels, c.input.anc), (16, true));
        let f = c.input.faults.clone().unwrap();
        assert_eq!(f.no_signal, vec![(300, 330)]);
        assert_eq!(f.wrong_format, vec![(450, 460)]);
        assert_eq!(f.timeout, vec![(520, 522)]);
        assert_eq!(c.output.kind, OutputKind::Check);
        assert_eq!(c.layers.source, LayerSource::Test);
        assert_eq!(c.test_render.late_every, 13);
        assert_eq!(c.test_render.die_at_frame, Some(700));
        assert!(c.control.socket.is_some());
        assert_eq!(c.handoff_ticks(), 3);
        let v = Config::load(&root.join("rtfile-v210.toml")).unwrap();
        assert_eq!(v.input.layout, PixelLayout::V210);
        assert_eq!(v.frames, 600);
        assert_eq!(v.input.faults, None);
        assert_eq!(v.test_render.die_at_frame, None);
        assert_ne!(v.shm_prefix, c.shm_prefix, "runs never share a ring");
        // The file-output configuration parses with the feature and is
        // refused without it, naming the feature.
        let m = Config::load(&root.join("rtfile-mov.toml"));
        if cfg!(feature = "file") {
            let m = m.unwrap();
            assert_eq!(
                (m.output.kind, m.input.audio_channels),
                (OutputKind::File, 0)
            );
        } else {
            let e = m.unwrap_err();
            assert!(
                e.to_string().contains("built without the `file` feature"),
                "{e}"
            );
        }
    }

    #[test]
    fn load_reports_a_missing_file() {
        let e = Config::load(Path::new("/nonexistent/notele-video.toml")).unwrap_err();
        assert_eq!(e.problems[0].key, "file");
        assert!(e.origin.ends_with("notele-video.toml"));
        assert_eq!(line_col("ab\ncd", 3), (2, 1));
    }

    /// `[fault]` parses in every build; a build without `fault-inject`
    /// refuses it with the contract's words.
    #[test]
    fn fault_table() {
        let toml = "[fault]\nrt = \"out:spin:150\"\ntrigger = \"/run/t\"\n";
        let r = Config::from_toml_str(toml, "c.toml");
        if cfg!(feature = "fault-inject") {
            let c = r.unwrap();
            let (thread, spec) = c.fault.rt.unwrap();
            assert_eq!(
                (thread, spec.to_string()),
                ("notele-out", "spin:150".to_owned())
            );
            assert_eq!(c.fault.trigger, Some(PathBuf::from("/run/t")));
        } else {
            let e = r.unwrap_err().to_string();
            assert!(
                e.contains(
                    "needs a build with --features fault-inject (qualification only, never a show build)"
                ),
                "{e}"
            );
        }
        for (bad, want) in [
            (
                "[fault]\nrt = \"out:spin:150\"\n",
                if cfg!(feature = "fault-inject") {
                    "needs both rt and trigger"
                } else {
                    "needs a build with --features fault-inject"
                },
            ),
            (
                "[fault]\nrt = \"gpu:spin:1\"\ntrigger = \"/t\"\n",
                "fault.rt",
            ),
            (
                "[fault]\nrt = \"cap:spin:1\"\ntrigger = \"t\"\n",
                "absolute path",
            ),
            (
                "[fault]\nrt = \"cap:duty:1\"\ntrigger = \"/t\"\n",
                "duty needs",
            ),
            ("[fault]\nwhat = 1\n", "fault.what"),
        ] {
            let e = Config::from_toml_str(bad, "c.toml")
                .unwrap_err()
                .to_string();
            assert!(e.contains(want), "{bad}: {e}");
        }
        assert_eq!(Config::default().fault, FaultConfig::default());
        // Beside another problem of the file the refusal is still reported
        // (scripts/hil/fault-inject-probe.sh relies on it).
        let e = Config::from_toml_str(
            "never_valid = 1\n[fault]\nrt = \"mix:sleep:1\"\ntrigger = \"/t\"\n",
            "c.toml",
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("never_valid"), "{e}");
        assert_eq!(
            e.contains("needs a build with --features fault-inject"),
            !cfg!(feature = "fault-inject"),
            "{e}"
        );
    }
}
