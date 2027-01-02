//! What the page knows, and how each message changes it. Nothing here knows the browser.

use glam::{Mat4, Vec2, Vec3};
use model::{Drawing, FileNumber};

use crate::camera::{Camera, scale};

/// How far from a point the mouse can be, in pixels.
const NEAR: f32 = 9.0;

/// The names of two folders are never closer than this.
const NAME_HEIGHT: f32 = 20.0;
const LETTER_WIDTH: f32 = 7.5;

/// The radius of a folder on the screen, in pixels: under the first one it has no name, and above the second one its folders have theirs.
const SMALLEST_NAMED: f32 = 14.0;
const OPEN: f32 = 110.0;

pub enum Message {
    Turn(f32, f32),
    Slide(f32, f32),
    Zoom(f32),
    /// The mouse is there, without any button.
    Point(Vec2),
    Click(Vec2),
    /// The mouse is not on the map any more.
    Leave,
    Escape,
    Resize(Vec2),
}

/// The links of one file, by the places of the links in the drawing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Linked {
    pub uses: Vec<usize>,
    pub used_by: Vec<usize>,
}

pub struct State {
    pub drawing: Drawing,
    pub camera: Camera,
    pub hovered: Option<FileNumber>,
    pub selected: Option<FileNumber>,
    /// Where the mouse was the last time.
    pub mouse: Vec2,
    /// The one of the page, in its own pixels.
    pub size: Vec2,
    /// How many files each file uses, and how many use it.
    counts: Vec<(u32, u32)>,
}

/// The name of a folder on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Name {
    /// Its number in the areas of the drawing.
    pub area: usize,
    pub at: Vec2,
}

impl State {
    pub fn new(drawing: Drawing, size: Vec2) -> Self {
        let mut counts = vec![(0, 0); drawing.outline.paths.len()];
        for link in &drawing.outline.links {
            counts[link.from as usize].0 += 1;
            counts[link.to as usize].1 += 1;
        }
        Self {
            drawing,
            camera: Camera::default(),
            hovered: None,
            selected: None,
            mouse: Vec2::ZERO,
            size,
            counts,
        }
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::Turn(dx, dy) => self.camera.turn(dx, dy),
            Message::Slide(dx, dy) => self.camera.slide(dx, dy, self.size.y),
            Message::Zoom(pixels) => self.camera.zoom(pixels),
            Message::Point(at) => {
                self.mouse = at;
                self.hovered = self.file_at(at);
                return;
            }
            Message::Click(at) => {
                self.selected = self.file_at(at);
                return;
            }
            Message::Leave => {}
            Message::Escape => self.selected = None,
            Message::Resize(size) => self.size = size.max(Vec2::ONE),
        }
        self.hovered = None;
    }

    pub fn path(&self, file: FileNumber) -> &str {
        &self.drawing.outline.paths[file as usize]
    }

    /// How many files it uses, and how many use it.
    pub fn counts(&self, file: FileNumber) -> (u32, u32) {
        self.counts[file as usize]
    }

    pub fn linked(&self, file: FileNumber) -> Linked {
        let mut linked = Linked::default();
        for (at, link) in self.drawing.outline.links.iter().enumerate() {
            if link.from == file {
                linked.uses.push(at);
            } else if link.to == file {
                linked.used_by.push(at);
            }
        }
        linked
    }

    /// The radius of a point. Those of a project with a few files are not huge.
    pub fn point_size(&self) -> f32 {
        self.drawing.size.min(0.05)
    }

    pub fn matrix(&self) -> Mat4 {
        self.camera.matrix(self.size.x / self.size.y)
    }

    /// Where something is on the page, and how far from the eye. `None` when it is behind.
    fn seen(&self, matrix: &Mat4, place: [f32; 3]) -> Option<(Vec2, f32)> {
        let found = *matrix * Vec3::from(place).extend(1.0);
        (found.w > 0.005).then(|| {
            let at = Vec2::new(found.x, -found.y) / found.w;
            ((at + 1.0) / 2.0 * self.size, found.w)
        })
    }

    /// The file under the mouse. When several are, the one in front.
    fn file_at(&self, mouse: Vec2) -> Option<FileNumber> {
        let matrix = self.matrix();
        let size = self.point_size() * scale(self.size.y);
        let files = (0..).zip(&self.drawing.places);
        let found = files.filter_map(|(file, &place)| {
            let (at, depth) = self.seen(&matrix, place)?;
            let (away, radius) = (at.distance(mouse), size / depth);
            // On the point itself, the closest one of the eye. Around it, the closest one of the mouse.
            let order = (away > radius) as u8;
            let rank = if away > radius { away } else { depth };
            (away <= radius.max(NEAR)).then_some((file, order, rank))
        });
        let best = found.min_by(|one, other| {
            let by_order = one.1.cmp(&other.1);
            by_order.then(one.2.total_cmp(&other.2))
        });
        best.map(|(file, ..)| file)
    }

    /// The names that have room, the ones of the biggest folders first. A folder that is large on the screen gives its place to the folders
    /// that it has.
    pub fn names(&self) -> Vec<Name> {
        let matrix = self.matrix();
        let scale = scale(self.size.y);
        let areas = &self.drawing.areas;
        let is_in = |path: &str, folder: &str| {
            let rest = path.strip_prefix(folder);
            rest.is_some_and(|rest| rest.starts_with('/'))
        };
        let is_there = |path: &str, folder: &str| path == folder || is_in(path, folder);
        let mut closed: Vec<&str> = Vec::new();
        let mut shown: Vec<(Name, f32)> = Vec::new();
        // A folder is bigger than the ones that it has, so it comes before them.
        for (area, one) in areas.iter().enumerate() {
            let Some((middle, depth)) = self.seen(&matrix, one.center) else {
                continue;
            };
            let radius = one.radius * scale / depth;
            if radius < SMALLEST_NAMED || closed.iter().any(|folder| is_there(&one.path, folder)) {
                continue;
            }
            let has_folders = areas.iter().any(|other| is_in(&other.path, &one.path));
            if radius > OPEN && has_folders {
                continue;
            }
            closed.push(&one.path);
            // Above it, or at the top of the page when it is larger than the page.
            let at = Vec2::new(middle.x, (middle.y - radius * 0.9 - 8.0).max(NAME_HEIGHT));
            if !(at.cmpge(Vec2::ZERO).all() && at.cmple(self.size).all()) {
                continue;
            }
            let half = one.path.chars().count() as f32 * LETTER_WIDTH / 2.0;
            let has_room = shown.iter().all(|(other, width)| {
                let away = (other.at - at).abs();
                away.y > NAME_HEIGHT || away.x > half + width + LETTER_WIDTH
            });
            if has_room {
                shown.push((Name { area, at }, half));
            }
        }
        shown.into_iter().map(|(name, _)| name).collect()
    }
}

#[cfg(test)]
mod tests {
    use model::{Area, Outline, OutlineLink, Sureness};

    use super::*;

    fn state() -> State {
        let links = [(0, 1), (2, 0), (1, 2)].map(|(from, to)| OutlineLink {
            from,
            to,
            sureness: Sureness::Certain,
            count: 1,
        });
        let area = |path: &str, x, radius| Area {
            path: path.into(),
            center: [x, 0.0, 0.0],
            radius,
            count: 3,
            color: None,
        };
        let drawing = Drawing {
            outline: Outline {
                paths: ["a.c", "b.c", "c.c"].map(Into::into).into(),
                links: links.into(),
                includes: Vec::new(),
            },
            size: 0.02,
            places: vec![[0.0; 3], [0.5, 0.0, 0.0], [0.0, 0.5, 0.0]],
            colors: vec![None; 3],
            areas: vec![
                area("big", 0.0, 0.5),
                area("big/in", 0.1, 0.2),
                area("big", -0.4, 0.15),
                area("other", 1.0, 0.2),
            ],
            ..Drawing::default()
        };
        State::new(drawing, Vec2::new(800.0, 600.0))
    }

    #[test]
    fn mouse() {
        let mut state = state();
        state.update(Message::Point(Vec2::new(402.0, 303.0)));
        assert_eq!(state.hovered, Some(0));
        state.update(Message::Click(Vec2::new(402.0, 303.0)));
        assert_eq!(state.selected, Some(0));
        // Nothing is known any more of what is under the mouse.
        state.update(Message::Turn(10.0, 0.0));
        assert_eq!((state.hovered, state.selected), (None, Some(0)));
        state.update(Message::Click(Vec2::new(20.0, 20.0)));
        assert_eq!(state.selected, None);
    }

    #[test]
    fn sliding() {
        // What is under the mouse follows it.
        let mut state = state();
        state.update(Message::Slide(100.0, -50.0));
        state.update(Message::Point(Vec2::new(500.0, 250.0)));
        assert_eq!(state.hovered, Some(0));
    }

    #[test]
    fn links() {
        let state = state();
        let expected = Linked {
            uses: vec![0],
            used_by: vec![1],
        };
        assert_eq!(state.linked(0), expected);
        assert_eq!(state.counts(0), (1, 1));
    }

    #[test]
    fn names() {
        let mut state = state();
        fn shown(state: &State) -> Vec<&str> {
            let names = state.names().into_iter();
            names
                .map(|one| &*state.drawing.areas[one.area].path)
                .collect()
        }
        state.update(Message::Zoom(900.0));
        assert_eq!(shown(&state), ["big", "other"]);
        // `big` is larger on the screen.
        state.update(Message::Zoom(-900.0));
        assert_eq!(shown(&state), ["big/in", "big", "other"]);
        state.update(Message::Zoom(3000.0));
        // From far away, only the biggest one has a name.
        assert_eq!(shown(&state), ["big"]);
    }
}
