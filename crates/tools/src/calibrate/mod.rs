//! Offline venue calibration and held-out evidence (M2-03).

mod evidence;
#[cfg(test)]
mod evidence_tests;
#[cfg(test)]
mod file_tests;
#[cfg(test)]
mod reference_lens_tests;
#[cfg(test)]
mod tests;

pub(crate) mod acc;
mod cli;
mod compare;
pub(crate) mod confcal;
pub mod confcal_registered;
pub mod contrast;
pub mod hold_mean;
pub(crate) mod input;
pub mod metadata;
pub mod observe;
mod output;
pub mod patches;
pub mod plan_check;
pub mod recording;
pub mod ref_light;

pub fn main(args: &[String]) -> Result<bool, String> {
    let options = cli::parse(args)?;
    let result = match options.command.as_str() {
        "venue" => venue(&options),
        "compare" => compare::run(&options),
        _ => return Err(cli::USAGE.into()),
    };
    refusal(result)
}

pub fn acc_real_main(args: &[String]) -> Result<bool, String> {
    let mut all = vec!["acc-real".to_owned()];
    all.extend_from_slice(args);
    let options = cli::parse(&all)?;
    refusal(acc::run(&options))
}

/// `eval confcal --pose fixed` on the held-out files: `eval acc-real` with
/// each fixed pose's floor e95 map judged (T-CONFCAL, D-054).
pub fn confcal_held_out_main(args: &[String]) -> Result<bool, String> {
    let mut all = vec!["acc-real".to_owned()];
    all.extend_from_slice(args);
    let mut options = cli::parse(&all)?;
    options.judge_map = true;
    refusal(acc::run(&options))
}

fn refusal(result: Result<bool, String>) -> Result<bool, String> {
    match result {
        Ok(pass) => Ok(pass),
        Err(error) => {
            eprintln!("calibration evidence refused: {error}");
            Ok(false)
        }
    }
}

fn venue(options: &cli::Options) -> Result<bool, String> {
    if options.recording.is_some() {
        return recording::run(options);
    }
    let mut binding = notele_core::venue::file::SportEntry {
        file: options.sport.clone().ok_or("missing sport")?,
        id: String::new(),
        preset: options.preset.clone().ok_or("missing preset")?,
        params: options.params.iter().cloned().collect(),
        field_digest: String::new(),
    };
    let (sport, identity) = input::sport(&binding)?;
    binding.id = identity.id.clone();
    binding.field_digest = identity.field_digest.clone();
    let plan = input::plan(&options.annotations)?;
    let loaded = input::load(&options.annotations, &plan, &identity)?;
    let (mut cal, reflections) =
        input::build_input(&plan, &loaded, &crate::annotate::field_index(&sport))?;
    if let Some(floor) = options.bias_floor_px {
        println!(
            "snap-bias floor overridden for this run: {floor} px (default {} px, D-049); diagnostic only",
            cal.settings.bias_floor_px
        );
        cal.settings.bias_floor_px = floor;
    }
    let fit = match notele_core::venue::solve::calibrate(&cal) {
        Ok(fit) => fit,
        Err(error) => {
            eprintln!("calibration refused: {error}");
            for frame in &cal.frames {
                let rows: usize = frame
                    .obs
                    .iter()
                    .map(|o| {
                        if matches!(o.target, notele_core::venue::Target::Point(_)) {
                            2
                        } else {
                            1
                        }
                    })
                    .sum();
                let labels: std::collections::BTreeSet<_> =
                    frame.obs.iter().map(|o| &o.label).collect();
                eprintln!(
                    "input coverage {} {:?} lens {}: {rows} scalar residuals, {} labels (need >=8 rows, >=3 labels per frame; initialisation/rejection can reduce coverage further)",
                    frame.id,
                    frame.role,
                    frame.lens,
                    labels.len()
                );
            }
            return Ok(false);
        }
    };
    output::save(options, &plan, &loaded, &sport, binding, &fit, reflections)?;
    Ok(true)
}

fn raster_valid(luma: &[u16], width: u32, height: u32) -> bool {
    width > 0 && height > 0 && (width as usize).checked_mul(height as usize) == Some(luma.len())
}

/// Bilinear luma at SPEC §4.4 pixel centres. The half-pixel rim inside
/// the raster extends the nearest sample; positions outside are invalid.
fn bilinear(luma: &[u16], width: u32, height: u32, u: f64, v: f64) -> Option<f64> {
    if !raster_valid(luma, width, height)
        || !u.is_finite()
        || !v.is_finite()
        || u < 0.0
        || v < 0.0
        || u >= f64::from(width)
        || v >= f64::from(height)
    {
        return None;
    }
    let x = (u - 0.5).clamp(0.0, f64::from(width - 1));
    let y = (v - 0.5).clamp(0.0, f64::from(height - 1));
    let (i, j) = (x.floor() as usize, y.floor() as usize);
    let (ii, jj) = (
        (i + 1).min(width as usize - 1),
        (j + 1).min(height as usize - 1),
    );
    let (a, b) = (x - i as f64, y - j as f64);
    let at = |i, j| f64::from(luma[j * width as usize + i]);
    Some(
        (1.0 - b) * ((1.0 - a) * at(i, j) + a * at(ii, j))
            + b * ((1.0 - a) * at(i, jj) + a * at(ii, jj)),
    )
}
