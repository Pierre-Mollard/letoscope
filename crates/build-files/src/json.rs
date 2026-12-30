//! Reads JSON, for `compile_commands.json` and `CMakePresets.json`.

/// A number and `null` are not kept: nothing needs them.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Json {
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
    Bool(bool),
    Other,
}

/// Deeper than this, it isn't a list of commands.
const DEEPEST: usize = 64;

struct Reader<'t> {
    text: &'t str,
    at: usize,
}

impl Json {
    pub fn read(text: &str) -> Option<Self> {
        let mut reader = Reader { text, at: 0 };
        let found = reader.value(DEEPEST)?;
        reader.next();
        (reader.at == text.len()).then_some(found)
    }

    pub fn get(&self, name: &str) -> Option<&Self> {
        let Self::Object(all) = self else {
            return None;
        };
        let mut all = all.iter();
        all.find(|(known, _)| known == name).map(|(_, value)| value)
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

impl Reader<'_> {
    /// The next byte that isn't a space, still to be read.
    fn next(&mut self) -> Option<u8> {
        let rest = &self.text.as_bytes()[self.at..];
        let spaces = rest.iter().take_while(|byte| byte.is_ascii_whitespace());
        self.at += spaces.count();
        self.text.as_bytes().get(self.at).copied()
    }

    fn is_next(&mut self, byte: u8) -> bool {
        let is_there = self.next() == Some(byte);
        self.at += usize::from(is_there);
        is_there
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        let depth = depth.checked_sub(1)?;
        match self.next()? {
            b'"' => Some(Json::Text(self.string()?)),
            b'[' => {
                self.at += 1;
                let mut list = Vec::new();
                while !self.is_next(b']') {
                    if !list.is_empty() && !self.is_next(b',') {
                        return None;
                    }
                    list.push(self.value(depth)?);
                }
                Some(Json::List(list))
            }
            b'{' => {
                self.at += 1;
                let mut all = Vec::new();
                while !self.is_next(b'}') {
                    if !all.is_empty() && !self.is_next(b',') {
                        return None;
                    }
                    self.next().filter(|byte| *byte == b'"')?;
                    let name = self.string()?;
                    if !self.is_next(b':') {
                        return None;
                    }
                    all.push((name, self.value(depth)?));
                }
                Some(Json::Object(all))
            }
            _ => {
                let rest = &self.text.as_bytes()[self.at..];
                let is_inside =
                    |byte: &&u8| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.');
                let count = rest.iter().take_while(is_inside).count();
                self.at += count;
                match &rest[..count] {
                    b"" => None,
                    b"true" => Some(Json::Bool(true)),
                    b"false" => Some(Json::Bool(false)),
                    _ => Some(Json::Other),
                }
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        self.at += 1;
        let mut found = String::new();
        loop {
            let rest = &self.text[self.at..];
            let end = rest.find(['"', '\\'])?;
            found += &rest[..end];
            self.at += end + 1;
            if rest.as_bytes()[end] == b'"' {
                return Some(found);
            }
            let letter = *self.text.as_bytes().get(self.at)?;
            self.at += 1;
            found.push(match letter {
                b'n' => '\n',
                b't' => '\t',
                b'r' => '\r',
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'u' => {
                    let digits = self.text.get(self.at..self.at + 4)?;
                    self.at += 4;
                    // Half of a pair: no path of a project has one.
                    char::from_u32(u32::from_str_radix(digits, 16).ok()?).unwrap_or('\u{fffd}')
                }
                b'"' | b'\\' | b'/' => char::from(letter),
                _ => return None,
            });
        }
    }
}
