//! Empty-floor twins retain the generated recipe and shutter sampling.

#[cfg(test)]
mod tests {
    use crate::synth::{self, colour, raster, shot};
    use notele_core::geometry::ImagePoint;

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
