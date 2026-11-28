//! THROWAWAY spike camera: pinhole + one radial distortion term (k1).
//!
//! Spike-only conventions (the real ones go in docs/SPEC.md, brief §2.7):
//! - Field frame, metres: X along the field from the left goal line, Y across
//!   from the near sideline, Z up. A flat field (crown zero).
//! - Camera frame (OpenCV style): x right, y down, z forward.
//! - Image: pixel centres at integer + 0.5, origin top-left, y down.
//! - Distortion on normalised coordinates: `x_d = x * (1 + k1 * r^2)`.

use glam::{Mat3, Vec2, Vec3};

pub const YARD: f32 = 0.9144;
/// Sideline to sideline: 53 1/3 yards.
pub const FIELD_WIDTH: f32 = 160.0 / 3.0 * YARD;

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    /// Camera centre in field metres.
    pub position: Vec3,
    /// Pan in radians, positive turns toward +X.
    pub pan: f32,
    /// Tilt in radians, positive looks down.
    pub tilt: f32,
    /// Focal length in pixels.
    pub focal_px: f32,
    pub principal: Vec2,
    pub k1: f32,
    pub width: u32,
    pub height: u32,
}

impl Camera {
    /// World-to-camera rotation (rows: right, down, forward).
    pub fn rotation(&self) -> Mat3 {
        let (sp, cp) = self.pan.sin_cos();
        let (st, ct) = self.tilt.sin_cos();
        let forward = Vec3::new(sp * ct, cp * ct, -st);
        let right = forward.cross(Vec3::Z).normalize();
        let down = forward.cross(right);
        Mat3::from_cols(right, down, forward).transpose()
    }

    /// Projects a field point to distorted pixel coordinates. `None` if the
    /// point is behind (or too close to) the camera. CPU reference for the
    /// shader's `project` (used by the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn project(&self, p: Vec3) -> Option<Vec2> {
        let pc = self.rotation() * (p - self.position);
        if pc.z <= 0.1 {
            return None;
        }
        let n = Vec2::new(pc.x / pc.z, pc.y / pc.z);
        let r2 = n.length_squared().min(4.0);
        let d = 1.0 + self.k1 * r2;
        Some(n * d * self.focal_px + self.principal)
    }

    /// The hard-coded spike camera for frame `i` of a 59.94 Hz clip: fixed
    /// position high behind the near sideline at midfield, slow sinusoidal pan
    /// (about ±9 degrees over 8 s) and a slight zoom breathe.
    pub fn spike_trajectory(i: u32, width: u32, height: u32) -> Camera {
        let t = i as f32 * 1001.0 / 60000.0;
        let phase = t * std::f32::consts::TAU / 8.0;
        Camera {
            position: Vec3::new(50.0 * YARD, -32.0, 18.0),
            pan: 9.0_f32.to_radians() * phase.sin() - 6.0_f32.to_radians(),
            tilt: 21.0_f32.to_radians(),
            focal_px: 2400.0 * (1.0 + 0.06 * (phase * 0.5).sin()),
            principal: Vec2::new(width as f32 * 0.5, height as f32 * 0.5),
            k1: -0.06,
            width,
            height,
        }
    }

    /// Uniform block for the shaders (std140-compatible: vec4s only).
    pub fn uniform(&self, frame: u32) -> CameraUniform {
        let r = self.rotation();
        let row = |i: usize| {
            let v = r.row(i);
            [v.x, v.y, v.z, 0.0]
        };
        CameraUniform {
            r0: row(0),
            r1: row(1),
            r2: row(2),
            pos: [self.position.x, self.position.y, self.position.z, 0.0],
            intr: [self.focal_px, self.principal.x, self.principal.y, self.k1],
            size: [self.width as f32, self.height as f32, frame as f32, 0.0],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CameraUniform {
    pub r0: [f32; 4],
    pub r1: [f32; 4],
    pub r2: [f32; 4],
    pub pos: [f32; 4],
    pub intr: [f32; 4],
    pub size: [f32; 4],
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(k1: f32) -> Camera {
        Camera {
            position: Vec3::new(45.72, -32.0, 18.0),
            pan: 0.1,
            tilt: 0.35,
            focal_px: 2400.0,
            principal: Vec2::new(960.0, 540.0),
            k1,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn rotation_is_orthonormal() {
        let r = cam(0.0).rotation();
        let i = r * r.transpose();
        for c in 0..3 {
            for k in 0..3 {
                let want = if c == k { 1.0 } else { 0.0 };
                assert!((i.col(c)[k] - want).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn optical_axis_hits_principal_point() {
        let c = cam(-0.06);
        let r = c.rotation();
        let fwd = r.row(2);
        let p = c.position + fwd * 50.0;
        let px = c.project(p).unwrap();
        assert!((px - c.principal).length() < 1e-3, "{px:?}");
    }

    #[test]
    fn distortion_pulls_corners_in_for_negative_k1() {
        let c0 = cam(0.0);
        let c1 = cam(-0.06);
        let p = Vec3::new(30.0, 20.0, 0.0);
        let a = c0.project(p).unwrap() - c0.principal;
        let b = c1.project(p).unwrap() - c1.principal;
        let r2 = (a / c0.focal_px).length_squared();
        let want = a * (1.0 - 0.06 * r2);
        assert!((b - want).length() < 1e-3, "{b:?} vs {want:?}");
        assert!(b.length() < a.length());
    }

    #[test]
    fn behind_camera_is_none() {
        let c = cam(0.0);
        assert!(c.project(Vec3::new(45.72, -60.0, 18.0)).is_none());
    }
}
