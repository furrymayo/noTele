use std::path::PathBuf;

pub const USAGE: &str = "calibrate venue --sport <file> --preset <ncaa|nfhs|nba> [--param k=v]... --annotations <DIR> --out <venue.toml> [--revision N] [--verify-contrast CODES] [--bias-floor-px PX]\ncalibrate compare --venue <venue.toml> --annotations <DIR>\neval acc-real --hand --venue <venue.toml> --annotations <DIR>";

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
    };
    let mut hand = false;
    let mut seen = std::collections::BTreeSet::new();
    let mut it = args[1..].iter();
    while let Some(flag) = it.next() {
        if flag != "--param" && !seen.insert(flag) {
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
                if !["ncaa", "nfhs", "nba"].contains(&value.as_str()) {
                    return Err("--preset must be ncaa, nfhs or nba".into());
                }
                o.preset = Some(value.clone());
            }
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
    if o.annotations.as_os_str().is_empty()
        || (o.command == "venue" && (o.sport.is_none() || o.preset.is_none() || o.out.is_none()))
        || (o.command != "venue" && o.venue.is_none())
        || (o.command == "acc-real" && !hand)
    {
        return Err(USAGE.into());
    }
    Ok(o)
}
