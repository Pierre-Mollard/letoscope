//! The color of the project, and the ones of its folders.

use model::{Area, COLORS};

use crate::folders::{Node, Tree};
use crate::layout::Ball;

/// The most folders that can have their name on the map. The page shows those that have room.
const NAMED: usize = 60;

/// The fewest files of a folder with a name.
const SMALLEST: u32 = 3;

/// A color from the name of a project: always the same, and never too dark to be seen on black.
pub fn accent(name: &str) -> [u8; 3] {
    // FNV-1a: the one of the standard library can change with its version.
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    let hue = ((hash >> 32) % 360) as f32;
    from_hue(hue)
}

/// The colors with the same lightness in OKLCH, so that no project has a weaker one.
fn from_hue(hue: f32) -> [u8; 3] {
    const LIGHTNESS: f32 = 0.7;
    let (sin, cos) = hue.to_radians().sin_cos();
    // What a screen can't show is made less strong.
    let mut strength = 0.2_f32;
    loop {
        let (a, b) = (strength * cos, strength * sin);
        let long = (LIGHTNESS + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let medium = (LIGHTNESS - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let short = (LIGHTNESS - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        let linear = [
            4.076_741_7 * long - 3.307_711_6 * medium + 0.230_969_94 * short,
            -1.268_438 * long + 2.609_757_4 * medium - 0.341_319_38 * short,
            -0.004_196_086_3 * long - 0.703_418_6 * medium + 1.707_614_7 * short,
        ];
        if strength <= 0.0 || linear.iter().all(|one| (0.0..=1.0).contains(one)) {
            return linear.map(|one| {
                let one = one.clamp(0.0, 1.0);
                let shown = match one <= 0.003_130_8 {
                    true => 12.92 * one,
                    false => 1.055 * one.powf(1.0 / 2.4) - 0.055,
                };
                (shown * 255.0).round() as u8
            });
        }
        strength -= 0.005;
    }
}

/// The color of each thing of the tree. The top folders have one each. The folders of one that has more than a third of the files have
/// one each instead. The smallest ones are grey.
pub fn colors(tree: &Tree) -> Vec<Option<u8>> {
    let mut colored = Vec::new();
    let mut next = tree.children(tree.root()).to_vec();
    while let Some(one) = next.pop() {
        let has_folders = !tree.children(one).iter().all(|&one| one < tree.files().end);
        if has_folders && tree.count(one) > tree.count(tree.root()) / 3 {
            next.extend(tree.children(one));
        } else {
            colored.push(one);
        }
    }
    colored.sort_by(|&one, &other| {
        let by_size = tree.count(other).cmp(&tree.count(one));
        by_size.then_with(|| tree.path(one).cmp(tree.path(other)))
    });
    let mut colors = vec![None; tree.len()];
    for (color, &one) in (0..COLORS).zip(&colored) {
        colors[one] = Some(color);
    }
    // A folder comes before what it has.
    for &folder in tree.deepest_first().iter().rev() {
        if let Some(color) = colors[folder] {
            for &one in tree.children(folder) {
                colors[one] = Some(color);
            }
        }
    }
    colors
}

/// The folders that can have their name on the map, the biggest first. The files that have folders beside them have the name of their
/// folder too: it is shown when the one of the whole folder isn't.
pub fn areas(tree: &Tree, balls: &[Ball], colors: &[Option<u8>]) -> Vec<Area> {
    let folders = tree.deepest_first().iter().copied();
    let is_shown = |&one: &Node| !tree.path(one).is_empty() && tree.count(one) >= SMALLEST;
    let mut folders: Vec<Node> = folders.filter(is_shown).collect();
    folders.sort_by(|&one, &other| {
        let by_size = tree.count(other).cmp(&tree.count(one));
        by_size.then_with(|| tree.path(one).cmp(tree.path(other)))
    });
    folders.truncate(NAMED);
    let areas = folders.into_iter().map(|one| Area {
        path: tree.path(one).into(),
        center: balls[one].center.0,
        radius: balls[one].radius,
        count: tree.count(one),
        color: colors[one],
    });
    areas.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents() {
        assert_eq!(accent("redis"), accent("redis"));
        assert_ne!(accent("redis"), accent("linux"));
        for hue in 0..360 {
            let [red, green, blue] = from_hue(hue as f32).map(f32::from);
            let light = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
            assert!((80.0..220.0).contains(&light), "{hue}: {light}");
        }
    }

    #[test]
    fn colors_of_folders() {
        let mut paths: Vec<Box<str>> = Vec::new();
        for (folder, count) in [("big/one", 8), ("big/two", 6), ("small", 7), ("big", 2)] {
            paths.extend((0..count).map(|at| format!("{folder}/{at}.c").into()));
        }
        let tree = Tree::new(&paths);
        let colors = colors(&tree);
        let of = |path: &str| {
            let file = paths.iter().position(|one| &**one == path).unwrap();
            colors[file]
        };
        // `big` has more than a third of the files.
        assert_eq!(of("big/one/0.c"), Some(0));
        assert_eq!(of("small/3.c"), Some(1));
        assert_eq!(of("big/two/5.c"), Some(2));
        assert_eq!(of("big/1.c"), Some(3));
        // Only the biggest have one.
        let paths: Vec<Box<str>> = (0..20).map(|at| format!("{at}/a.c").into()).collect();
        let tree = Tree::new(&paths);
        let colors = super::colors(&tree);
        let count = tree.files().filter(|&file| colors[file].is_some()).count();
        assert_eq!(count, usize::from(COLORS));
    }
}
