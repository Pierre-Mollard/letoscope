//! How the code is formatted, from the `[format]` part of `letoscope.toml`.

use c_queries::style::{BeforeParens, Braces, Pointers, Short, Style, Tabs};
use serde::de::Error;
use serde::{Deserialize, Deserializer};

/// What isn't written comes from `style`, or else from LLVM.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Format {
    pub on_save: bool,
    style: Option<Base>,
    #[serde(deserialize_with = "number::<_, 1, 32>")]
    indent: Option<usize>,
    tabs: Option<TabsAre>,
    #[serde(deserialize_with = "number::<_, 1, 32>")]
    tab_width: Option<usize>,
    #[serde(deserialize_with = "number::<_, 0, 32>")]
    continuation: Option<usize>,
    #[serde(deserialize_with = "number::<_, 0, 1000>")]
    line_length: Option<usize>,
    braces: Option<BracesAre>,
    indent_case: Option<bool>,
    indent_labels: Option<bool>,
    indent_directives: Option<bool>,
    pointer: Option<Pointer>,
    align_arguments: Option<bool>,
    align_macros: Option<bool>,
    one_line: Option<Vec<OneLine>>,
    #[serde(deserialize_with = "number::<_, 0, 100>")]
    empty_lines: Option<usize>,
    space_after_cast: Option<bool>,
    space_before_parens: Option<Parens>,
    #[serde(deserialize_with = "number::<_, 0, 32>")]
    space_before_comment: Option<usize>,
    cut_comments: Option<bool>,
    cut_texts: Option<bool>,
    sort_includes: Option<bool>,
    loop_macros: Option<Vec<String>>,
    condition_macros: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
enum Base {
    #[serde(rename = "LLVM")]
    Llvm,
    Google,
    Chromium,
    Mozilla,
    WebKit,
    Microsoft,
    #[serde(rename = "GNU")]
    Gnu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum TabsAre {
    Never,
    Indent,
    Always,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum BracesAre {
    SameLine,
    NextLine,
    NextLineFunctions,
}

/// What the `*` is beside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Pointer {
    Name,
    Type,
    Middle,
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Parens {
    Control,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum OneLine {
    Functions,
    EmptyFunctions,
    Conditions,
    Loops,
    Cases,
    Blocks,
    Enums,
}

fn number<'de, D: Deserializer<'de>, const LEAST: usize, const MOST: usize>(
    given: D,
) -> Result<Option<usize>, D::Error> {
    let found = usize::try_from(i64::deserialize(given)?).ok();
    let found = found.filter(|number| (LEAST..=MOST).contains(number));
    let error = || D::Error::custom(format!("a number from {LEAST} to {MOST} is expected"));
    found.ok_or_else(error).map(Some)
}

/// Changes a setting only when it is written.
fn set<T>(place: &mut T, given: Option<T>) {
    if let Some(given) = given {
        *place = given;
    }
}

impl Format {
    /// `None` when nothing is said of the style.
    pub fn style(&self) -> Option<Style> {
        let silent = Self {
            on_save: self.on_save,
            ..Self::default()
        };
        if *self == silent {
            return None;
        }
        let mut style = self.style.map_or_else(Style::default, Base::style);
        set(&mut style.indent, self.indent);
        set(&mut style.tabs, self.tabs.map(TabsAre::style));
        set(&mut style.tab, self.tab_width);
        set(&mut style.continuation, self.continuation);
        set(&mut style.columns, self.line_length);
        set(&mut style.braces, self.braces.map(BracesAre::style));
        set(&mut style.indents_case, self.indent_case);
        set(&mut style.indents_labels, self.indent_labels);
        set(&mut style.indents_directives, self.indent_directives);
        set(&mut style.pointers, self.pointer.map(Pointer::style));
        set(&mut style.aligns_after_open, self.align_arguments);
        set(&mut style.aligns_macros, self.align_macros);
        set(&mut style.short, self.one_line.as_deref().map(short));
        set(&mut style.most_empty_lines, self.empty_lines);
        set(&mut style.space_after_cast, self.space_after_cast);
        let parens = self.space_before_parens.map(Parens::style);
        set(&mut style.before_parens, parens);
        set(&mut style.before_comments, self.space_before_comment);
        set(&mut style.reflows_comments, self.cut_comments);
        set(&mut style.cuts_texts, self.cut_texts);
        set(&mut style.sorts_includes, self.sort_includes);
        style
            .loops
            .extend(self.loop_macros.iter().flatten().cloned());
        let conditions = self.condition_macros.iter().flatten().cloned();
        style.conditions.extend(conditions);
        Some(style)
    }
}

impl Base {
    fn style(self) -> Style {
        let name = match self {
            Self::Llvm => "LLVM",
            Self::Google => "Google",
            Self::Chromium => "Chromium",
            Self::Mozilla => "Mozilla",
            Self::WebKit => "WebKit",
            Self::Microsoft => "Microsoft",
            Self::Gnu => "GNU",
        };
        Style::of_name(name).unwrap_or_default()
    }
}

impl TabsAre {
    fn style(self) -> Tabs {
        match self {
            Self::Never => Tabs::Never,
            Self::Indent => Tabs::Indentation,
            Self::Always => Tabs::Always,
        }
    }
}

impl BracesAre {
    fn style(self) -> Braces {
        match self {
            Self::SameLine => Braces::default(),
            Self::NextLine => Braces::named("Allman"),
            Self::NextLineFunctions => Braces::named("Linux"),
        }
    }
}

impl Pointer {
    fn style(self) -> Option<Pointers> {
        match self {
            Self::Name => Some(Pointers::Right),
            Self::Type => Some(Pointers::Left),
            Self::Middle => Some(Pointers::Middle),
            Self::File => None,
        }
    }
}

impl Parens {
    fn style(self) -> BeforeParens {
        match self {
            Self::Control => BeforeParens::Control,
            Self::Always => BeforeParens::Always,
            Self::Never => BeforeParens::Never,
        }
    }
}

fn short(list: &[OneLine]) -> Short {
    let has = |one| list.contains(&one);
    Short {
        functions: has(OneLine::Functions),
        empty_functions: has(OneLine::Functions) || has(OneLine::EmptyFunctions),
        conditions: has(OneLine::Conditions),
        loops: has(OneLine::Loops),
        cases: has(OneLine::Cases),
        blocks: has(OneLine::Blocks),
        enums: has(OneLine::Enums),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(text: &str) -> Option<Style> {
        toml::from_str::<Format>(text).unwrap().style()
    }

    #[test]
    fn what_is_written() {
        assert_eq!(style(""), None);
        assert_eq!(style("on_save = true"), None);
        assert_eq!(style("style = \"LLVM\""), Some(Style::default()));
        // The defaults of the specification.
        let all = "indent = 2\ntabs = \"never\"\ntab_width = 8\ncontinuation = 4\nline_length = 80\nbraces = \"same-line\"\n\
                   indent_case = false\nindent_labels = true\nindent_directives = false\npointer = \"name\"\nalign_arguments = true\n\
                   align_macros = false\none_line = [\"functions\", \"empty-functions\", \"enums\"]\nempty_lines = 1\n\
                   space_after_cast = false\nspace_before_parens = \"control\"\nspace_before_comment = 1\ncut_comments = true\n\
                   cut_texts = true\nsort_includes = false\nloop_macros = []\ncondition_macros = []\n";
        assert_eq!(style(all), Some(Style::default()));
        let own = style(
            "style = \"WebKit\"\nindent = 3\nbraces = \"next-line\"\nloop_macros = [\"each\"]\n",
        );
        let own = own.unwrap();
        assert_eq!((own.indent, own.pointers), (3, Some(Pointers::Left)));
        assert!(own.braces.after_control && own.braces.before_else && !own.aligns_after_open);
        assert!(own.loops.contains("each") && own.loops.contains("foreach"));
    }

    #[test]
    fn every_base_is_known() {
        for name in [
            "LLVM",
            "Google",
            "Chromium",
            "Mozilla",
            "WebKit",
            "Microsoft",
            "GNU",
        ] {
            assert_eq!(style(&format!("style = \"{name}\"")), Style::of_name(name));
        }
    }
}
