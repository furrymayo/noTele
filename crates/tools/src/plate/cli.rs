use std::ops::Range;
use std::path::PathBuf;

pub const USAGE: &str = "plate capture (--clip <dir-or-file> | --clips <tree>) --graphics <file> (--truth | --venue <file> --shot <name>) [--frames A..B] [--revision N] [--write-venue] --out <dir>";

pub struct Args {
    pub clip: PathBuf,
    pub batch: bool,
    pub graphics: PathBuf,
    pub truth: bool,
    pub venue: Option<PathBuf>,
    pub shot: Option<String>,
    pub frames: Option<Range<u32>>,
    pub revision: Option<u64>,
    pub write_venue: bool,
    pub out: PathBuf,
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    if args.first().map(String::as_str) != Some("capture") {
        return Err(USAGE.into());
    }
    let (mut clip, mut graphics, mut venue, mut shot, mut out) = (None, None, None, None, None);
    let (mut batch, mut truth, mut write_venue) = (false, false, false);
    let (mut frames, mut revision) = (None, None);
    let mut seen = std::collections::BTreeSet::new();
    let mut it = args[1..].iter();
    while let Some(flag) = it.next() {
        if !seen.insert(flag) {
            return Err(format!("plate capture: duplicate {flag}"));
        }
        match flag.as_str() {
            "--truth" => truth = true,
            "--write-venue" => write_venue = true,
            "--clip" | "--clips" | "--graphics" | "--venue" | "--shot" | "--out" | "--frames"
            | "--revision" => {
                let value = it
                    .next()
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("plate capture: {flag} needs a value"))?;
                match flag.as_str() {
                    "--clip" | "--clips" => {
                        if clip.is_some() {
                            return Err("plate capture: choose --clip or --clips, not both".into());
                        }
                        batch = flag == "--clips";
                        clip = Some(PathBuf::from(value));
                    }
                    "--graphics" => graphics = Some(PathBuf::from(value)),
                    "--venue" => venue = Some(PathBuf::from(value)),
                    "--shot" => shot = Some(value.clone()),
                    "--out" => out = Some(PathBuf::from(value)),
                    "--revision" => {
                        revision = Some(
                            value
                                .parse::<u64>()
                                .ok()
                                .filter(|n| *n > 0)
                                .ok_or("plate capture: --revision must be >= 1")?,
                        )
                    }
                    "--frames" => {
                        let (a, b) = value
                            .split_once("..")
                            .ok_or("plate capture: --frames needs A..B (end exclusive)")?;
                        let a = a
                            .parse::<u32>()
                            .map_err(|_| "plate capture: --frames invalid start")?;
                        let b = b
                            .parse::<u32>()
                            .map_err(|_| "plate capture: --frames invalid end")?;
                        if a >= b {
                            return Err("plate capture: --frames needs A < B".into());
                        }
                        frames = Some(a..b);
                    }
                    _ => return Err(format!("plate capture: unexpected {flag}")),
                }
            }
            _ => return Err(format!("plate capture: unexpected {flag}\n{USAGE}")),
        }
    }
    if truth && (venue.is_some() || shot.is_some() || write_venue)
        || !truth && (venue.is_none() || shot.as_deref().is_none_or(str::is_empty))
        || batch && !truth
    {
        return Err("plate capture: choose --truth (synthetic only) or --venue with --shot; --write-venue requires venue; batch requires truth".into());
    }
    Ok(Args {
        clip: clip.ok_or("plate capture: --clip or --clips is required")?,
        batch,
        graphics: graphics.ok_or("plate capture: --graphics is required")?,
        truth,
        venue,
        shot,
        frames,
        revision,
        write_venue,
        out: out.ok_or("plate capture: --out is required")?,
    })
}
