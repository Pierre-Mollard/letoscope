#![doc = include_str!("../README.md")]

mod colors;
mod folders;
mod layout;
mod page;
mod place;
mod serve;

use model::{Drawing, Outline};

pub use serve::{Progress, serve};

/// Gives its place and its color to each file. The same project always gives the same map.
pub fn draw(name: &str, outline: Outline) -> Drawing {
    let tree = folders::Tree::new(&outline.paths);
    let balls = layout::place(&tree, &outline);
    let mut colors = colors::colors(&tree);
    let areas = colors::areas(&tree, &balls, &colors);
    let files = tree.files();
    let size = files.clone().next().map_or(1.0, |file| balls[file].radius);
    colors.truncate(files.len());
    Drawing {
        name: name.into(),
        accent: colors::accent(name),
        places: balls[files].iter().map(|ball| ball.center.0).collect(),
        size,
        colors,
        areas,
        outline,
    }
}
