//! What is drawn of a project: points and lines with their colors.

use bytemuck::{Pod, Zeroable};
use model::FileNumber;

use crate::state::State;

/// The colors of the folders, the biggest one first. Two that follow each other are never close.
const COLORS: [[u8; 3]; model::COLORS as usize] = [
    [64, 156, 255],
    [255, 138, 76],
    [64, 214, 140],
    [236, 104, 210],
    [250, 205, 70],
    [156, 124, 255],
    [60, 214, 226],
    [255, 102, 116],
    [170, 222, 82],
    [110, 128, 255],
    [255, 170, 176],
    [200, 160, 100],
];

const GREY: [u8; 3] = [130, 134, 146];

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Point {
    pub position: [f32; 3],
    pub color: [u8; 4],
}

/// The two points of a line.
pub type Line = [u32; 2];

pub struct Scene {
    pub points: Vec<Point>,
    /// In no order: when only the first ones are drawn, they are everywhere.
    pub lines: Vec<Line>,
}

/// What is lit in front of the rest.
pub struct Lit {
    pub points: Vec<Point>,
    /// Two points for each line.
    pub lines: Vec<Point>,
}

pub fn color(color: Option<u8>) -> [u8; 3] {
    color.map_or(GREY, |color| COLORS[usize::from(color)])
}

fn opaque([red, green, blue]: [u8; 3]) -> [u8; 4] {
    [red, green, blue, u8::MAX]
}

impl Scene {
    pub fn new(state: &State) -> Self {
        let drawing = &state.drawing;
        let points = drawing.places.iter().zip(&drawing.colors);
        let points = points.map(|(&position, &of)| Point {
            position,
            color: opaque(color(of)),
        });
        let links = drawing.outline.links.iter();
        let mut lines: Vec<Line> = links.map(|link| [link.from, link.to]).collect();
        shuffle(&mut lines);
        Self {
            points: points.collect(),
            lines,
        }
    }
}

impl Lit {
    /// The selected file, and what it is linked with.
    pub fn new(state: &State, file: FileNumber) -> Self {
        let drawing = &state.drawing;
        let accent = opaque(drawing.accent);
        let point = |file: FileNumber, color| Point {
            position: drawing.places[file as usize],
            color,
        };
        let own = |file: FileNumber| opaque(color(drawing.colors[file as usize]));
        let linked = state.linked(file);
        let mut points = vec![point(file, [u8::MAX; 4])];
        let mut lines = Vec::new();
        for &link in linked.uses.iter().chain(&linked.used_by) {
            let link = &drawing.outline.links[link];
            let other = if link.from == file {
                link.to
            } else {
                link.from
            };
            points.push(point(other, own(other)));
            lines.extend([point(file, accent), point(other, accent)]);
        }
        Self { points, lines }
    }
}

/// Always the same order for the same project.
fn shuffle(lines: &mut [Line]) {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for at in (1..lines.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        lines.swap(at, (seed % (at as u64 + 1)) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order() {
        let mut lines: Vec<Line> = (0..100).map(|at| [at, at]).collect();
        let sorted = lines.clone();
        shuffle(&mut lines);
        assert_ne!(lines, sorted);
        lines.sort();
        assert_eq!(lines, sorted);
    }
}
