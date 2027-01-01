use std::path::PathBuf;

pub const USAGE: &str = "calibrate venue --sport <file> --preset <ncaa|nfhs|nba> [--param k=v]... --annotations <DIR> --out <venue.toml> [--revision N] [--verify-contrast CODES] [--bias-floor-px PX]\ncalibrate venue --sport <file> --preset <ncaa|nfhs|mlb> --recording <clip> --references auto|<frame,...> --annotations <DIR> --out <venue.toml> [--prior pad-distance=<len>±<len>] [--prior back-slope=<deg>±<deg>] [--prior pole=<len>±<len>:<annotation label>] [--calibration <file>] [--patch-exclude <file>] [--revision N] [--bias-floor-px PX]\ncalibrate compare --venue <venue.toml> --annotations <DIR>\neval acc-real --hand --venue <venue.toml> --annotations <DIR>";

#[derive(Debug)]
pub struct Options {
    pub command: String,
    pub sport: Option<String>,
    pub preset: Option<String>,
    pub params: Vec<(String, String)>,
    pub annotations: PathBuf,
    pub out: Option<PathBuf>,
    pub venue: Option<PathBuf>,
    pub revision: Option<u64>,
    pub contrast: f64,
    /// Diagnostic override of the documented snap-bias floor (D-049), pixels
    /// (M3-07: the gate's evidence at several floors). Absent: the default.
    pub bias_floor_px: Option<f64>,
    /// `eval confcal --pose fixed`: judge each fixed pose's floor e95 map
    /// against its held-out floor-equivalent errors (D-054), not only print.
    pub judge_map: bool,
    /// Card MB-04: calibrate reference framings from this recording (a
    /// synthetic clip directory or an internal-format video file).
    pub recording: Option<PathBuf>,
    pub references: Option<String>,
    pub priors: Vec<String>,
    pub calibration: Option<PathBuf>,
    pub patch_exclude: Option<PathBuf>,
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let command = args.first().ok_or(USAGE)?.clone();
    if !["venue", "compare", "acc-real"].contains(&command.as_str()) {
        return Err(USAGE.into());
    }
    let mut o = Options {
        command,
        sport: None,
        preset: None,
        params: vec![],
        annotations: PathBuf::new(),
        out: None,
        venue: None,
        revision: None,
        contrast: notele_core::venue::DEFAULT_VERIFY_CONTRAST_CODES,
        bias_floor_px: None,
        judge_map: false,
        recording: None,
        references: None,
        priors: Vec::new(),
        calibration: None,
        patch_exclude: None,
    };
    let mut hand = false;
    let mut seen = std::collections::BTreeSet::new();
    let mut it = args[1..].iter();
    while let Some(flag) = it.next() {
        if flag != "--param" && flag != "--prior" && !seen.insert(flag) {
            return Err(format!("duplicate {flag}"));
        }
        if flag == "--hand" && o.command == "acc-real" {
            hand = true;
            continue;
        }
        let allowed = match o.command.as_str() {
            "venue" => [
                "--sport",
                "--preset",
                "--param",
                "--annotations",
                "--out",
                "--revision",
                "--verify-contrast",
                "--bias-floor-px",
                "--recording",
                "--references",
                "--prior",
                "--calibration",
                "--patch-exclude",
            ]
            .contains(&flag.as_str()),
            _ => ["--venue", "--annotations"].contains(&flag.as_str()),
        };
        if !allowed {
            return Err(format!("unexpected {flag}\n{USAGE}"));
        }
        let value = it
            .next()
            .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))?;
        match flag.as_str() {
            "--sport" => o.sport = Some(value.clone()),
            "--preset" => {
                if !["ncaa", "nfhs", "nba", "mlb"].contains(&value.as_str()) {
                    return Err("--preset must be ncaa, nfhs, nba or (with --recording) mlb".into());
                }
                o.preset = Some(value.clone());
            }
            "--recording" => o.recording = Some(PathBuf::from(value)),
            "--references" => o.references = Some(value.clone()),
            "--prior" => o.priors.push(value.clone()),
            "--calibration" => o.calibration = Some(PathBuf::from(value)),
            "--patch-exclude" => o.patch_exclude = Some(PathBuf::from(value)),
            "--param" => o.params.push(crate::synth::parse_param(value)?),
            "--annotations" => o.annotations = PathBuf::from(value),
            "--out" => o.out = Some(PathBuf::from(value)),
            "--venue" => o.venue = Some(PathBuf::from(value)),
            "--revision" => {
                o.revision = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("--revision needs an integer >= 1")?,
                )
            }
            "--verify-contrast" => {
                o.contrast = value
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n >= 0.0 && (2.0 * n).is_finite())
                    .ok_or("--verify-contrast needs finite codes >= 0")?
            }
            "--bias-floor-px" => {
                o.bias_floor_px = Some(
                    value
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .ok_or("--bias-floor-px needs finite pixels >= 0")?,
                )
            }
            _ => return Err(USAGE.into()),
        }
    }
    // Card MB-04: the baseball presets only with a recording; the court and
    // turf path (no recording) keeps its presets and flags.
    let baseball_only = [
        "--references",
        "--prior",
        "--calibration",
        "--patch-exclude",
    ];
    if o.recording.is_none() {
        if o.preset.as_deref() == Some("mlb") {
            return Err(
                "--preset mlb needs --recording (the court and turf presets are ncaa, nfhs, nba)"
                    .into(),
            );
        }
        if let Some(f) = baseball_only.iter().find(|f| seen.contains(&f.to_string())) {
            return Err(format!("{f} needs --recording"));
        }
    } else if o.preset.as_deref() == Some("nba") {
        return Err("--recording takes a ballpark preset: ncaa, nfhs or mlb".into());
    }
    if o.annotations.as_os_str().is_empty()
        || (o.command == "venue" && (o.sport.is_none() || o.preset.is_none() || o.out.is_none()))
        || (o.command != "venue" && o.venue.is_none())
        || (o.command == "acc-real" && !hand)
    {
        return Err(USAGE.into());
    }
    Ok(o)
}
