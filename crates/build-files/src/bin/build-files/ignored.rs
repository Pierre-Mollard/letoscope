//! The `.gitignore` files: what the people of a project don't keep with it. They are read as texts: nothing needs git.

use std::rc::Rc;

/// The rules of a folder, then those of the folders around it.
#[derive(Debug)]
pub struct Rules {
    /// The folder where they are written, from the one of the project, with its `/`. Empty for the one of the project.
    folder: String,
    rules: Vec<Rule>,
    around: Option<Rc<Rules>>,
}

/// A line.
#[derive(Debug)]
struct Rule {
    /// The names between the `/`. Only one when it is for any folder.
    parts: Vec<Part>,
    /// `a/b` and `/a` start from the folder of the file. `a` is for all the folders inside.
    is_from_folder: bool,
    /// `a/`
    is_only_for_folders: bool,
    /// `!a`
    is_kept: bool,
}

/// What a name has to be like. There are hundreds of thousands of names to compare with hundreds of them.
#[derive(Debug)]
enum Part {
    /// `**`: any number of folders.
    Any,
    /// `a.c`
    Name(Box<[u8]>),
    /// `*.o`
    End(Box<[u8]>),
    Pattern(Box<[u8]>),
}

impl Part {
    fn read(text: &[u8]) -> Self {
        let is_plain = |text: &[u8]| !text.iter().any(|one| b"*?[\\".contains(one));
        match text {
            b"**" => Self::Any,
            [b'*', end @ ..] if is_plain(end) => Self::End(end.into()),
            name if is_plain(name) => Self::Name(name.into()),
            pattern => Self::Pattern(pattern.into()),
        }
    }

    fn is_for(&self, name: &[u8]) -> bool {
        match self {
            Self::Any => true,
            Self::Name(own) => **own == *name,
            Self::End(end) => name.ends_with(end),
            Self::Pattern(pattern) => is_like(pattern, name),
        }
    }
}

impl Rule {
    /// `None` for a line that says nothing.
    fn read(line: &str) -> Option<Self> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut text = line.trim_end_matches(' ');
        // `a\ ` ends with a space.
        if text.ends_with('\\') && text.len() < line.len() {
            text = &line[..text.len() + 1];
        }
        if text.starts_with('#') {
            return None;
        }
        let (text, is_kept) = match text.strip_prefix('!') {
            Some(rest) => (rest, true),
            None => (text, false),
        };
        let (text, is_only_for_folders) = match text.strip_suffix('/') {
            Some(rest) => (rest, true),
            None => (text, false),
        };
        let is_from_folder = text.contains('/');
        let text = text.strip_prefix('/').unwrap_or(text);
        if text.is_empty() {
            return None;
        }
        let parts = text.split('/').map(|part| Part::read(part.as_bytes()));
        Some(Self {
            parts: parts.collect(),
            is_from_folder,
            is_only_for_folders,
            is_kept,
        })
    }

    /// `path` starts from the folder of the rule.
    fn is_for(&self, path: &str, is_folder: bool) -> bool {
        if self.is_only_for_folders && !is_folder {
            return false;
        }
        if !self.is_from_folder {
            let name = path.rsplit('/').next().unwrap_or(path);
            return self.parts[0].is_for(name.as_bytes());
        }
        let names: Vec<&[u8]> = path.split('/').map(str::as_bytes).collect();
        let (mut part, mut name) = (0, 0);
        // The last `**`, and the first name that it doesn't take.
        let mut any: Option<(usize, usize)> = None;
        while name < names.len() {
            match self.parts.get(part) {
                // At the end, it takes at least one name: `a/**` is not `a`.
                Some(Part::Any) if part + 1 == self.parts.len() => return true,
                Some(Part::Any) => {
                    part += 1;
                    any = Some((part, name));
                    continue;
                }
                Some(one) if one.is_for(names[name]) => {
                    part += 1;
                    name += 1;
                    continue;
                }
                _ => {}
            }
            let Some((after, taken)) = any else {
                return false;
            };
            any = Some((after, taken + 1));
            (part, name) = (after, taken + 1);
        }
        part == self.parts.len()
    }
}

/// Whether a name is like a pattern with `*`, `?` and `[a-z]`.
fn is_like(pattern: &[u8], name: &[u8]) -> bool {
    let (mut at, mut letter) = (0, 0);
    // What is after the last `*`, and the first letter that it doesn't take.
    let mut any: Option<(usize, usize)> = None;
    loop {
        if pattern.get(at) == Some(&b'*') {
            at += 1;
            any = Some((at, letter));
            continue;
        }
        let Some(&own) = name.get(letter) else {
            return at == pattern.len();
        };
        if let Some(length) = one_letter(&pattern[at..], own) {
            at += length;
            letter += 1;
            continue;
        }
        let Some((after, taken)) = any else {
            return false;
        };
        any = Some((after, taken + 1));
        (at, letter) = (after, taken + 1);
    }
}

/// The length of the start of a pattern that is for this letter. `None` when it is for other ones.
fn one_letter(pattern: &[u8], letter: u8) -> Option<usize> {
    match *pattern.first()? {
        b'?' => Some(1),
        b'\\' => (*pattern.get(1)? == letter).then_some(2),
        b'[' => {
            let is_other = matches!(pattern.get(1), Some(b'!' | b'^'));
            let first = if is_other { 2 } else { 1 };
            // `[]a]`: the first one is a letter.
            let length = pattern.get(first + 1..)?;
            let end = first + 1 + length.iter().position(|one| *one == b']')?;
            let (mut inside, mut is_there) = (&pattern[first..end], false);
            while let [one, rest @ ..] = inside {
                match rest {
                    [b'-', last, others @ ..] => {
                        is_there |= (*one..=*last).contains(&letter);
                        inside = others;
                    }
                    _ => {
                        is_there |= *one == letter;
                        inside = rest;
                    }
                }
            }
            (is_there != is_other).then_some(end + 1)
        }
        one => (one == letter).then_some(1),
    }
}

impl Rules {
    pub fn read(folder: &str, text: &str, around: Option<Rc<Self>>) -> Self {
        Self {
            folder: folder.to_owned(),
            rules: text.lines().filter_map(Rule::read).collect(),
            around,
        }
    }

    /// Whether a file or a folder is left out, from its path in the project. What is in a folder that is left out is too:
    /// nobody asks for it.
    pub fn leave_out(&self, path: &str, is_folder: bool) -> bool {
        let inside = &path[self.folder.len()..];
        // The last one wins, and those of the closest folder come first.
        let mut rules = self.rules.iter().rev();
        match rules.find(|rule| rule.is_for(inside, is_folder)) {
            Some(rule) => !rule.is_kept,
            None => {
                let around = self.around.as_ref();
                around.is_some_and(|around| around.leave_out(path, is_folder))
            }
        }
    }
}
