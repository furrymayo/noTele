//! The supervisor's configuration file (D-067 a): `format =
//! "notele-supervisor"`, schema 1, read with `toml::de::DeTable` like the
//! video core's and control's files (parse-only, no serde). Unknown keys are
//! errors; every error names the file, line and column.
//!
//! ```toml
//! format = "notele-supervisor"
//! schema_version = 1
//! shm_prefix = "ntl"                  # default "ntl": 1 to 8 of [a-z0-9]
//! channels = [1]                      # the channels whose cores it watches and renders it runs
//! start_grace_ms = 20000              # default 20000 (1000 to 600000): first heartbeat due by then
//! events_file = "/var/log/notele/supervisor-events.jsonl"   # optional; relative = to this file
//!
//! [control]
//! argv = ["/opt/notele/bin/notele-control", "--config", "/etc/notele/control.toml"]
//!
//! [render]                            # optional: no table = no render is run
//! argv = ["/opt/notele/bin/notele-render", "--prefix", "{prefix}", "--channel", "{channel}"]
//! ```
//!
//! An `argv` is executed directly, never through a shell: its first word
//! must be an absolute path (D-067 g), and `{prefix}` and `{channel}` in any
//! word are replaced by the prefix and the channel number.

use std::fmt;
use std::path::{Path, PathBuf};

use notele_core::ChannelId;
use notele_ipc::ShmNames;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

pub const FORMAT: &str = "notele-supervisor";
pub const SCHEMA_VERSION: i64 = 1;
/// Largest configuration file, bytes.
pub const MAX_FILE_BYTES: usize = 64 * 1024;
/// `start_grace_ms` default (D-067 b): the render opens the GPU and the
/// venue before it attaches and beats, seconds on the first-use workstation.
pub const DEFAULT_START_GRACE_MS: u64 = 20_000;

/// A parsed supervisor configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SupervisorConfig {
    pub shm_prefix: String,
    pub channels: Vec<ChannelId>,
    pub start_grace_ms: u64,
    pub events_file: Option<PathBuf>,
    pub control_argv: Vec<String>,
    /// `None`: no render is run (control alone).
    pub render_argv: Option<Vec<String>>,
}

impl SupervisorConfig {
    /// `argv` with `{prefix}` and `{channel}` replaced (`channel` `None`
    /// leaves `{channel}` as it is).
    pub fn expand(&self, argv: &[String], channel: Option<ChannelId>) -> Vec<String> {
        argv.iter()
            .map(|w| {
                let w = w.replace("{prefix}", &self.shm_prefix);
                match channel {
                    Some(c) => w.replace("{channel}", &c.0.to_string()),
                    None => w,
                }
            })
            .collect()
    }

    /// Parses the file's text; a relative `events_file` resolves against
    /// `base` (the configuration file's directory).
    pub fn from_toml_str(
        origin: &str,
        text: &str,
        base: &Path,
    ) -> Result<SupervisorConfig, ConfigFault> {
        let mut sink = Sink {
            origin,
            text,
            problems: Vec::new(),
        };
        if text.len() > MAX_FILE_BYTES {
            sink.top(format!(
                "file is {} bytes; the limit is {MAX_FILE_BYTES}",
                text.len()
            ));
            return Err(sink.fault());
        }
        let root = match DeTable::parse(text) {
            Ok(t) => t,
            Err(e) => {
                let off = e.span().map_or(0, |s| s.start);
                sink.at(off..off, format!("TOML syntax: {}", e.message()));
                return Err(sink.fault());
            }
        };
        let mut format_ok = false;
        let mut schema_ok = false;
        let mut cfg = SupervisorConfig {
            shm_prefix: ShmNames::DEFAULT_PREFIX.to_owned(),
            channels: Vec::new(),
            start_grace_ms: DEFAULT_START_GRACE_MS,
            events_file: None,
            control_argv: Vec::new(),
            render_argv: None,
        };
        let mut channels_seen = false;
        for (k, v) in root.get_ref().iter() {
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
                "shm_prefix" => {
                    if let Some(s) = string(v, "shm_prefix", &mut sink) {
                        match ShmNames::new(&s) {
                            Ok(_) => cfg.shm_prefix = s,
                            Err(_) => sink.at(
                                v.span(),
                                format!("shm_prefix `{s}`: expected 1 to 8 of [a-z0-9]"),
                            ),
                        }
                    }
                }
                "channels" => {
                    channels_seen = true;
                    cfg.channels = channel_list(v, &mut sink);
                }
                "start_grace_ms" => {
                    if let Some(n) = integer(v, "start_grace_ms", 1_000..=600_000, &mut sink) {
                        cfg.start_grace_ms = n as u64;
                    }
                }
                "events_file" => {
                    cfg.events_file = string(v, "events_file", &mut sink).map(|p| {
                        let p = PathBuf::from(p);
                        if p.is_absolute() { p } else { base.join(p) }
                    });
                }
                "control" => {
                    if let Some(a) = argv_table(v, "control", &mut sink) {
                        cfg.control_argv = a;
                    }
                }
                "render" => cfg.render_argv = argv_table(v, "render", &mut sink),
                other => sink.at(k.span(), format!("unknown key `{other}`")),
            }
        }
        if !format_ok {
            sink.top(format!("format = \"{FORMAT}\" is required"));
        }
        if !schema_ok {
            sink.top(format!("schema_version = {SCHEMA_VERSION} is required"));
        }
        if !channels_seen {
            sink.top("channels is required (for example channels = [1])");
        }
        if cfg.control_argv.is_empty() && !root.get_ref().contains_key("control") {
            sink.top("[control] argv is required");
        }
        if sink.problems.is_empty() {
            Ok(cfg)
        } else {
            Err(sink.fault())
        }
    }

    pub fn load(path: &Path) -> Result<SupervisorConfig, ConfigFault> {
        let text = std::fs::read_to_string(path).map_err(|e| ConfigFault {
            problems: vec![format!("{}:1:1: cannot read: {e}", path.display())],
        })?;
        let base = path.parent().unwrap_or(Path::new("."));
        SupervisorConfig::from_toml_str(&path.display().to_string(), &text, base)
    }

    /// What `--check` verifies beyond the syntax: every program named is an
    /// executable file. Returns one line per problem.
    pub fn check_programs(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut argvs = vec![("control", &self.control_argv)];
        if let Some(r) = &self.render_argv {
            argvs.push(("render", r));
        }
        for (role, argv) in argvs {
            let Some(p) = argv.first() else { continue };
            if let Some(why) = not_executable(Path::new(p)) {
                out.push(format!("[{role}] argv[0] {p}: {why}"));
            }
        }
        out
    }
}

/// Why `p` cannot be executed, if it cannot.
pub fn not_executable(p: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(p) {
        Err(e) => Some(format!("cannot be read: {e}")),
        Ok(m) if !m.is_file() => Some("is not a file".to_owned()),
        Ok(m) if m.permissions().mode() & 0o111 == 0 => Some("is not executable".to_owned()),
        Ok(_) => None,
    }
}

/// Located problems with a configuration file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFault {
    pub problems: Vec<String>,
}

impl fmt::Display for ConfigFault {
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

impl std::error::Error for ConfigFault {}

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
    fn fault(self) -> ConfigFault {
        ConfigFault {
            problems: self.problems,
        }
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

fn integer(
    v: &Spanned<DeValue<'_>>,
    key: &str,
    range: std::ops::RangeInclusive<i64>,
    sink: &mut Sink<'_>,
) -> Option<i64> {
    let n = match v.get_ref() {
        DeValue::Integer(i) => i64::from_str_radix(i.as_str(), i.radix()).ok(),
        _ => None,
    };
    match n {
        Some(n) if range.contains(&n) => Some(n),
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
    }
}

fn channel_list(v: &Spanned<DeValue<'_>>, sink: &mut Sink<'_>) -> Vec<ChannelId> {
    let DeValue::Array(items) = v.get_ref() else {
        sink.at(v.span(), "channels: expected an array of channel numbers");
        return Vec::new();
    };
    let mut out: Vec<ChannelId> = Vec::new();
    for item in items {
        let Some(n) = integer(item, "channels", 0..=i64::from(u16::MAX), sink) else {
            continue;
        };
        let c = ChannelId(n as u16);
        if out.contains(&c) {
            sink.at(
                item.span(),
                format!("channels: channel {n} is listed twice"),
            );
        } else {
            out.push(c);
        }
    }
    if items.is_empty() {
        sink.at(v.span(), "channels: at least one channel is needed");
    }
    out
}

/// A `[control]` or `[render]` table: `argv`, a non-empty array of
/// non-empty strings whose first is an absolute path.
fn argv_table(v: &Spanned<DeValue<'_>>, name: &str, sink: &mut Sink<'_>) -> Option<Vec<String>> {
    let DeValue::Table(t) = v.get_ref() else {
        sink.at(v.span(), format!("{name}: expected a table"));
        return None;
    };
    let mut argv = None;
    for (k, v2) in t.iter() {
        match k.get_ref().as_ref() {
            "argv" => {
                let key = format!("{name}.argv");
                let DeValue::Array(items) = v2.get_ref() else {
                    sink.at(v2.span(), format!("{key}: expected an array of strings"));
                    continue;
                };
                let mut words = Vec::new();
                for item in items {
                    if let Some(s) = string(item, &key, sink) {
                        words.push(s);
                    }
                }
                match words.first() {
                    None if items.is_empty() => {
                        sink.at(v2.span(), format!("{key}: the program is missing"));
                    }
                    Some(p) if !Path::new(p).is_absolute() => sink.at(
                        v2.span(),
                        format!(
                            "{key}: the program `{p}` must be an absolute path (it is executed directly, never looked up on PATH; D-067 g)"
                        ),
                    ),
                    _ => argv = Some(words),
                }
            }
            other => sink.at(k.span(), format!("unknown key `{name}.{other}`")),
        }
    }
    if argv.is_none() && !t.contains_key("argv") {
        sink.at(v.span(), format!("{name}: argv is required"));
    }
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "format = \"notele-supervisor\"\nschema_version = 1\nchannels = [1]\n[control]\nargv = [\"/bin/ctl\", \"--config\", \"/etc/c.toml\"]\n";

    #[test]
    fn supervisor_config_parses_with_defaults_and_expands() {
        let text = format!(
            "{BASE}[render]\nargv = [\"/bin/ren\", \"--prefix\", \"{{prefix}}\", \"--channel\", \"{{channel}}\"]\n"
        );
        let c = SupervisorConfig::from_toml_str("s.toml", &text, Path::new("/etc/n")).unwrap();
        assert_eq!(c.shm_prefix, "ntl");
        assert_eq!(c.channels, [ChannelId(1)]);
        assert_eq!(c.start_grace_ms, DEFAULT_START_GRACE_MS);
        assert_eq!(c.events_file, None);
        assert_eq!(c.control_argv, ["/bin/ctl", "--config", "/etc/c.toml"]);
        let r = c.render_argv.clone().unwrap();
        assert_eq!(
            c.expand(&r, Some(ChannelId(1))),
            ["/bin/ren", "--prefix", "ntl", "--channel", "1"]
        );
        // Top-level keys written after a table belong to that table in TOML,
        // and are refused there.
        let e = SupervisorConfig::from_toml_str(
            "s.toml",
            &format!("{BASE}shm_prefix = \"crt\"\n"),
            Path::new("/etc/n"),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("unknown key `control.shm_prefix`"), "{e}");
        let ok = BASE.replacen(
            "channels = [1]\n",
            "channels = [1, 2]\nshm_prefix = \"crt\"\nstart_grace_ms = 5000\nevents_file = \"ev.jsonl\"\n",
            1,
        );
        let c = SupervisorConfig::from_toml_str("s.toml", &ok, Path::new("/etc/n")).unwrap();
        assert_eq!(c.shm_prefix, "crt");
        assert_eq!(c.channels, [ChannelId(1), ChannelId(2)]);
        assert_eq!(c.start_grace_ms, 5000);
        assert_eq!(c.events_file, Some(PathBuf::from("/etc/n/ev.jsonl")));
        assert!(c.render_argv.is_none());
    }

    #[test]
    fn supervisor_config_refusals_are_located() {
        let text = "format = \"x\"\nschema_version = 2\nchannels = [1, 1, \"a\"]\nshm_prefix = \"Bad\"\nstart_grace_ms = 10\nbogus = 1\n[control]\nargv = [\"notele-control\"]\nextra = 1\n[render]\nargv = []\n";
        let e = SupervisorConfig::from_toml_str("s.toml", text, Path::new("/x"))
            .unwrap_err()
            .to_string();
        for want in [
            "s.toml:1:10: format: expected",
            "s.toml:2:18: schema_version: expected the integer 1",
            "s.toml:3:16: channels: channel 1 is listed twice",
            "s.toml:3:19: channels: expected an integer",
            "s.toml:4:14: shm_prefix `Bad`",
            "s.toml:5:18: start_grace_ms: expected an integer from 1000 to 600000",
            "s.toml:6:1: unknown key `bogus`",
            "s.toml:8:8: control.argv: the program `notele-control` must be an absolute path",
            "s.toml:9:1: unknown key `control.extra`",
            "s.toml:11:8: render.argv: the program is missing",
        ] {
            assert!(e.contains(want), "missing {want:?} in\n{e}");
        }
        let e = SupervisorConfig::from_toml_str(
            "s.toml",
            "format = \"notele-supervisor\"\nschema_version = 1\n",
            Path::new("/x"),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("channels is required"), "{e}");
        assert!(e.contains("[control] argv is required"), "{e}");
        let e = SupervisorConfig::from_toml_str("s.toml", "a = [", Path::new("/x"))
            .unwrap_err()
            .to_string();
        assert!(e.starts_with("s.toml:1:"), "{e}");
        assert!(e.contains("TOML syntax"), "{e}");
    }

    #[test]
    fn programs_are_checked() {
        let c = SupervisorConfig::from_toml_str("s.toml", BASE, Path::new("/x")).unwrap();
        let p = c.check_programs();
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].starts_with("[control] argv[0] /bin/ctl: "), "{p:?}");
        assert_eq!(not_executable(Path::new("/bin/sh")), None);
        assert!(not_executable(Path::new("/")).is_some());
    }
}
