//! A camera that turns around a place.

use glam::camera::rh::{proj::directx::perspective, view::look_at_mat4};
use glam::{Mat4, Vec3};

const FIELD_OF_VIEW: f32 = 0.9;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
}

impl Default for Camera {
    /// The whole map, that has a radius of 1.
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 0.6,
            pitch: 0.3,
            distance: 2.2,
        }
    }
}

impl Camera {
    fn backward(&self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        Vec3::new(cos_pitch * sin_yaw, sin_pitch, cos_pitch * cos_yaw)
    }

    pub fn turn(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.005;
        self.pitch = (self.pitch + dy * 0.005).clamp(-1.55, 1.55);
    }

    /// What is at the distance of the target follows the mouse. `height` is the one of the page, in the same pixels.
    pub fn slide(&mut self, dx: f32, dy: f32, height: f32) {
        let right = Vec3::Y.cross(self.backward()).normalize();
        let up = self.backward().cross(right);
        let per_pixel = self.distance / scale(height);
        self.target += (up * dy - right * dx) * per_pixel;
    }

    pub fn zoom(&mut self, pixels: f32) {
        self.distance = (self.distance * (pixels * 0.001).exp()).clamp(0.02, 20.0);
    }

    pub fn matrix(&self, aspect: f32) -> Mat4 {
        let eye = self.target + self.backward() * self.distance;
        // WebGPU has the same conventions as DirectX, and wgpu converts them for WebGL2.
        perspective(FIELD_OF_VIEW, aspect, 0.005, 100.0) * look_at_mat4(eye, self.target, Vec3::Y)
    }
}

/// How many pixels something of size 1 takes, at a distance of 1.
pub fn scale(height: f32) -> f32 {
    height / 2.0 / (FIELD_OF_VIEW / 2.0).tan()
}
