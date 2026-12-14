//! Annotation identity and field evidence for the core solver (D-043).

use crate::annotate::{
    self,
    check::{CentreLine, FieldIndex},
    format::{Annotations, FrameAnn, SportRef},
};
use notele_core::geometry::ImagePoint;
use notele_core::venue::{CentreCurve, Observation, Target};

#[derive(Clone, Debug, PartialEq)]
pub struct FrameObs {
    pub obs: Vec<Observation>,
    pub in_reflections: usize,
}

/// Check resolved sport identity, not just nominal marking names. The split
/// must already be fixed; held-out frames are not rejected here (evaluation
/// consumes them too), but the integration must never train on them.
pub fn check_identity(ann: &Annotations, expected: &SportRef) -> Result<(), String> {
    let base = Annotations {
        sport: expected.clone(),
        ..ann.clone()
    };
    let mut differences = annotate::identity_differences(ann, &base);
    if ann.schema_version < 2 || ann.sport.field_digest.is_empty() {
        differences.push("no version-2 field identity (D-043)".into());
    }
    if ann.split.is_none() {
        differences.push("missing split: choose tuning or held-out before calibration".into());
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "calibration annotations: {}",
            differences.join("; ")
        ))
    }
}

/// Even-odd membership, including concave and self-crossing outlines. As
/// with raster masks, a horizontal ray uses half-open edge crossings.
pub fn in_polygon(u: f64, v: f64, vertices: &[(f64, f64)]) -> bool {
    if vertices.len() < 3 || !u.is_finite() || !v.is_finite() {
        return false;
    }
    let mut inside = false;
    let mut prev = vertices[vertices.len() - 1];
    for &next in vertices {
        if (prev.1 > v) != (next.1 > v)
            && u < prev.0 + (v - prev.1) * (next.0 - prev.0) / (next.1 - prev.1)
        {
            inside = !inside;
        }
        prev = next;
    }
    inside
}

/// Reflections remain valid paint evidence (D-041), counted once per
/// observation even where multiple reflection polygons overlap.
pub fn observations(frame: &FrameAnn, idx: &FieldIndex) -> Result<FrameObs, String> {
    let mut out = FrameObs {
        obs: Vec::new(),
        in_reflections: 0,
    };
    let mut add = |u: f64, v: f64, target, label: String| -> Result<(), String> {
        if !u.is_finite() || !v.is_finite() {
            return Err(format!(
                "calibration {label}: non-finite image position ({u}, {v})"
            ));
        }
        if frame
            .reflections
            .iter()
            .any(|mask| in_polygon(u, v, &mask.vertices))
        {
            out.in_reflections += 1;
        }
        out.obs.push(Observation {
            px: ImagePoint::new(u, v),
            target,
            label,
        });
        Ok(())
    };
    for spot in &frame.spots {
        let label = spot.feature.describe();
        let (x, y) = idx
            .feature_xy(&spot.feature)
            .map_err(|e| format!("calibration {label}: {e}"))?;
        add(spot.at.u, spot.at.v, Target::Point([x, y]), label)?;
    }
    for trace in &frame.traces {
        let curve = idx
            .get(&trace.marking)
            .and_then(|m| m.centre_line())
            .ok_or_else(|| {
                format!(
                    "calibration trace {}: unknown marking or no centre line",
                    trace.marking
                )
            })?;
        let curve = match curve {
            CentreLine::Stripe(s) => CentreCurve::Segment {
                a: [s.a.0, s.a.1],
                b: [s.b.0, s.b.1],
            },
            CentreLine::Arc(a) => CentreCurve::Arc {
                centre: [a.centre.x, a.centre.y],
                radius_m: a.radius_m,
                start_rad: a.start_rad,
                sweep_rad: a.sweep_rad,
            },
        };
        for sample in &trace.samples {
            add(
                sample.u,
                sample.v,
                Target::Curve(curve),
                trace.marking.clone(),
            )?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate::{
        self,
        format::{ClipRef, Feature, OccluderMask, Placed, Split, Spot, Trace},
    };
    use std::collections::BTreeMap;

    fn fixture() -> (Annotations, FieldIndex) {
        let (sport, name) = annotate::load_sport_with("bb-ncaa", &[]).unwrap();
        let idx = annotate::field_index(&sport);
        let a = Annotations {
            schema_version: 2,
            sport: annotate::sport_ref(&sport, &name, &[]).unwrap(),
            split: Some(Split::Tuning),
            clip: ClipRef {
                path: "clip.mov".into(),
                frames: 1,
                width: 64,
                height: 48,
                rate_num: 60000,
                rate_den: 1001,
                sha256: "a".repeat(64),
            },
            frames: BTreeMap::new(),
        };
        (a, idx)
    }

    #[test]
    fn identity_requires_preset_parameters_digest_and_split() {
        let (a, _) = fixture();
        assert!(check_identity(&a, &a.sport).is_ok());
        for kind in 0..5 {
            let mut bad = a.clone();
            match kind {
                0 => bad.sport.preset = "bb-nba".into(),
                1 => {
                    bad.sport.params.insert("court_length".into(), 28.0);
                }
                2 => bad.sport.field_digest = "b".repeat(64),
                3 => bad.split = None,
                _ => {
                    bad.schema_version = 1;
                    bad.sport.field_digest.clear();
                }
            }
            assert!(check_identity(&bad, &a.sport).is_err(), "{kind}");
        }
        let mut held = a.clone();
        held.split = Some(Split::HeldOut);
        assert!(check_identity(&held, &a.sport).is_ok());
    }

    #[test]
    fn spots_and_both_curve_kinds_keep_labels_and_count_reflections_once() {
        let (_, idx) = fixture();
        let stripe = idx.markings.iter().find(|m| m.stripe.is_some()).unwrap();
        let arc = idx.markings.iter().find(|m| m.arc.is_some()).unwrap();
        let feature = Feature::Centre {
            marking: stripe.id.clone(),
        };
        let xy = idx.feature_xy(&feature).unwrap();
        let mask = OccluderMask {
            label: "reflection".into(),
            vertices: vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)],
        };
        let frame = FrameAnn {
            spots: vec![Spot {
                feature: feature.clone(),
                at: Placed::at(2.0, 3.0),
            }],
            traces: vec![
                Trace {
                    marking: stripe.id.clone(),
                    samples: vec![Placed::at(20.0, 20.0), Placed::at(4.0, 5.0)],
                },
                Trace {
                    marking: arc.id.clone(),
                    samples: vec![Placed::at(6.0, 7.0)],
                },
            ],
            reflections: vec![mask.clone(), mask.clone()],
            occluders: vec![mask],
            ..FrameAnn::default()
        };
        let out = observations(&frame, &idx).unwrap();
        assert_eq!(out.obs.len(), 4);
        assert_eq!(out.in_reflections, 3);
        assert_eq!(out.obs[0].target, Target::Point([xy.0, xy.1]));
        assert_eq!(out.obs[0].label, feature.describe());
        let s = stripe.stripe.unwrap();
        assert_eq!(
            out.obs[1].target,
            Target::Curve(CentreCurve::Segment {
                a: [s.a.0, s.a.1],
                b: [s.b.0, s.b.1]
            })
        );
        assert_eq!(out.obs[1].label, stripe.id);
        let c = arc.arc.unwrap();
        assert_eq!(
            out.obs[3].target,
            Target::Curve(CentreCurve::Arc {
                centre: [c.centre.x, c.centre.y],
                radius_m: c.radius_m,
                start_rad: c.start_rad,
                sweep_rad: c.sweep_rad
            })
        );
        assert_eq!(out.obs[3].px, ImagePoint::new(6.0, 7.0));
    }

    #[test]
    fn bad_features_traces_and_nonfinite_pixels_are_errors() {
        let (_, idx) = fixture();
        let mut f = FrameAnn {
            traces: vec![Trace {
                marking: "missing".into(),
                samples: vec![Placed::at(1.0, 2.0)],
            }],
            ..FrameAnn::default()
        };
        assert!(observations(&f, &idx).unwrap_err().contains("missing"));
        let region = idx
            .markings
            .iter()
            .find(|m| m.centre_line().is_none())
            .unwrap();
        f.traces[0].marking = region.id.clone();
        assert!(observations(&f, &idx).is_err());
        f.traces.clear();
        f.spots.push(Spot {
            feature: Feature::Centre {
                marking: "missing".into(),
            },
            at: Placed::at(1.0, 2.0),
        });
        assert!(observations(&f, &idx).is_err());
        f.spots[0].feature = Feature::Centre {
            marking: idx
                .markings
                .iter()
                .find(|m| m.stripe.is_some())
                .unwrap()
                .id
                .clone(),
        };
        f.spots[0].at.u = f64::NAN;
        assert!(observations(&f, &idx).is_err());
    }

    #[test]
    fn reflection_membership_uses_even_odd_not_bounding_box() {
        let polygon = vec![
            (0.0, 0.0),
            (8.0, 0.0),
            (8.0, 2.0),
            (2.0, 2.0),
            (2.0, 8.0),
            (0.0, 8.0),
        ];
        assert!(in_polygon(1.0, 6.0, &polygon));
        assert!(!in_polygon(6.0, 6.0, &polygon));
        assert!(!in_polygon(1.0, 1.0, &[]));
    }
}
