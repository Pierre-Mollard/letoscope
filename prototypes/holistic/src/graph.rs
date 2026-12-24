//! A fake graph with the shape of a big C project: subsystems hold files, files hold functions
//! and structs, and most links stay close to home. It's the same on every run.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;

pub const POINTS: usize = 500_000;
pub const LINKS: usize = 2_000_000;
const SUBSYSTEMS: usize = 40;
const POINTS_PER_FILE: usize = 20;
const FILES: usize = POINTS / POINTS_PER_FILE;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Point {
    pub position: Vec3,
    pub color: [u8; 4],
}

pub struct Graph {
    pub points: Vec<Point>,
    /// The two ends of each link, as indices in `points`.
    pub links: Vec<[u32; 2]>,
}

/// SplitMix64: small, fast, and good enough for fake data.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// In 0..1.
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// A bell curve around zero on each axis (a sum of uniforms, so it has no far outliers).
    fn cloud(&mut self) -> Vec3 {
        let mut axis = || (0..4).map(|_| self.unit() - 0.5).sum::<f32>();
        Vec3::new(axis(), axis(), axis())
    }
}

pub fn fake() -> Graph {
    let mut random = Random(42);

    // Subsystems get very different sizes, like drivers/ next to ipc/ in Linux.
    let weights: Vec<f32> = (0..SUBSYSTEMS).map(|i| 1.0 / (i as f32 + 3.0)).collect();
    let total: f32 = weights.iter().sum();
    let mut first_file = vec![0];
    let mut sum = 0.0;
    for weight in &weights {
        sum += weight;
        first_file.push(((sum / total) * FILES as f32) as usize);
    }
    first_file[SUBSYSTEMS] = FILES;

    let mut points = Vec::with_capacity(POINTS);
    let mut subsystem_of_file = Vec::with_capacity(FILES);
    for subsystem in 0..SUBSYSTEMS {
        let files = first_file[subsystem]..first_file[subsystem + 1];
        let center = random.cloud() * 1.5;
        let radius = 0.9 * (files.len() as f32 / FILES as f32).cbrt();
        let color = color(subsystem);
        for _ in files {
            subsystem_of_file.push(subsystem);
            let file = center + random.cloud() * radius;
            for _ in 0..POINTS_PER_FILE {
                let position = file + random.cloud() * 0.02;
                points.push(Point { position, color });
            }
        }
    }

    let mut links: Vec<[u32; 2]> = (0..LINKS)
        .map(|_| {
            let from = random.below(POINTS);
            let file = from / POINTS_PER_FILE;
            let kind = random.unit();
            let to_file = if kind < 0.60 {
                file
            } else if kind < 0.92 {
                let subsystem = subsystem_of_file[file];
                let first = first_file[subsystem];
                first + random.below(first_file[subsystem + 1] - first)
            } else {
                // A few files are used from everywhere, like the kernel's lists and locks.
                (random.unit().powi(4) * FILES as f32) as usize
            };
            let to = to_file.min(FILES - 1) * POINTS_PER_FILE + random.below(POINTS_PER_FILE);
            [from as u32, to as u32]
        })
        .collect();
    // As a real index would give them.
    links.sort_unstable();
    // Then mixed, so that the first links are a fair sample of all of them: that's what is drawn
    // while the camera moves. Small groups stay together, since neighbors are faster to draw.
    let (groups, _) = links.as_chunks_mut::<16>();
    for i in (1..groups.len()).rev() {
        groups.swap(i, random.below(i + 1));
    }

    Graph { points, links }
}

/// Hues spread by the golden angle, so that neighbors in the list look different.
fn color(subsystem: usize) -> [u8; 4] {
    let hue = (subsystem as f32 * 0.618_034).fract() * 6.0;
    let channel = |shift: f32| {
        let distance = ((hue + shift).rem_euclid(6.0) - 3.0).abs() - 1.0;
        ((0.25 + 0.75 * distance.clamp(0.0, 1.0)) * 255.0) as u8
    };
    [channel(0.0), channel(4.0), channel(2.0), 255]
}
