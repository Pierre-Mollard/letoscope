//! A camera that turns around a target.

use glam::camera::rh::{proj::directx::perspective, view::look_at_mat4};
use glam::{Mat4, Vec3};

const FIELD_OF_VIEW: f32 = 0.9;

#[derive(Clone, Copy, PartialEq)]
pub struct Camera {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
}

impl Camera {
    pub fn new() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 0.6,
            pitch: 0.35,
            distance: 4.5,
        }
    }

    fn backward(&self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        Vec3::new(cos_pitch * sin_yaw, sin_pitch, cos_pitch * cos_yaw)
    }

    pub fn rotate(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.005;
        self.pitch = (self.pitch + dy * 0.005).clamp(-1.55, 1.55);
    }

    /// Moves the target with the mouse; `height` is the page's, in the same pixels as dx and dy.
    pub fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let right = Vec3::Y.cross(self.backward()).normalize();
        let up = self.backward().cross(right);
        let per_pixel = 2.0 * self.distance * (FIELD_OF_VIEW / 2.0).tan() / height;
        self.target += (up * dy - right * dx) * per_pixel;
    }

    pub fn zoom(&mut self, wheel_pixels: f32) {
        self.distance = (self.distance * (wheel_pixels * 0.001).exp()).clamp(0.02, 50.0);
    }

    pub fn matrix(&self, aspect: f32) -> Mat4 {
        let eye = self.target + self.backward() * self.distance;
        // WebGPU has the same conventions as DirectX, and wgpu converts them for WebGL2.
        perspective(FIELD_OF_VIEW, aspect, 0.005, 200.0) * look_at_mat4(eye, self.target, Vec3::Y)
    }
}
