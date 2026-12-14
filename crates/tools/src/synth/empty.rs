//! Empty-floor twins retain the generated recipe and shutter sampling.

#[cfg(test)]
mod tests {
    use crate::synth::{self, colour, raster, shot};
    use notele_core::geometry::ImagePoint;

    #[test]
    fn empty_floor_retains_motion_blur_flicker_and_all_recipe_draws() {
        let sport =
            synth::load_sport(&synth::resolve_preset_with("bb-ncaa", &[]).unwrap().1).unwrap();
        let options = shot::Options {
            floor: synth::court::FloorKind::Hardwood,
            motion: shot::Motion::Pan,
            ..shot::Options::default()
        };
        let (mut played, _) = synth::prepare(&sport, 2303, 60, &options);
        played.light_flicker = Some(shot::LightFlicker {
            amp: 0.05,
            hz: 7.5,
            phase_rad: 0.0,
        });
        let mut empty = played.clone();
        empty
            .apply_calibration(&shot::ShotEdits {
                empty_floor: true,
                ..shot::ShotEdits::default()
            })
            .unwrap();
        assert_eq!(
            synth::truth::shot_json(&played),
            synth::truth::shot_json(&empty)
        );
        let mut blurred = false;
        for n in 0..60 {
            let k = played.subframe_count(n);
            blurred |= k > 1;
            assert_eq!(empty.subframe_count(n), k);
            assert_eq!(empty.subframe_times(n, k), played.subframe_times(n, k));
            assert_eq!(
                empty.camera_at(shot::frame_time_s(n)),
                played.camera_at(shot::frame_time_s(n))
            );
            assert_eq!(empty.light_gain(n), played.light_gain(n));
            assert!(empty.occluder_states_at(shot::frame_time_s(n)).is_empty());
        }
        assert!(blurred);
    }

    #[test]
    fn empty_floor_files_and_truth_are_reproducible() {
        let dir = std::env::temp_dir().join(format!("notele-empty-files-{}", std::process::id()));
        let raw: Vec<String> = "--out unused --preset bb-ncaa --frames 1 --no-blur --empty-floor"
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let (mut a, edits) = synth::parse_calibration(&raw).unwrap();
        let sport =
            synth::load_sport(&synth::resolve_preset_with(&a.preset, &[]).unwrap().1).unwrap();
        let (mut spec, field) = synth::prepare(&sport, a.seed, a.frames, &a.options);
        spec.apply_calibration(&edits).unwrap();
        spec.raster.width = 8;
        spec.raster.height = 4;
        spec.optics.raster = spec.raster;
        spec.optics.principal_point = ImagePoint::new(4.0, 2.0);
        a.out = dir.clone();
        synth::run_spec(&a, "bb-ncaa", &sport, &spec, &field, false, &mut Vec::new()).unwrap();
        let first = synth::suite::clip_sums(&dir).unwrap();
        let summary = std::fs::read(dir.join("summary.json")).unwrap();
        let mut clip = crate::matte::clip::SynthClip::open(&dir).unwrap();
        assert_eq!(clip.clip["empty_floor"], true);
        assert_eq!(clip.clip["sensor_noise_seed"], spec.sensor_noise_seed());
        assert!(clip.clip["occluders"].as_array().unwrap().is_empty());
        let truth = clip.truth(0).unwrap();
        assert_eq!(truth["ptz"], synth::truth::ptz_json(&spec.ptz_at(0.0)));
        assert!(truth["occluders"].as_array().unwrap().is_empty());
        assert!(clip.read_frame(0, &truth).unwrap().1);
        assert!(clip.matte(0).unwrap().iter().all(|v| *v == 0));
        assert!(clip.reflection(0).unwrap().iter().all(|v| *v == 0));
        a.threads = 2;
        synth::run_spec(&a, "bb-ncaa", &sport, &spec, &field, false, &mut Vec::new()).unwrap();
        assert_eq!(synth::suite::clip_sums(&dir).unwrap(), first);
        assert_eq!(std::fs::read(dir.join("summary.json")).unwrap(), summary);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn empty_floor_preserves_recipe_camera_and_unaffected_pixels() {
        let raw: Vec<String> =
            "--out unused --preset bb-nfhs --frames 3 --noise 0 --empty-floor --no-blur"
                .split_whitespace()
                .map(str::to_owned)
                .collect();
        let (a, edits) = synth::parse_calibration(&raw).unwrap();
        assert!(edits.empty_floor);
        let (_, r) = synth::resolve_preset_with(&a.preset, &a.params).unwrap();
        let sport = synth::load_sport(&r).unwrap();
        let (mut played, field) = synth::prepare(&sport, 3402, 3, &a.options);
        // Scale the entire optical model, not just the raster.
        let scale = 0.025;
        played.raster.width = 48;
        played.raster.height = 27;
        played.optics.raster = played.raster;
        played.optics.principal_point = ImagePoint::new(
            played.optics.principal_point.u * scale,
            played.optics.principal_point.v * scale,
        );
        for sample in &mut played.optics.samples {
            sample.focal_px *= scale;
        }
        played.optics.focal_range_px.0 *= scale;
        played.optics.focal_range_px.1 *= scale;
        for key in &mut played.path.keys {
            key.ln_focal += scale.ln();
        }
        let mut empty = played.clone();
        empty.empty_floor = true;
        assert_ne!(empty.sensor_noise_seed(), played.sensor_noise_seed());
        assert_eq!(
            empty.sensor_noise_seed(),
            played.seed ^ shot::EMPTY_FLOOR_NOISE_XOR
        );
        let scene = raster::Scene::new(&played, &field);
        let empty_scene = raster::Scene::new(&empty, &field);
        let mut changed = 0;
        for n in 0..3 {
            assert_eq!(
                played.camera_at(shot::frame_time_s(n)),
                empty.camera_at(shot::frame_time_s(n))
            );
            assert_eq!(played.subframe_count(n), empty.subframe_count(n));
            let window = raster::Window::full(played.raster);
            let p = raster::render_frame(&scene, n, raster::Shading::Full, window, 1).unwrap();
            let e =
                raster::render_frame(&empty_scene, n, raster::Shading::Full, window, 2).unwrap();
            assert!(e.matte.iter().all(|v| *v == 0.0));
            assert!(e.reflection.iter().all(|v| *v == 0.0));
            assert!(e.occluders.is_empty());
            // No shadow mask exists. A shadow-only render identifies the exact
            // affected support, avoiding an arbitrary image-space dilation.
            let mut no_shadow = played.clone();
            no_shadow.shadow.contact_darkening = 0.0;
            let ns = raster::Scene::new(&no_shadow, &field);
            let ns = raster::render_frame(&ns, n, raster::Shading::Full, window, 1).unwrap();
            for i in 0..p.rgb.len() {
                if p.rgb[i] != e.rgb[i] {
                    changed += 1;
                    assert!(
                        p.matte[i] > 0.0 || p.reflection[i] > 0.0 || p.rgb[i] != ns.rgb[i],
                        "pixel {i}"
                    );
                }
            }
            let noise = shot::NoiseSpec {
                sigma_y_codes: 3.0,
                sigma_c_codes: 2.0,
            };
            let pn = colour::to_planar(
                &e.rgb,
                48,
                27,
                Some((played.sensor_noise_seed(), n, &noise)),
            );
            let en =
                colour::to_planar(&e.rgb, 48, 27, Some((empty.sensor_noise_seed(), n, &noise)));
            assert_ne!(pn, en);
        }
        assert!(changed > 0);
    }
}
