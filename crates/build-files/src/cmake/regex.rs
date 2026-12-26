//! The regular expressions of CMake: `.`, `[a-z]`, `^`, `$`, `*`, `+`, `?`, `|` and `()`, and nothing else.

/// A regular expression that is ready to be used.
#[derive(Debug)]
pub(super) struct Regex {
    choices: Vec<Vec<Part>>,
    /// The number of `()`.
    groups: usize,
}

#[derive(Debug)]
struct Part {
    one: One,
    least: usize,
    most: usize,
}

#[derive(Debug)]
enum One {
    Letter(char),
    Any,
    Set {
        ranges: Vec<(char, char)>,
        is_not: bool,
    },
    Start,
    End,
    Group(usize, Vec<Vec<Part>>),
}

/// Where the whole text that is found starts and ends, then each group.
pub(super) type Places = Vec<Option<(usize, usize)>>;

/// Beyond this, a text is said to be different: `(a*)*b` can take forever.
const MOST_STEPS: usize = 3_000_000;

struct Search<'t> {
    text: &'t str,
    /// What `^` is. When a text is replaced several times, it is where the last one ends.
    from: usize,
    places: Places,
    steps: usize,
}

impl Regex {
    /// `None` when it is not valid.
    pub fn new(text: &str) -> Option<Self> {
        let letters: Vec<char> = text.chars().collect();
        let (mut at, mut groups) = (0, 0);
        let choices = choices(&letters, &mut at, &mut groups)?;
        (at == letters.len()).then_some(Self { choices, groups })
    }

    /// The first place in the text, from an offset.
    pub fn find(&self, text: &str, from: usize) -> Option<Places> {
        // `.*a` finds the same thing from anywhere: the first place is enough.
        let is_any = |parts: &Vec<Part>| {
            let first = parts.first();
            first.is_some_and(|one| {
                matches!(one.one, One::Any) && (one.least, one.most) == (0, usize::MAX)
            })
        };
        let most = if self.choices.iter().all(is_any) {
            1
        } else {
            usize::MAX
        };
        let starts = text[from..].char_indices().map(|(at, _)| from + at);
        let mut search = Search {
            text,
            from,
            places: vec![None; self.groups + 1],
            steps: 0,
        };
        for start in starts.chain([text.len()]).take(most) {
            let mut end = None;
            if search.choices(&self.choices, start, &mut |_, at| {
                end = Some(at);
                true
            }) {
                search.places[0] = end.map(|end| (start, end));
                return Some(search.places);
            }
        }
        None
    }

    /// Replaces all that is found. `\1` is the first group.
    pub fn replace(&self, text: &str, new: &str) -> String {
        let mut found = String::new();
        let mut from = 0;
        while let Some(places) = self.find(text, from) {
            let Some((start, end)) = places[0] else {
                break;
            };
            found += &text[from..start];
            let mut letters = new.chars();
            while let Some(letter) = letters.next() {
                let next = letter == '\\';
                match next.then(|| letters.next()).flatten() {
                    Some(number) if number.is_ascii_digit() => {
                        let number = number as usize - '0' as usize;
                        let place = places.get(number).copied().flatten();
                        found += place.map_or("", |(start, end)| &text[start..end]);
                    }
                    Some('n') => found.push('\n'),
                    Some(other) => found.push(other),
                    None => found.push(letter),
                }
            }
            if end == start {
                // Nothing was found there: go on after the next letter.
                let Some(letter) = text[start..].chars().next() else {
                    return found;
                };
                found.push(letter);
                from = start + letter.len_utf8();
            } else {
                from = end;
            }
        }
        found + &text[from..]
    }
}

fn choices(letters: &[char], at: &mut usize, groups: &mut usize) -> Option<Vec<Vec<Part>>> {
    let mut found = vec![Vec::new()];
    while let Some(&letter) = letters.get(*at) {
        *at += 1;
        let one = match letter {
            '|' => {
                found.push(Vec::new());
                continue;
            }
            ')' => {
                *at -= 1;
                break;
            }
            '(' => {
                *groups += 1;
                let number = *groups;
                let inside = choices(letters, at, groups)?;
                if letters.get(*at) != Some(&')') {
                    return None;
                }
                *at += 1;
                One::Group(number, inside)
            }
            '.' => One::Any,
            '^' => One::Start,
            '$' => One::End,
            '[' => set(letters, at)?,
            '\\' => {
                *at += 1;
                One::Letter(*letters.get(*at - 1)?)
            }
            '*' | '+' | '?' => return None,
            letter => One::Letter(letter),
        };
        let (least, most) = match letters.get(*at) {
            Some('*') => (0, usize::MAX),
            Some('+') => (1, usize::MAX),
            Some('?') => (0, 1),
            _ => (1, 1),
        };
        *at += usize::from((least, most) != (1, 1));
        let last = found.last_mut()?;
        last.push(Part { one, least, most });
    }
    Some(found)
}

fn set(letters: &[char], at: &mut usize) -> Option<One> {
    let is_not = letters.get(*at) == Some(&'^');
    *at += usize::from(is_not);
    let start = *at;
    let mut ranges = Vec::new();
    loop {
        let &letter = letters.get(*at)?;
        // A `]` at the start is a usual letter.
        if letter == ']' && *at > start {
            *at += 1;
            return Some(One::Set { ranges, is_not });
        }
        if letters.get(*at + 1) == Some(&'-') && letters.get(*at + 2).is_some_and(|one| *one != ']')
        {
            ranges.push((letter, letters[*at + 2]));
            *at += 3;
        } else {
            ranges.push((letter, letter));
            *at += 1;
        }
    }
}

impl Search<'_> {
    /// Calls `then` with the end of each way to find it, until it says that this one is right.
    fn choices(
        &mut self,
        choices: &[Vec<Part>],
        at: usize,
        then: &mut dyn FnMut(&mut Self, usize) -> bool,
    ) -> bool {
        choices.iter().any(|parts| self.parts(parts, at, 0, then))
    }

    fn parts(
        &mut self,
        parts: &[Part],
        at: usize,
        count: usize,
        then: &mut dyn FnMut(&mut Self, usize) -> bool,
    ) -> bool {
        self.steps += 1;
        if self.steps > MOST_STEPS {
            return false;
        }
        let Some((part, rest)) = parts.split_first() else {
            return then(self, at);
        };
        // A letter is the usual case: a line of 10 000 of them doesn't need as many calls.
        if !matches!(part.one, One::Group(..) | One::Start | One::End) {
            let mut ends = vec![at];
            let letters = self.text[at..].char_indices();
            let same = letters.take_while(|(_, letter)| part.one.is(*letter));
            ends.extend(
                same.take(part.most)
                    .map(|(start, letter)| at + start + letter.len_utf8()),
            );
            self.steps += ends.len() / 64;
            // In `.*define NAME`, most of the places are not followed by `define`.
            let next: String = rest.iter().map_while(Part::letter).collect();
            let ends = ends.into_iter().skip(part.least).rev();
            let text = self.text.as_bytes();
            let mut ends = ends.filter(|&end| text[end..].starts_with(next.as_bytes()));
            return ends.any(|end| self.parts(rest, end, 0, then));
        }
        // As many as possible first.
        if count < part.most {
            let is_found = match &part.one {
                One::Group(number, inside) => {
                    let before = self.places[*number];
                    let is_found = self.choices(inside, at, &mut |search, end| {
                        let known = search.places[*number].replace((at, end));
                        // Nothing more can be found after an empty one.
                        let is_found = (end > at || count < part.least)
                            && search.parts(parts, end, count + 1, then);
                        if !is_found {
                            search.places[*number] = known;
                        }
                        is_found
                    });
                    if !is_found {
                        self.places[*number] = before;
                    }
                    is_found
                }
                One::Start => at == self.from && self.parts(rest, at, 0, then),
                One::End => at == self.text.len() && self.parts(rest, at, 0, then),
                _ => false,
            };
            if is_found {
                return true;
            }
        }
        count >= part.least && self.parts(rest, at, 0, then)
    }
}

impl Part {
    /// The only letter that it can be.
    fn letter(&self) -> Option<char> {
        match self.one {
            One::Letter(letter) if (self.least, self.most) == (1, 1) => Some(letter),
            _ => None,
        }
    }
}

impl One {
    fn is(&self, letter: char) -> bool {
        match self {
            Self::Letter(known) => *known == letter,
            Self::Any => true,
            Self::Set { ranges, is_not } => {
                let mut ranges = ranges.iter();
                ranges.any(|(from, to)| (*from..=*to).contains(&letter)) != *is_not
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'t>(regex: &str, text: &'t str) -> Option<Vec<&'t str>> {
        let places = Regex::new(regex).unwrap().find(text, 0)?;
        let texts = places
            .iter()
            .map(|place| place.map_or("-", |(from, to)| &text[from..to]));
        Some(texts.collect())
    }

    #[test]
    fn finds() {
        assert_eq!(found("^-?[0-9]+$", "-12"), Some(vec!["-12"]));
        assert_eq!(found("^[0-9]+$", "12a"), None);
        assert_eq!(found("(a|b.)+c", "xabdc"), Some(vec!["abdc", "bd"]));
        assert_eq!(
            found("([a-z]*)\\.(c|h)$", "src/ab.h"),
            Some(vec!["ab.h", "ab", "h"])
        );
        assert_eq!(found("Clang|GNU", "AppleClang"), Some(vec!["Clang"]));
        assert_eq!(found("[]^-]+", "a-]^"), Some(vec!["-]^"]));
        assert_eq!(found("(x)?y", "y"), Some(vec!["y", "-"]));
        assert_eq!(found("(a*)*b", &"a".repeat(40)), None);
        let text = format!(
            "{}define A 12\n{}define B 3\n",
            "x\n".repeat(50_000),
            "y ".repeat(50_000)
        );
        let both = found(".*define A *([0-9]+).*define B *([0-9]+)", &text).unwrap();
        assert_eq!(both[1..], ["12", "3"]);
        assert_eq!(found(".*define C", &text), None);
        assert!(Regex::new("(a").is_none() && Regex::new("*").is_none());
    }

    #[test]
    fn replaces() {
        let replace = |regex, text, new| Regex::new(regex).unwrap().replace(text, new);
        assert_eq!(
            replace("([a-z]+)\\.c", "src/a.c b.c", "\\1.o"),
            "src/a.o b.o"
        );
        assert_eq!(replace("/", "a/b/", "_"), "a_b_");
        assert_eq!(replace("^include/", "include/a/include/", ""), "a/include/");
        assert_eq!(replace("^a", "aab a", "x"), "xxb a");
        assert_eq!(replace("x*", "ab", "-"), "-a-b-");
    }
}
