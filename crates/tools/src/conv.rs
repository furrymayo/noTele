//! `notele-tools conv`: the T-CONV maths checks (docs/ACCEPTANCE.md T-CONV;
//! docs/SPEC.md §4.6, §4.7), measured by `notele_core::conformance` over
//! deterministic random camera poses and written as the `T-CONV.maths`
//! report. The same measurement runs in `cargo test -p notele-core`; this
//! command puts its numbers in the run's reports.
//!
//! The GPU-agreement part of T-CONV belongs to M1-06 and the static part
//! to `lint-types`.

use crate::report::{Metric, Op};
use notele_core::conformance::{ConvSettings, SURFACE_KINDS, measure};

/// Poses per CI run: about 160 000 round trips, a few seconds in a debug
/// build. The long run (`proptest_projection`) uses 1 000 000.
pub const DEFAULT_POSES: u32 = 20_000;

pub fn main(args: &[String]) -> Result<bool, String> {
    let settings = parse(args)?;
    let m = measure(settings);
    let checks = m.judged();
    let violations: Vec<String> = checks
        .iter()
        .filter(|c| !c.holds())
        .map(|c| {
            format!(
                "{} = {:e} {} exceeds {:e}",
                c.name, c.value, c.unit, c.limit
            )
        })
        .collect();
    let mut metrics: Vec<Metric> = checks
        .iter()
        .map(|c| Metric::judged(c.name, c.value, c.unit, Op::Le, c.limit))
        .collect();
    // Enough samples to mean something: every check was exercised.
    for (name, n) in [
        ("roundtrip_samples", m.roundtrip_m.count),
        ("axis_samples", m.axis_px.count),
        ("orientation_samples", m.orientation_checks),
        ("undistort_samples", m.undistort_r.count),
    ] {
        metrics.push(Metric::judged(name, n as f64, "count", Op::Ge, 1.0));
    }
    let info = [
        ("roundtrip_rms", m.roundtrip_m.rms(), "m"),
        ("reprojection_max", m.reprojection_px.max, "px"),
        ("reprojection_rms", m.reprojection_px.rms(), "px"),
        ("axis_rms", m.axis_px.rms(), "px"),
        ("undistort_error_rms", m.undistort_r.rms(), "normalised"),
        ("pixel_roundtrip_max", m.pixel_roundtrip_px.max, "px"),
        ("rotation_error_max", m.rotation_error_max, "ratio"),
        (
            "pixels_without_surface",
            m.pixels_without_surface as f64,
            "count",
        ),
        ("poses", f64::from(settings.poses), "count"),
        ("seed", settings.seed as f64, "count"),
    ];
    for (name, value, unit) in info {
        metrics.push(Metric::info(name, value, unit));
    }
    for (kind, s) in SURFACE_KINDS.iter().zip(m.roundtrip_by_surface_m.iter()) {
        let key = kind.replace('-', "_");
        metrics.push(Metric::info(&format!("roundtrip_max_{key}"), s.max, "m"));
        metrics.push(Metric::info(
            &format!("roundtrip_samples_{key}"),
            s.count as f64,
            "count",
        ));
    }
    println!(
        "T-CONV.maths: seed {} poses {}: round trip max {:e} m (rms {:e}), reprojection max {:e} px (rms {:e}), axis max {:e} px, undistort max {:e}, failures {}/{}/{}",
        settings.seed,
        settings.poses,
        m.roundtrip_m.max,
        m.roundtrip_m.rms(),
        m.reprojection_px.max,
        m.reprojection_px.rms(),
        m.axis_px.max,
        m.undistort_r.max,
        m.roundtrip_failures,
        m.orientation_failures,
        m.undistort_failures,
    );
    let dataset = format!(
        "synthetic-poses-seed{}-n{}-px{}-r{}",
        settings.seed, settings.poses, settings.pixels_per_pose, settings.radii_per_pose
    );
    crate::lint::finish("T-CONV.maths", &violations, metrics, &dataset)
}

fn parse(args: &[String]) -> Result<ConvSettings, String> {
    let mut s = ConvSettings {
        poses: DEFAULT_POSES,
        ..ConvSettings::quick(1)
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .ok_or_else(|| format!("conv: {flag} needs a value"))
                .and_then(|v| {
                    v.parse::<u64>()
                        .map_err(|_| format!("conv: {flag}: '{v}' is not a whole number"))
                })
        };
        match a.as_str() {
            "--seed" => s.seed = value("--seed")?,
            "--poses" => {
                let n = value("--poses")?;
                s.poses = u32::try_from(n)
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("conv: --poses must be 1..={}", u32::MAX))?;
            }
            other => return Err(format!("conv: unexpected argument '{other}'")),
        }
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn parses_seed_and_poses() {
        let d = parse(&[]).unwrap();
        assert_eq!((d.seed, d.poses), (1, DEFAULT_POSES));
        let p = parse(&s(&["--seed", "7", "--poses", "10"])).unwrap();
        assert_eq!((p.seed, p.poses), (7, 10));
        assert!(parse(&s(&["--poses", "0"])).is_err());
        assert!(parse(&s(&["--poses"])).is_err());
        assert!(parse(&s(&["--seed", "x"])).is_err());
        assert!(parse(&s(&["--nope"])).is_err());
    }
}
