//! What the map draws of a graph: the files and the links, without their uses. It goes from the server to the map, then to the page, so it
//! has its own form in bytes.

use std::fmt;

use crate::{FileNumber, Graph, Sureness};

/// The first bytes, with the number of the form: another version of letoscope can write it differently.
const OUTLINE: &[u8] = b"letoscope outline 1\n";
const DRAWING: &[u8] = b"letoscope drawing 1\n";

/// The colors of the folders. What has none of them is grey.
pub const COLORS: u8 = 12;

/// A line between two files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutlineLink {
    pub from: FileNumber,
    pub to: FileNumber,
    pub sureness: Sureness,
    /// How many uses it has, or how many lines for an include.
    pub count: u32,
}

/// The files of a project, and how they are linked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outline {
    /// The path of each file, from the folder of the project.
    pub paths: Vec<Box<str>>,
    pub links: Vec<OutlineLink>,
    /// One for all the lines of a file that include another one.
    pub includes: Vec<OutlineLink>,
}

/// A folder that has a color, or a name on the map.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// It can be there twice: for the whole folder, then only for its own files, without those of its folders.
    pub path: Box<str>,
    pub center: [f32; 3],
    pub radius: f32,
    /// How many files it has, those of its folders included.
    pub count: u32,
    /// From 0 to [`COLORS`]. `None` when it is grey, or when it has files of several colors.
    pub color: Option<u8>,
}

/// An outline with a place for each file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawing {
    /// The name of the project.
    pub name: Box<str>,
    /// Red, green and blue.
    pub accent: [u8; 3],
    pub outline: Outline,
    /// All of them are at less than 1 from the middle.
    pub places: Vec<[f32; 3]>,
    /// The radius of a file. None of them touches another one.
    pub size: f32,
    /// The color of each file, as in [`Area`].
    pub colors: Vec<Option<u8>>,
    /// The folders with a name on the map, the biggest first.
    pub areas: Vec<Area>,
}

/// The bytes are not the ones of this version, or some are missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrongBytes;

impl fmt::Display for WrongBytes {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        to.write_str("this is not a map that this version of letoscope has written")
    }
}

impl std::error::Error for WrongBytes {}

impl Outline {
    pub fn new(graph: &Graph) -> Self {
        let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
        let links = graph.links().iter().map(|link| OutlineLink {
            from: link.from,
            to: link.to,
            sureness: link.sureness,
            count: count(link.count()),
        });
        let mut includes: Vec<_> = graph
            .includes()
            .iter()
            .filter(|one| one.from != one.to)
            .map(|one| (one.from, one.to, one.sureness))
            .collect();
        includes.sort_unstable();
        let includes = includes.chunk_by(|one, other| (one.0, one.1) == (other.0, other.1));
        let includes = includes.map(|same| OutlineLink {
            from: same[0].0,
            to: same[0].1,
            sureness: same[0].2,
            count: count(same.len()),
        });
        Self {
            paths: graph.files().iter().map(|file| file.path.clone()).collect(),
            links: links.collect(),
            includes: includes.collect(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut to = Writer::new(OUTLINE);
        to.outline(self);
        to.0
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, WrongBytes> {
        let mut from = Reader::new(bytes, OUTLINE)?;
        let outline = from.outline()?;
        from.end(outline)
    }
}

impl Drawing {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut to = Writer::new(DRAWING);
        to.text(&self.name);
        to.0.extend(self.accent);
        to.outline(&self.outline);
        for place in &self.places {
            to.place(*place);
        }
        to.0.extend(self.size.to_le_bytes());
        for color in &self.colors {
            to.color(*color);
        }
        to.number(self.areas.len());
        for area in &self.areas {
            to.text(&area.path);
            to.place(area.center);
            to.0.extend(area.radius.to_le_bytes());
            to.0.extend(area.count.to_le_bytes());
            to.color(area.color);
        }
        to.0
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, WrongBytes> {
        let mut from = Reader::new(bytes, DRAWING)?;
        let name = from.text()?;
        let accent = from.take()?;
        let outline = from.outline()?;
        let files = 0..outline.paths.len();
        let places = files
            .clone()
            .map(|_| from.place())
            .collect::<Result<_, _>>()?;
        let size = f32::from_le_bytes(from.take()?);
        let colors = files.map(|_| from.color()).collect::<Result<_, _>>()?;
        let areas = 0..from.number()?;
        let areas = areas.map(|_| {
            Ok(Area {
                path: from.text()?,
                center: from.place()?,
                radius: f32::from_le_bytes(from.take()?),
                count: u32::from_le_bytes(from.take()?),
                color: from.color()?,
            })
        });
        let areas = areas.collect::<Result<_, _>>()?;
        from.end(Self {
            name,
            accent,
            outline,
            places,
            size,
            colors,
            areas,
        })
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn new(start: &[u8]) -> Self {
        Self(start.to_vec())
    }

    fn number(&mut self, number: usize) {
        let number = u32::try_from(number).expect("fewer than 4 billion things");
        self.0.extend(number.to_le_bytes());
    }

    fn text(&mut self, text: &str) {
        self.number(text.len());
        self.0.extend(text.as_bytes());
    }

    fn place(&mut self, place: [f32; 3]) {
        self.0
            .extend(place.iter().flat_map(|one| one.to_le_bytes()));
    }

    fn color(&mut self, color: Option<u8>) {
        self.0.push(color.unwrap_or(u8::MAX));
    }

    fn outline(&mut self, outline: &Outline) {
        self.number(outline.paths.len());
        for path in &outline.paths {
            self.text(path);
        }
        for links in [&outline.links, &outline.includes] {
            self.number(links.len());
            for link in links {
                self.0.extend(link.from.to_le_bytes());
                self.0.extend(link.to.to_le_bytes());
                self.0.extend(link.count.to_le_bytes());
                self.0.push(link.sureness as u8);
            }
        }
    }
}

struct Reader<'b>(&'b [u8]);

impl<'b> Reader<'b> {
    fn new(bytes: &'b [u8], start: &[u8]) -> Result<Self, WrongBytes> {
        bytes.strip_prefix(start).map(Self).ok_or(WrongBytes)
    }

    fn part(&mut self, length: usize) -> Result<&'b [u8], WrongBytes> {
        let (part, rest) = self.0.split_at_checked(length).ok_or(WrongBytes)?;
        self.0 = rest;
        Ok(part)
    }

    fn take<const LENGTH: usize>(&mut self) -> Result<[u8; LENGTH], WrongBytes> {
        let (part, rest) = self.0.split_first_chunk().ok_or(WrongBytes)?;
        self.0 = rest;
        Ok(*part)
    }

    fn number(&mut self) -> Result<usize, WrongBytes> {
        Ok(u32::from_le_bytes(self.take()?) as usize)
    }

    fn text(&mut self) -> Result<Box<str>, WrongBytes> {
        let length = self.number()?;
        let text = str::from_utf8(self.part(length)?).map_err(|_| WrongBytes)?;
        Ok(text.into())
    }

    fn place(&mut self) -> Result<[f32; 3], WrongBytes> {
        let mut place = [0.0; 3];
        for one in &mut place {
            *one = f32::from_le_bytes(self.take()?);
        }
        Ok(place)
    }

    fn color(&mut self) -> Result<Option<u8>, WrongBytes> {
        match self.take()? {
            [u8::MAX] => Ok(None),
            [color] if color < COLORS => Ok(Some(color)),
            _ => Err(WrongBytes),
        }
    }

    fn outline(&mut self) -> Result<Outline, WrongBytes> {
        let paths = 0..self.number()?;
        let paths = paths.map(|_| self.text()).collect::<Result<Vec<_>, _>>()?;
        let mut links = || -> Result<Vec<_>, WrongBytes> {
            let links = 0..self.number()?;
            links
                .map(|_| self.link(paths.len()))
                .collect::<Result<_, _>>()
        };
        let (links, includes) = (links()?, links()?);
        Ok(Outline {
            paths,
            links,
            includes,
        })
    }

    fn link(&mut self, files: usize) -> Result<OutlineLink, WrongBytes> {
        let [from, to, count] = [self.take()?, self.take()?, self.take()?].map(u32::from_le_bytes);
        if from.max(to) as usize >= files {
            return Err(WrongBytes);
        }
        let all = [
            Sureness::Certain,
            Sureness::DependsOnBuild,
            Sureness::Possible,
            Sureness::CantTell,
        ];
        let [sureness] = self.take()?;
        let sureness = all.into_iter().find(|one| *one as u8 == sureness);
        Ok(OutlineLink {
            from,
            to,
            sureness: sureness.ok_or(WrongBytes)?,
            count,
        })
    }

    /// Nothing can be left.
    fn end<T>(self, found: T) -> Result<T, WrongBytes> {
        self.0.is_empty().then_some(found).ok_or(WrongBytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileLinks, NewUse, Point, Target};

    fn outline() -> Outline {
        let files = ["a.c", "b/b.h", "c.c"].map(|path| Point {
            path: path.into(),
            when: None,
        });
        let mut links = FileLinks::default();
        for (to, start, sureness) in [
            (1, 9, Sureness::CantTell),
            (1, 5, Sureness::DependsOnBuild),
            (2, 7, Sureness::Possible),
        ] {
            links.add_use(NewUse {
                to,
                name: "push",
                start,
                sureness,
                target: Target::Definition,
                when: None,
            });
        }
        links.add_include(1, 0, Sureness::CantTell, None);
        links.add_include(1, 20, Sureness::Certain, None);
        links.add_include(0, 30, Sureness::Certain, None);
        let found = vec![links, FileLinks::default(), FileLinks::default()];
        Outline::new(&Graph::new(files.into(), found))
    }

    fn drawing() -> Drawing {
        Drawing {
            name: "été".into(),
            accent: [1, 2, 3],
            outline: outline(),
            places: vec![[0.5, -1.0, 0.0]; 3],
            size: 0.5,
            colors: vec![Some(0), None, Some(COLORS - 1)],
            areas: vec![Area {
                path: "b".into(),
                center: [0.0, 0.25, 1.0],
                radius: 0.5,
                count: 1,
                color: Some(3),
            }],
        }
    }

    #[test]
    fn what_is_drawn() {
        let outline = outline();
        let shown = |links: &[OutlineLink]| -> Vec<_> {
            let links = links.iter();
            links
                .map(|one| (one.from, one.to, one.sureness, one.count))
                .collect()
        };
        assert_eq!(
            shown(&outline.links),
            [
                (0, 1, Sureness::DependsOnBuild, 2),
                (0, 2, Sureness::Possible, 1)
            ]
        );
        // A file that includes itself isn't linked with anything.
        assert_eq!(shown(&outline.includes), [(0, 1, Sureness::Certain, 2)]);
    }

    #[test]
    fn bytes() {
        let outline = outline();
        assert_eq!(Outline::from_bytes(&outline.to_bytes()), Ok(outline));
        let drawing = drawing();
        assert_eq!(Drawing::from_bytes(&drawing.to_bytes()), Ok(drawing));
        assert_eq!(
            Outline::from_bytes(&Outline::default().to_bytes()),
            Ok(Outline::default())
        );
    }

    #[test]
    fn wrong_bytes() {
        let bytes = drawing().to_bytes();
        for length in 0..bytes.len() {
            assert_eq!(Drawing::from_bytes(&bytes[..length]), Err(WrongBytes));
        }
        let longer = [&*bytes, b"a"].concat();
        assert_eq!(Drawing::from_bytes(&longer), Err(WrongBytes));
        assert_eq!(Outline::from_bytes(&bytes), Err(WrongBytes));
        // A link to a file that isn't there.
        let mut outline = outline();
        outline.paths.pop();
        assert_eq!(Outline::from_bytes(&outline.to_bytes()), Err(WrongBytes));
    }
}
