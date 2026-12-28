//! The graphics footprint of a frame (D-027 item 9, sport-agnostic): the
//! pixels whose centre ray, through the frame's truth camera (pose and lens
//! from `truth.jsonl`) and `notele-core`'s projection, unprojection and
//! surface intersection, meets the surface inside the field model's
//! extent, occluders ignored. That is everywhere a field graphic of the
//! sport could be drawn. The surface hit's field position is kept for the
//! contact sheet's test stripe.

use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{FieldExtent, Surface, SurfaceModel};
use notele_core::geometry::ImagePoint;

/// A frame's footprint: one byte per pixel (1 = inside), row-major, and
/// the field `(x, y)` of each pixel's surface hit (`NaN` where there is
/// none), both `width x height`.
pub struct Footprint {
    pub width: u32,
    pub height: u32,
    pub mask: Vec<u8>,
    pub field_xy: Vec<[f32; 2]>,
    /// Pixels inside.
    pub count: u64,
}

/// Computes the footprint of `cam` over `surface` within `extent`, in
/// parallel row bands (`threads` = 0: available parallelism).
pub fn footprint(
    cam: &CameraModel,
    surface: &SurfaceModel,
    extent: &FieldExtent,
    threads: usize,
) -> Footprint {
    footprint_regions(cam, surface, extent, None, threads)
}

/// The existing field footprint intersected with the union of `regions`.
/// `None` preserves the whole-field footprint; `Some(&[])` is empty.
pub fn footprint_regions(
    cam: &CameraModel,
    surface: &SurfaceModel,
    extent: &FieldExtent,
    regions: Option<&[super::regions::RegionRect]>,
    threads: usize,
) -> Footprint {
    let (w, h) = (cam.raster.width as usize, cam.raster.height as usize);
    let mut mask = vec![0u8; w * h];
    let mut field_xy = vec![[f32::NAN; 2]; w * h];
    let threads = if threads == 0 {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        threads
    }
    .clamp(1, 256)
    .min(h.max(1));
    let rows_per_band = h.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let bands = mask
            .chunks_mut(rows_per_band * w)
            .zip(field_xy.chunks_mut(rows_per_band * w))
            .enumerate();
        for (b, (mb, fb)) in bands {
            s.spawn(move || {
                let row0 = b * rows_per_band;
                for (i, (m, f)) in mb.iter_mut().zip(fb.iter_mut()).enumerate() {
                    let (x, y) = (i % w, row0 + i / w);
                    let p = ImagePoint::new(x as f64 + 0.5, y as f64 + 0.5);
                    if let Some(ray) = cam.pixel_ray(p)
                        && let Some(hit) = surface.intersect(&ray)
                    {
                        let sp = hit.surface_point();
                        *f = [sp.x as f32, sp.y as f32];
                        if extent.contains(sp)
                            && regions.is_none_or(|rs| {
                                rs.iter().any(|r| {
                                    let [x0, x1, y0, y1] = r.region;
                                    (x0..=x1).contains(&sp.x) && (y0..=y1).contains(&sp.y)
                                })
                            })
                        {
                            *m = 1;
                        }
                    }
                }
            });
        }
    });
    let count = mask.iter().filter(|m| **m != 0).count() as u64;
    Footprint {
        width: cam.raster.width,
        height: cam.raster.height,
        mask,
        field_xy,
        count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::camera::{
        CameraMount, CameraPose, LensProfile, LensSample, MountAttitude, Ptz, RadialDistortion,
    };
    use notele_core::geometry::{FieldPoint, ImageSize};

    /// A level camera well above the field looking down and across.
    fn cam() -> CameraModel {
        let lens = LensProfile {
            raster: ImageSize {
                width: 192,
                height: 108,
            },
            principal_point: ImagePoint::new(96.0, 54.0),
            samples: vec![LensSample {
                focal_px: 120.0,
                distortion: RadialDistortion::NONE,
            }],
            focal_range_px: (100.0, 200.0),
            max_valid_radius: 2.0,
        };
        CameraModel {
            mount: CameraMount {
                camera: notele_core::CameraId("t".into()),
                rotation_centre: FieldPoint::new(0.0, -60.0, 20.0),
                attitude: MountAttitude::default(),
                nodal_offset_m: 0.0,
            },
            raster: lens.raster,
            principal_point: lens.principal_point,
            max_valid_radius: lens.max_valid_radius,
            pose: CameraPose {
                ptz: Ptz {
                    pan_rad: 0.0,
                    tilt_rad: 0.32,
                    focal_px: 120.0,
                },
                distortion: RadialDistortion::NONE,
            },
        }
    }

    #[test]
    fn region_filter_is_a_union_intersected_with_the_field() {
        let c = cam();
        let extent = FieldExtent {
            x_min_m: -55.0,
            x_max_m: 55.0,
            y_min_m: -25.0,
            y_max_m: 25.0,
        };
        let regions = [super::super::regions::RegionRect {
            graphic_id: 1,
            graphic: [-2.0, 2.0, -2.0, 2.0],
            region: [-2.5, 2.5, -2.5, 2.5],
        }];
        let all = footprint(&c, &SurfaceModel::Flat, &extent, 1);
        let filtered = footprint_regions(&c, &SurfaceModel::Flat, &extent, Some(&regions), 2);
        assert!(filtered.count > 0 && filtered.count < all.count);
        for (i, m) in filtered.mask.iter().enumerate() {
            let [x, y] = all.field_xy[i];
            assert_eq!(
                *m != 0,
                all.mask[i] != 0 && (-2.5..=2.5).contains(&x) && (-2.5..=2.5).contains(&y)
            );
        }
        assert_eq!(
            footprint_regions(&c, &SurfaceModel::Flat, &extent, Some(&[]), 1).count,
            0
        );
        assert_eq!(
            footprint_regions(&c, &SurfaceModel::Flat, &extent, None, 2).mask,
            all.mask
        );
        let duplicate = [regions[0].clone(), regions[0].clone()];
        assert_eq!(
            footprint_regions(&c, &SurfaceModel::Flat, &extent, Some(&duplicate), 1).mask,
            filtered.mask
        );
    }

    #[test]
    fn footprint_is_the_extent_seen_through_the_camera() {
        let c = cam();
        let extent = FieldExtent {
            x_min_m: -55.0,
            x_max_m: 55.0,
            y_min_m: -25.0,
            y_max_m: 25.0,
        };
        let f1 = footprint(&c, &SurfaceModel::Flat, &extent, 1);
        let f4 = footprint(&c, &SurfaceModel::Flat, &extent, 4);
        assert_eq!(f1.mask, f4.mask);
        assert_eq!(f1.count, f4.count);
        assert!(
            f1.count > 1000 && f1.count < f1.mask.len() as u64,
            "{}",
            f1.count
        );
        // Every inside pixel's hit lies in the extent; every outside pixel
        // with a hit lies outside it.
        for (i, m) in f1.mask.iter().enumerate() {
            let [x, y] = f1.field_xy[i];
            if *m == 1 {
                assert!(
                    x.is_finite()
                        && extent.contains(notele_core::geometry::SurfacePoint::new(
                            f64::from(x),
                            f64::from(y)
                        ))
                );
            } else if x.is_finite() {
                assert!(!extent.contains(notele_core::geometry::SurfacePoint::new(
                    f64::from(x),
                    f64::from(y)
                )));
            }
        }
        // The top rows look above the horizon: no hit at all.
        assert!(f1.field_xy[..192].iter().all(|p| p[0].is_nan()));
        // A tiny extent gives a small footprint, an empty raster none.
        let tiny = FieldExtent {
            x_min_m: -0.5,
            x_max_m: 0.5,
            y_min_m: -0.5,
            y_max_m: 0.5,
        };
        let ft = footprint(&c, &SurfaceModel::Flat, &tiny, 0);
        assert!(ft.count > 0 && ft.count < 50, "{}", ft.count);
    }
}
