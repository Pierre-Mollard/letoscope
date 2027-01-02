//! Where each file goes. Each folder is a ball, with its files and the balls of its folders inside. In a ball, everything pushes the rest
//! away, and the links pull together what they join: two files, or two folders whose files are linked. So the files of a folder always
//! stay close, whatever their links are.

use std::collections::HashMap;

use model::{Outline, OutlineLink, Sureness};

use crate::folders::{Node, Tree};
use crate::place::Place;

/// The part of a ball that what is inside fills. The rest is the room to see between them: the files need it, and the balls of the folders
/// already have some.
const FILLED_BY_FILES: f32 = 0.05;
const FILLED_BY_FOLDERS: f32 = 0.35;

/// How strongly the links pull, beside what keeps a ball together.
const PULL: f32 = 0.6;

/// The steps of a ball, first alone, then with the links that go out of it.
const STEPS: usize = 220;
const OUTER_STEPS: usize = 80;

/// The smallest distance between two things, beside the sum of their radiuses.
const GAP: f32 = 1.15;

/// What a ball is beside what it has: the edge of a folder is then not on the edge of its neighbor.
const MARGIN: f32 = 1.08;

/// How much the radius of a ball that is evenly filled is larger than the mean distance to its middle.
const EVEN: f32 = 1.29;

/// What is placed: a file, or a folder.
#[derive(Clone, Copy, Debug)]
pub struct Ball {
    pub center: Place,
    pub radius: f32,
}

/// How strongly two things of the same folder are linked, by their places in this folder.
struct Spring {
    from: usize,
    to: usize,
    weight: f32,
}

/// The same place for the same project, each time. The middle of the files is at 0, and the farthest one at 1.
pub fn place(tree: &Tree, outline: &Outline) -> Vec<Ball> {
    let mut springs = springs(tree, outline);
    let mut balls = vec![
        Ball {
            center: Place::ZERO,
            radius: 1.0,
        };
        tree.len()
    ];
    // Around the center of its folder for now.
    let mut totals: HashMap<Node, Vec<f32>> = HashMap::new();
    for &folder in tree.deepest_first() {
        let children = tree.children(folder);
        let own = springs.entry(folder).or_default();
        let mut total = vec![0.0; children.len()];
        for spring in own.iter() {
            total[spring.from] += spring.weight;
            total[spring.to] += spring.weight;
        }
        let radiuses: Vec<f32> = children.iter().map(|&one| balls[one].radius).collect();
        let filled = filled(tree, folder);
        let mut places = first_places(&radiuses, filled);
        let pull = vec![Place::ZERO; children.len()];
        let around = (&*pull, f32::INFINITY);
        spread(&mut places, &radiuses, filled, own, &total, around, STEPS);
        balls[folder].radius = centered(&mut places, &radiuses) * MARGIN;
        for (&one, place) in children.iter().zip(places) {
            balls[one].center = place;
        }
        totals.insert(folder, total);
    }
    // From the root, so that what is outside of a folder already has its place.
    for &folder in tree.deepest_first().iter().rev() {
        let middle = balls[folder].center;
        for &one in tree.children(folder) {
            balls[one].center += middle;
        }
    }
    turn_to_outside(tree, outline, &springs, &totals, &mut balls);
    let (mut low, mut high) = (Place([f32::MAX; 3]), Place([f32::MIN; 3]));
    for ball in &balls[tree.files()] {
        for side in 0..3 {
            low.0[side] = low.0[side].min(ball.center.0[side]);
            high.0[side] = high.0[side].max(ball.center.0[side]);
        }
    }
    let middle = (low + high) * 0.5;
    let away = |ball: &Ball| (ball.center - middle).square().sqrt();
    let farthest = balls[tree.files()].iter().map(away).fold(0.0, f32::max);
    // With one file, there is no distance.
    let scale = if farthest > 0.0 { 1.0 / farthest } else { 1.0 };
    for ball in &mut balls {
        ball.center = (ball.center - middle) * scale;
        ball.radius *= scale;
    }
    balls
}

/// Two files with a thousand uses are not a thousand times closer, and what is not sure pulls less.
fn weight(link: &OutlineLink) -> f32 {
    let sure = match link.sureness {
        Sureness::Certain => 1.0,
        Sureness::DependsOnBuild => 0.7,
        Sureness::Possible => 0.3,
        Sureness::CantTell => 0.1,
    };
    sure * (1.0 + (link.count as f32).ln())
}

/// The two things that a link joins, in the smallest folder that has both, and this folder.
fn joined(tree: &Tree, link: &OutlineLink) -> Option<(Node, Node, Node)> {
    let depth = |node| tree.up_from(node).count();
    let (mut from, mut to) = (link.from as Node, link.to as Node);
    let (from_depth, to_depth) = (depth(from), depth(to));
    for _ in to_depth..from_depth {
        from = tree.parent(from)?;
    }
    for _ in from_depth..to_depth {
        to = tree.parent(to)?;
    }
    if from == to {
        return None;
    }
    loop {
        let folders = (tree.parent(from)?, tree.parent(to)?);
        if folders.0 == folders.1 {
            return Some((from, to, folders.0));
        }
        (from, to) = folders;
    }
}

/// For each folder, the links between what it has.
fn springs(tree: &Tree, outline: &Outline) -> HashMap<Node, Vec<Spring>> {
    let mut at = vec![0; tree.len()];
    for &folder in tree.deepest_first() {
        for (place, &one) in tree.children(folder).iter().enumerate() {
            at[one] = place;
        }
    }
    let mut all: Vec<(Node, usize, usize, f32)> = Vec::with_capacity(outline.links.len());
    for link in &outline.links {
        if let Some((from, to, folder)) = joined(tree, link) {
            let (from, to) = (at[from], at[to]);
            all.push((folder, from.min(to), from.max(to), weight(link)));
        }
    }
    // The order of the links is always the same, and so is the one of these sums.
    all.sort_by_key(|&(folder, from, to, _)| (folder, from, to));
    let mut found: HashMap<Node, Vec<Spring>> = HashMap::new();
    for same in all.chunk_by(|one, other| (one.0, one.1, one.2) == (other.0, other.1, other.2)) {
        let (folder, from, to, _) = same[0];
        found.entry(folder).or_default().push(Spring {
            from,
            to,
            weight: same.iter().map(|one| one.3).sum(),
        });
    }
    found
}

/// A folder has files, or folders, but never both.
fn filled(tree: &Tree, folder: Node) -> f32 {
    let has_files = tree
        .children(folder)
        .first()
        .is_some_and(|&one| one < tree.files().end);
    if has_files {
        FILLED_BY_FILES
    } else {
        FILLED_BY_FOLDERS
    }
}

/// Spread in a ball, without anything random.
fn first_places(radiuses: &[f32], filled: f32) -> Vec<Place> {
    /// The angle that never comes back to the same place.
    const GOLDEN: f32 = 2.399_963;
    let size = size_of(radiuses, filled);
    let count = radiuses.len() as f32;
    let places = (0..radiuses.len()).map(|at| {
        let at = at as f32 + 0.5;
        let height = 1.0 - 2.0 * (at * 0.618_034).fract();
        let (sin, cos) = (at * GOLDEN).sin_cos();
        let flat = (1.0 - height * height).max(0.0).sqrt();
        Place([flat * cos, height, flat * sin]) * (size * (at / count).cbrt())
    });
    places.collect()
}

/// The radius of a ball that has room for all of them.
fn size_of(radiuses: &[f32], filled: f32) -> f32 {
    let volume: f32 = radiuses.iter().map(|one| one.powi(3)).sum();
    (volume / filled).cbrt()
}

/// Moves everything until it is where the forces are equal. Everything pushes the rest away as much as it is big, and is pulled to the
/// middle: this alone fills the ball evenly. The links then pull together what they join. `total` is the weight of all the links of each
/// one, `outer` what pulls it out of the ball, and `limit` the radius that the ball can't leave.
fn spread(
    places: &mut [Place],
    radiuses: &[f32],
    filled: f32,
    springs: &[Spring],
    total: &[f32],
    (outer, limit): (&[Place], f32),
    steps: usize,
) {
    if places.len() < 2 {
        return;
    }
    let size = size_of(radiuses, filled);
    let volumes: Vec<f32> = radiuses.iter().map(|one| one.powi(3)).collect();
    let mut forces = vec![Place::ZERO; places.len()];
    for step in 0..steps {
        for ((force, place), outer) in forces.iter_mut().zip(&*places).zip(outer) {
            *force = (*outer * PULL - *place) * filled;
        }
        for one in 0..places.len() {
            let mut own = Place::ZERO;
            for other in one + 1..places.len() {
                let between = places[one] - places[other];
                let closest = (radiuses[one] + radiuses[other]) * GAP;
                let distance = between.square().max(closest * closest * 0.25);
                let push = between * (1.0 / (distance * distance.sqrt()));
                own += push * volumes[other];
                forces[other] += push * -volumes[one];
            }
            forces[one] += own;
        }
        for spring in springs {
            let between = places[spring.to] - places[spring.from];
            let closest = (radiuses[spring.from] + radiuses[spring.to]) * GAP;
            let distance = between.square().sqrt();
            let pull = between * (PULL * filled * (1.0 - closest / distance.max(closest)));
            forces[spring.from] += pull * (spring.weight / total[spring.from]);
            forces[spring.to] += pull * (-spring.weight / total[spring.to]);
        }
        // Slower and slower, so that it ends still.
        let left = 1.0 - step as f32 / steps as f32;
        let longest = size * 0.2 * left;
        for (place, force) in places.iter_mut().zip(&forces) {
            let moved = *force * (0.25 / filled);
            let length = moved.square().sqrt();
            *place += moved * (longest / length.max(longest));
        }
    }
    push_apart(places, radiuses, limit);
}

/// Nothing is inside something else at the end.
fn push_apart(places: &mut [Place], radiuses: &[f32], limit: f32) {
    const MOST: usize = 60;
    for _ in 0..MOST {
        let mut is_done = true;
        for (place, radius) in places.iter_mut().zip(radiuses) {
            let (length, most) = (place.square().sqrt(), (limit - radius).max(0.0));
            if length > most {
                *place = *place * (most / length);
            }
        }
        for one in 0..places.len() {
            for other in one + 1..places.len() {
                let closest = (radiuses[one] + radiuses[other]) * GAP;
                let between = places[one] - places[other];
                let distance = between.square();
                if distance >= closest * closest * 0.998 {
                    continue;
                }
                is_done = false;
                let distance = distance.sqrt();
                let way = match distance > closest * 1e-3 {
                    true => between * (1.0 / distance),
                    false => Place([0.0, 1.0, 0.0]),
                };
                let missing = closest - distance;
                // The biggest one moves less.
                let part = radiuses[other] / (radiuses[one] + radiuses[other]);
                places[one] += way * (missing * part);
                places[other] += way * (-missing * (1.0 - part));
            }
        }
        if is_done {
            return;
        }
    }
}

/// Puts the middle at 0, and gives the radius around it. The few things that are far from the others don't count: with them, each folder would
/// be lost in an empty ball.
fn centered(places: &mut [Place], radiuses: &[f32]) -> f32 {
    let volume: f32 = radiuses.iter().map(|one| one.powi(3)).sum();
    let mut middle = Place::ZERO;
    for (place, radius) in places.iter().zip(radiuses) {
        middle += *place * (radius.powi(3) / volume.max(f32::MIN_POSITIVE));
    }
    let (mut largest, mut mean) = (1.0_f32, 0.0);
    for (place, radius) in places.iter_mut().zip(radiuses) {
        *place = *place - middle;
        largest = largest.max(place.square().sqrt() + radius);
        mean += (place.square() + 0.6 * radius * radius) * radius.powi(3) / volume;
    }
    largest.min((mean.sqrt() * EVEN).max(1.0))
}

/// In each folder, what is linked with the outside goes to this side of the ball.
fn turn_to_outside(
    tree: &Tree,
    outline: &Outline,
    springs: &HashMap<Node, Vec<Spring>>,
    totals: &HashMap<Node, Vec<f32>>,
    balls: &mut [Ball],
) {
    // For each thing, where its links go out of its folder, and their weight.
    let mut outside = vec![(Place::ZERO, 0.0_f32); tree.len()];
    for link in &outline.links {
        let Some((_, _, folder)) = joined(tree, link) else {
            continue;
        };
        let weight = weight(link);
        let (from, to) = (link.from as Node, link.to as Node);
        for (one, other) in [(from, to), (to, from)] {
            let target = balls[other].center;
            for inside in tree.up_from(one) {
                let parent = tree.parent(inside);
                if parent.is_none_or(|parent| parent == folder) {
                    break;
                }
                outside[inside].0 += target * weight;
                outside[inside].1 += weight;
            }
        }
    }
    for &folder in tree.deepest_first().iter().rev() {
        let children = tree.children(folder);
        if folder == tree.root() || children.len() < 2 {
            continue;
        }
        let Ball { center, radius } = balls[folder];
        let own = &totals[&folder];
        let mut total = Vec::with_capacity(children.len());
        let mut pull = Vec::with_capacity(children.len());
        for (&one, own) in children.iter().zip(own) {
            let (sum, weight) = outside[one];
            let all = own + weight;
            total.push(all.max(f32::MIN_POSITIVE));
            let way = sum * (1.0 / weight.max(f32::MIN_POSITIVE)) - center;
            let length = way.square().sqrt().max(f32::MIN_POSITIVE);
            pull.push(way * (radius * 0.5 * weight / (length * all.max(f32::MIN_POSITIVE))));
        }
        let old: Vec<Place> = children.iter().map(|&one| balls[one].center).collect();
        let radiuses: Vec<f32> = children.iter().map(|&one| balls[one].radius).collect();
        let mut places: Vec<Place> = old.iter().map(|&one| one - center).collect();
        spread(
            &mut places,
            &radiuses,
            filled(tree, folder),
            &springs[&folder],
            &total,
            (&pull, radius / MARGIN),
            OUTER_STEPS,
        );
        for ((&one, place), old) in children.iter().zip(places).zip(old) {
            let moved = center + place - old;
            move_all(tree, balls, one, moved);
        }
    }
}

fn move_all(tree: &Tree, balls: &mut [Ball], node: Node, way: Place) {
    balls[node].center += way;
    for &one in tree.children(node) {
        move_all(tree, balls, one, way);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(files: &[&str], links: &[(u32, u32)]) -> Outline {
        let links = links.iter().map(|&(from, to)| OutlineLink {
            from,
            to,
            sureness: Sureness::Certain,
            count: 5,
        });
        Outline {
            paths: files.iter().map(|&path| path.into()).collect(),
            links: links.collect(),
            includes: Vec::new(),
        }
    }

    fn distance(one: Ball, other: Ball) -> f32 {
        (one.center - other.center).square().sqrt()
    }

    #[test]
    fn balls() {
        let mut files: Vec<String> = Vec::new();
        for folder in ["a", "b", "c/d", "c/e", "c"] {
            files.extend((0..30).map(|at| format!("{folder}/{at}.c")));
        }
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let links: Vec<_> = (0..150).map(|at| (at, (at * 7 + 3) % 150)).collect();
        let outline = outline(&files, &links);
        let tree = Tree::new(&outline.paths);
        let balls = place(&tree, &outline);
        for node in 0..tree.len() {
            let Some(folder) = tree.parent(node) else {
                continue;
            };
            let all = balls[node].center.0;
            assert!(all.iter().all(|one| one.is_finite()));
            // Each thing is close to its folder, and not inside another one.
            let from_middle = distance(balls[node], balls[folder]);
            assert!(from_middle <= balls[folder].radius * 1.5);
            for &other in tree.children(folder).iter().filter(|&&one| one != node) {
                let apart = distance(balls[node], balls[other]);
                assert!(apart > (balls[node].radius + balls[other].radius) * 0.9);
            }
        }
        // The same again.
        let again = place(&tree, &outline);
        assert!(
            balls
                .iter()
                .zip(&again)
                .all(|(one, other)| one.center == other.center)
        );
    }

    #[test]
    fn links_pull() {
        let files: Vec<String> = (0..40).map(|at| format!("{at:02}.c")).collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let outline = outline(&files, &[(3, 31), (8, 20)]);
        let tree = Tree::new(&outline.paths);
        let balls = place(&tree, &outline);
        let mut all: Vec<f32> = (0..40)
            .flat_map(|one| (0..one).map(move |other| (one, other)))
            .map(|(one, other)| distance(balls[one], balls[other]))
            .collect();
        all.sort_by(f32::total_cmp);
        let near = all[all.len() / 20];
        assert!(distance(balls[3], balls[31]) < near);
        assert!(distance(balls[8], balls[20]) < near);
    }

    #[test]
    fn small_projects() {
        for files in [&[][..], &["a.c"], &["a/b/c.c"], &["a.c", "b.c"]] {
            let outline = outline(files, &[]);
            let tree = Tree::new(&outline.paths);
            let balls = place(&tree, &outline);
            let mut all = balls.iter().flat_map(|one| one.center.0);
            assert!(all.all(f32::is_finite));
        }
    }
}
