//! How the code of a project is written, from its `.clang-format`, or from one of its files.

use std::collections::BTreeSet;

/// Where the braces of blocks go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Braces {
    pub after_function: bool,
    pub after_control: bool,
    pub after_struct: bool,
    pub after_union: bool,
    pub after_enum: bool,
    pub after_extern: bool,
    pub after_case: bool,
    pub before_else: bool,
    pub before_while: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tabs {
    Never,
    /// For the indentation, and spaces to align.
    Indentation,
    Always,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointers {
    Left,
    Right,
    Middle,
}

/// When there is a space before a parenthesis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeforeParens {
    Never,
    Always,
    /// After `if`, `for`, and the macros that are like `for`.
    Control,
    /// Not after these macros.
    ControlExceptMacros,
}

/// The settings that are followed. A few others only say that some spaces must stay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    pub is_off: bool,
    /// A line that is not longer than this is not made longer than this. 0 when nothing says it.
    pub columns: usize,
    pub indent: usize,
    pub tab: usize,
    pub tabs: Tabs,
    pub continuation: usize,
    pub indents_case: bool,
    pub indents_labels: bool,
    pub indents_directives: bool,
    /// After an open parenthesis, the next lines start below what comes after it.
    pub aligns_after_open: bool,
    pub aligns_operands: bool,
    /// `None` when each file decides.
    pub pointers: Option<Pointers>,
    pub space_after_cast: bool,
    pub space_after_not: bool,
    pub space_before_assignment: bool,
    pub before_parens: BeforeParens,
    pub before_comments: usize,
    /// The comments at the end of the lines are below each other: they stay where they are.
    pub aligns_comments: bool,
    pub space_before_square: bool,
    /// `( a )` and `[ a ]`: these spaces stay as they are.
    pub keeps_inside: bool,
    /// `{1, 2}`, and not `{ 1, 2 }`.
    pub has_tight_lists: bool,
    pub space_before_case_colon: bool,
    pub bit_field: (bool, bool),
    pub braces: Braces,
    pub most_empty_lines: usize,
    pub keeps_first_empty_lines: bool,
    pub space_in_empty_block: bool,
    /// The names or the values of the lines that follow each other are aligned: the longer spaces stay.
    pub aligns_lines: bool,
    /// `for_each(a) {`
    pub loops: BTreeSet<String>,
    /// `if_error(a) {`
    pub conditions: BTreeSet<String>,
    pub breaks_before_ternary: bool,
    /// Several arguments on each line, and several parameters.
    pub packs_arguments: bool,
    pub packs_parameters: bool,
    /// All of them can go together on the line after the parenthesis.
    pub allows_all_arguments: bool,
    pub allows_all_parameters: bool,
    pub indents_function_names: bool,
    /// What can stay on one line.
    pub short: Short,
    /// What a break costs in each place.
    pub cost_of_assignment: usize,
    pub cost_of_first_parameter: usize,
    pub cost_of_first_shift: usize,
    pub cost_of_return_type: usize,
    /// For each character after the limit.
    pub cost_of_excess: usize,
    /// The values of the `#define`s that follow each other are below each other, even with an empty line or a comment between them.
    pub aligns_macros: bool,
    pub aligns_macros_across_lines: bool,
    pub aligns_macros_across_comments: bool,
    /// The `\` at the end of the lines of a macro are below each other: after the longest line, or at the limit.
    pub aligns_escapes: bool,
    pub escapes_at_the_end: bool,
    /// A comment that is too long goes on the next line.
    pub reflows_comments: bool,
    /// The starts of the comments that stay as they are: `SPDX-License-Identifier:`.
    pub kept_comments: Vec<String>,
    /// A text that is too long is cut in two.
    pub cuts_texts: bool,
    pub sorts_includes: bool,
    pub ignores_case: bool,
    /// The project has its own order for the `#include`s: this one isn't followed.
    pub has_categories: bool,
}

/// What can stay on one line, when it was there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Short {
    pub functions: bool,
    /// Only `{}`.
    pub empty_functions: bool,
    pub conditions: bool,
    pub loops: bool,
    pub cases: bool,
    pub blocks: bool,
    pub enums: bool,
}

/// One line of the file: a name and its value, and what is under it.
#[derive(Debug, Default)]
struct Entry<'t> {
    name: &'t str,
    value: &'t str,
    inside: Vec<(&'t str, &'t str)>,
    list: Vec<&'t str>,
}

/// The settings that are not followed, with the values that ask nothing more than what is done. They are the ones of `clang-format` 22
/// that change something in C.
const NOT_FOLLOWED: [(&str, &[&str]); 44] = [
    ("AlignArrayOfStructures", &["None"]),
    ("AlignConsecutiveShortCaseStatements", &["false"]),
    ("AllowBreakBeforeNoexceptSpecifier", &["Never"]),
    ("AllowShortCaseExpressionOnASingleLine", &["true"]),
    ("AllowShortCompoundRequirementOnASingleLine", &["true"]),
    ("AlwaysBreakAfterDefinitionReturnType", &["None"]),
    ("AlwaysBreakAfterReturnType", &["None", "Automatic"]),
    ("AlwaysBreakBeforeMultilineStrings", &["false"]),
    ("AttributeMacros", &["[]", "__capability"]),
    ("BreakAfterAttributes", &["Leave", "Never"]),
    ("BreakAfterReturnType", &["None", "Automatic"]),
    ("BreakAdjacentStringLiterals", &["true"]),
    ("BreakArrays", &["true"]),
    ("BreakBeforeBinaryOperators", &["None", "false"]),
    ("BreakBeforeInlineASMColon", &["OnlyMultiline"]),
    ("BreakBinaryOperations", &["Never"]),
    ("BreakFunctionDefinitionParameters", &["false"]),
    ("BracedInitializerIndentWidth", &["-1"]),
    ("ExperimentalAutoDetectBinPacking", &["false"]),
    ("IncludeBlocks", &["Preserve"]),
    ("IndentAccessModifiers", &["false"]),
    ("IndentCaseBlocks", &["false"]),
    (
        "IndentExternBlock",
        &["AfterExternBlock", "NoIndent", "false"],
    ),
    ("InsertBraces", &["false"]),
    ("InsertNewlineAtEOF", &["true", "false"]),
    ("InsertTrailingCommas", &["None"]),
    ("IntegerLiteralSeparator", &[]),
    ("KeepEmptyLines", &[]),
    ("KeepEmptyLinesAtEOF", &["false"]),
    ("LineEnding", &["DeriveLF", "LF"]),
    ("Macros", &["[]"]),
    ("MainIncludeChar", &["Quote"]),
    ("PPIndentWidth", &["-1"]),
    ("QualifierAlignment", &["Leave"]),
    ("RemoveBracesLLVM", &["false"]),
    ("RemoveParentheses", &["Leave"]),
    ("RemoveSemicolon", &["false"]),
    ("SeparateDefinitionBlocks", &["Leave"]),
    ("SkipMacroDefinitionBody", &["false"]),
    ("SpaceAroundPointerQualifiers", &["Default"]),
    ("SpacesInLineCommentPrefix", &[]),
    ("SpacesInParensOptions", &[]),
    ("StatementMacros", &["[]"]),
    ("TypenameMacros", &["[]"]),
];

/// Those that say nothing about C, or nothing about how the code is written.
const FOR_NOTHING: [&str; 53] = [
    "AccessModifierOffset",
    "AllowShortLambdasOnASingleLine",
    "AlwaysBreakTemplateDeclarations",
    "BreakAfterJavaFieldAnnotations",
    "BreakBeforeConceptDeclarations",
    "BreakBeforeInheritanceComma",
    "BreakBeforeTemplateCloser",
    "BreakConstructorInitializers",
    "BreakConstructorInitializersBeforeComma",
    "BreakInheritanceList",
    "BreakTemplateDeclarations",
    "CompactNamespaces",
    "ConstructorInitializerAllOnOneLineOrOnePerLine",
    "ConstructorInitializerIndentWidth",
    "DeriveLineEnding",
    "EmptyLineAfterAccessModifier",
    "EmptyLineBeforeAccessModifier",
    "EnumTrailingComma",
    "FixNamespaceComments",
    "IncludeIsMainRegex",
    "IncludeIsMainSourceRegex",
    "IndentExportBlock",
    "IndentRequires",
    "IndentRequiresClause",
    "JavaImportGroups",
    "JavaScriptQuotes",
    "JavaScriptWrapImports",
    "LambdaBodyIndentation",
    "Language",
    "MacroBlockBegin",
    "MacroBlockEnd",
    "NamespaceIndentation",
    "NamespaceMacros",
    "NumericLiteralCase",
    "ObjCBinPackProtocolList",
    "ObjCBlockIndentWidth",
    "ObjCBreakBeforeNestedBlockParam",
    "ObjCPropertyAttributeOrder",
    "ObjCSpaceAfterMethodDeclarationPrefix",
    "ObjCSpaceAfterProperty",
    "ObjCSpaceBeforeProtocolList",
    "OneLineFormatOffRegex",
    "PackConstructorInitializers",
    "PenaltyBreakScopeResolution",
    "PenaltyBreakTemplateDeclaration",
    "RawStringFormats",
    "ReferenceAlignment",
    "RemoveEmptyLinesInUnwrappedLines",
    "RequiresClausePosition",
    "RequiresExpressionIndentation",
    "ShortNamespaceLines",
    "SortJavaStaticImport",
    "SortUsingDeclarations",
];

/// The other ones that say nothing about C.
fn is_for_nothing(name: &str) -> bool {
    const OTHERS: [&str; 11] = [
        "SpaceAfterOperatorKeyword",
        "SpaceAfterTemplateKeyword",
        "SpaceBeforeCpp11BracedList",
        "SpaceBeforeCtorInitializerColon",
        "SpaceBeforeInheritanceColon",
        "SpaceBeforeRangeBasedForLoopColon",
        "SpaceInEmptyParentheses",
        "SpacesInAngles",
        "SpacesInContainerLiterals",
        "Standard",
        "WhitespaceSensitiveMacros",
    ];
    // What a break costs doesn't matter for a comment or a text: they are only cut when they are too long.
    FOR_NOTHING.contains(&name)
        || name.starts_with("Penalty")
        || matches!(name, "UseCRLF" | "SpaceBeforeJsonColon")
        || OTHERS.contains(&name)
        || name.starts_with("VerilogA")
        || name.starts_with("VerilogB")
}

impl Default for Style {
    /// LLVM, as `clang-format` does when nothing says it.
    fn default() -> Self {
        Self {
            is_off: false,
            columns: 80,
            indent: 2,
            tab: 8,
            tabs: Tabs::Never,
            continuation: 4,
            indents_case: false,
            indents_labels: true,
            indents_directives: false,
            aligns_after_open: true,
            aligns_operands: true,
            pointers: Some(Pointers::Right),
            space_after_cast: false,
            space_after_not: false,
            space_before_assignment: true,
            before_parens: BeforeParens::Control,
            before_comments: 1,
            aligns_comments: true,
            space_before_square: false,
            keeps_inside: false,
            has_tight_lists: true,
            space_before_case_colon: false,
            bit_field: (true, true),
            braces: Braces::default(),
            most_empty_lines: 1,
            keeps_first_empty_lines: true,
            space_in_empty_block: false,
            aligns_lines: false,
            loops: BTreeSet::from(["foreach", "Q_FOREACH", "BOOST_FOREACH"].map(str::to_owned)),
            conditions: BTreeSet::from(["KJ_IF_MAYBE".to_owned()]),
            breaks_before_ternary: true,
            packs_arguments: true,
            packs_parameters: true,
            allows_all_arguments: true,
            allows_all_parameters: true,
            indents_function_names: false,
            short: Short {
                functions: true,
                empty_functions: true,
                conditions: false,
                loops: false,
                cases: false,
                blocks: false,
                enums: true,
            },
            cost_of_assignment: 2,
            cost_of_first_parameter: 19,
            cost_of_first_shift: 120,
            cost_of_return_type: 60,
            cost_of_excess: 1_000_000,
            aligns_macros: false,
            aligns_macros_across_lines: false,
            aligns_macros_across_comments: false,
            aligns_escapes: false,
            escapes_at_the_end: false,
            reflows_comments: true,
            kept_comments: vec![" IWYU pragma:".to_owned()],
            cuts_texts: true,
            sorts_includes: false,
            ignores_case: false,
            has_categories: false,
        }
    }
}

impl Style {
    /// Another style that has a name. `None` when it isn't known.
    fn named(name: &str) -> Option<Self> {
        let base = Self::default();
        let found = match name.to_ascii_lowercase().as_str() {
            "llvm" => base,
            "google" | "chromium" => Self {
                aligns_escapes: true,
                pointers: match name.eq_ignore_ascii_case("google") {
                    true => None,
                    false => Some(Pointers::Left),
                },
                indents_case: true,
                before_comments: 2,
                keeps_first_empty_lines: false,
                short: Short {
                    conditions: true,
                    loops: true,
                    ..base.short
                },
                ..base
            },
            "mozilla" => Self {
                pointers: Some(Pointers::Left),
                indents_case: true,
                continuation: 2,
                has_tight_lists: false,
                braces: Braces::named("Mozilla"),
                ..base
            },
            "webkit" => Self {
                pointers: Some(Pointers::Left),
                indent: 4,
                has_tight_lists: false,
                aligns_after_open: false,
                aligns_operands: false,
                aligns_comments: false,
                space_in_empty_block: true,
                braces: Braces::named("WebKit"),
                ..base
            },
            "microsoft" => Self {
                indent: 4,
                tab: 4,
                braces: Braces {
                    after_function: true,
                    after_control: true,
                    after_struct: true,
                    after_enum: true,
                    after_extern: true,
                    before_else: true,
                    ..Braces::default()
                },
                ..base
            },
            // Its blocks are indented twice: only the rest is followed.
            "gnu" => Self {
                has_tight_lists: false,
                before_parens: BeforeParens::Always,
                braces: Braces::named("Allman"),
                ..base
            },
            _ => return None,
        };
        Some(found)
    }

    /// The one with this name: `LLVM`, `Google`... `None` when it isn't known.
    pub fn of_name(name: &str) -> Option<Self> {
        Self::named(name)
    }

    /// The indentation that a file already has, and LLVM for the rest.
    pub fn of_file(text: &[u8]) -> Self {
        let mut style = Self::default();
        let wide = Self::default().tab;
        // How much further the first line of each block is, and how many of them start with a tab.
        let mut steps = [0_usize; 17];
        let mut tabs = 0;
        // The column of the line that opens a block, just before.
        let mut open = None;
        let mut is_comment = false;
        for line in text.split(|byte| *byte == b'\n') {
            let code = line.trim_ascii();
            if is_comment {
                is_comment = !code.windows(2).any(|two| two == b"*/");
                continue;
            }
            if code.is_empty() || code.starts_with(b"#") || code.starts_with(b"//") {
                continue;
            }
            if code.starts_with(b"/*") {
                is_comment = !code.windows(2).any(|two| two == b"*/");
                continue;
            }
            let spaces = &line[..line.len() - line.trim_ascii_start().len()];
            let column = super::pieces::column_after(spaces, 0, wide);
            let step = open.and_then(|open| column.checked_sub(open));
            if let Some(count) = step
                .filter(|step| *step > 0)
                .and_then(|step| steps.get_mut(step))
            {
                *count += 1;
                tabs += usize::from(spaces.starts_with(b"\t"));
            }
            open = code.ends_with(b"{").then_some(column);
        }
        let all: usize = steps.iter().sum();
        // With as many of each, the smallest one.
        let usual = steps
            .iter()
            .enumerate()
            .rev()
            .max_by_key(|(_, count)| **count);
        let Some((step, _)) = usual.filter(|_| all > 0) else {
            return style;
        };
        style.indent = step;
        if tabs * 2 > all {
            // With a step of 4, a line starts with spaces, then the next one with a tab.
            style.tabs = if step == wide {
                Tabs::Indentation
            } else {
                Tabs::Always
            };
        }
        style
    }

    /// From the text of a `.clang-format`. The settings that matter and that are not followed are given apart.
    pub fn read(text: &str) -> (Self, Vec<String>) {
        let mut all = entries(text);
        // The base is there first, wherever it is written.
        all.sort_by_key(|one| one.name != "BasedOnStyle");
        let mut style = Self::default();
        let mut unknown = Vec::new();
        for one in &all {
            if one.name == "BasedOnStyle" {
                match Self::named(one.value) {
                    Some(base) => style = base,
                    None => unknown.push(format!("{}: {}", one.name, one.value)),
                }
            } else if one.name == "ColumnLimit" {
                style.columns = one.value.parse().unwrap_or(style.columns);
            } else if !style.set(one) && !is_for_nothing(one.name) {
                let known = NOT_FOLLOWED.iter().find(|(name, _)| *name == one.name);
                let is_empty = one.value.is_empty() && one.list.is_empty() && one.inside.is_empty();
                // `Minimum: 1`, `Enabled: false`
                let is_off = |(name, value): &(&str, &str)| {
                    is_no(value) || *value == "-1" || (*name, *value) == ("Minimum", "1")
                };
                let is_usual = known.is_some_and(|(_, usual)| {
                    is_empty
                        || !one.inside.is_empty() && one.inside.iter().all(is_off)
                        || usual.contains(&one.value)
                        || !one.list.is_empty() && one.list.iter().all(|one| usual.contains(one))
                });
                if !is_usual {
                    unknown.push(one.name.to_owned());
                }
            }
        }
        if style.sorts_includes && style.has_categories {
            unknown.push("IncludeCategories".to_owned());
            style.sorts_includes = false;
        }
        (style, unknown)
    }

    /// `false` when nothing follows this setting.
    fn set(&mut self, one: &Entry) -> bool {
        let is_yes = one.value.eq_ignore_ascii_case("true");
        let number = |known: usize| one.value.parse().unwrap_or(known);
        match one.name {
            "DisableFormat" => self.is_off = is_yes,
            "IndentWidth" => self.indent = number(self.indent),
            "TabWidth" => self.tab = number(self.tab).max(1),
            "UseTab" => {
                self.tabs = match one.value {
                    "Never" | "false" => Tabs::Never,
                    "Always" | "true" | "ForContinuationAndIndentation" => Tabs::Always,
                    _ => Tabs::Indentation,
                }
            }
            "ContinuationIndentWidth" => self.continuation = number(self.continuation),
            "BreakBeforeTernaryOperators" => self.breaks_before_ternary = is_yes,
            "BinPackArguments" => self.packs_arguments = is_yes,
            "BinPackParameters" => {
                self.packs_parameters =
                    !matches!(one.value, "false" | "OnePerLine" | "AlwaysOnePerLine")
            }
            "AllowAllArgumentsOnNextLine" => self.allows_all_arguments = is_yes,
            "AllowAllParametersOfDeclarationOnNextLine" => self.allows_all_parameters = is_yes,
            "IndentWrappedFunctionNames" => self.indents_function_names = is_yes,
            "AllowShortFunctionsOnASingleLine" => {
                self.short.functions = matches!(one.value, "All" | "true");
                self.short.empty_functions = !matches!(one.value, "None" | "false");
            }
            "AllowShortIfStatementsOnASingleLine" => {
                self.short.conditions = !matches!(one.value, "Never" | "false")
            }
            "AllowShortLoopsOnASingleLine" => self.short.loops = is_yes,
            "AllowShortCaseLabelsOnASingleLine" => self.short.cases = is_yes,
            "AllowShortBlocksOnASingleLine" => {
                self.short.blocks = matches!(one.value, "Always" | "true")
            }
            "AllowShortEnumsOnASingleLine" => self.short.enums = is_yes,
            "PenaltyBreakAssignment" => self.cost_of_assignment = number(self.cost_of_assignment),
            "PenaltyBreakBeforeFirstCallParameter" => {
                self.cost_of_first_parameter = number(self.cost_of_first_parameter);
            }
            "PenaltyBreakFirstLessLess" => {
                self.cost_of_first_shift = number(self.cost_of_first_shift)
            }
            "PenaltyReturnTypeOnItsOwnLine" => {
                self.cost_of_return_type = number(self.cost_of_return_type)
            }
            "PenaltyExcessCharacter" => self.cost_of_excess = number(self.cost_of_excess),
            "IndentCaseLabels" => self.indents_case = is_yes,
            "IndentGotoLabels" => self.indents_labels = is_yes,
            "IndentPPDirectives" => {
                self.indents_directives = !matches!(one.value, "None" | "false")
            }
            "AlignAfterOpenBracket" => {
                self.aligns_after_open = matches!(one.value, "Align" | "true");
            }
            "AlignOperands" => self.aligns_operands = !is_no(one.value) && one.value != "DontAlign",
            "PointerAlignment" => {
                let pointers = match one.value {
                    "Left" => Pointers::Left,
                    "Middle" => Pointers::Middle,
                    _ => Pointers::Right,
                };
                // Before or after this one.
                self.pointers = Some(pointers);
            }
            "DerivePointerAlignment" => {
                if is_yes {
                    self.pointers = None;
                }
            }
            "SpaceAfterCStyleCast" => self.space_after_cast = is_yes,
            "SpaceAfterLogicalNot" => self.space_after_not = is_yes,
            "SpaceBeforeAssignmentOperators" => self.space_before_assignment = is_yes,
            "SpaceBeforeParens" => {
                self.before_parens = match one.value {
                    "Never" => BeforeParens::Never,
                    "Always" | "NonEmptyParentheses" => BeforeParens::Always,
                    "ControlStatementsExceptForEachMacros"
                    | "ControlStatementsExceptControlMacros" => BeforeParens::ControlExceptMacros,
                    _ => BeforeParens::Control,
                }
            }
            "SpacesBeforeTrailingComments" => self.before_comments = number(self.before_comments),
            "AlignTrailingComments" => {
                let mut inside = one.inside.iter();
                let kind = inside
                    .find(|(name, _)| *name == "Kind")
                    .map(|(_, kind)| *kind);
                self.aligns_comments = !matches!(kind.unwrap_or(one.value), "false" | "Never");
            }
            "SpaceBeforeSquareBrackets" => self.space_before_square = is_yes,
            "SpacesInParentheses"
            | "SpacesInSquareBrackets"
            | "SpacesInCStyleCastParentheses"
            | "SpacesInConditionalStatement" => self.keeps_inside |= is_yes,
            "SpacesInParens" => self.keeps_inside |= one.value != "Never",
            "Cpp11BracedListStyle" => self.has_tight_lists = is_yes,
            "SpaceBeforeCaseColon" => self.space_before_case_colon = is_yes,
            "BitFieldColonSpacing" => {
                self.bit_field = match one.value {
                    "None" => (false, false),
                    "Before" => (true, false),
                    "After" => (false, true),
                    _ => (true, true),
                }
            }
            "BreakBeforeBraces" => {
                if one.value != "Custom" {
                    self.braces = Braces::named(one.value);
                }
            }
            "BraceWrapping" => {
                for (name, value) in &one.inside {
                    let is_yes = !matches!(*value, "false" | "Never");
                    let place = match *name {
                        "AfterFunction" => &mut self.braces.after_function,
                        // `MultiLine` is only for a condition on several lines.
                        "AfterControlStatement" => {
                            self.braces.after_control = matches!(*value, "true" | "Always");
                            continue;
                        }
                        "AfterStruct" => &mut self.braces.after_struct,
                        "AfterUnion" => &mut self.braces.after_union,
                        "AfterEnum" => &mut self.braces.after_enum,
                        "AfterExternBlock" => &mut self.braces.after_extern,
                        "AfterCaseLabel" => &mut self.braces.after_case,
                        "BeforeElse" => &mut self.braces.before_else,
                        "BeforeWhile" => &mut self.braces.before_while,
                        _ => continue,
                    };
                    *place = is_yes;
                }
            }
            "MaxEmptyLinesToKeep" => self.most_empty_lines = number(self.most_empty_lines),
            "KeepEmptyLinesAtTheStartOfBlocks" => self.keeps_first_empty_lines = is_yes,
            "SpaceInEmptyBlock" => self.space_in_empty_block = is_yes,
            "AlignConsecutiveAssignments"
            | "AlignConsecutiveDeclarations"
            | "AlignConsecutiveBitFields" => {
                let mut inside = one.inside.iter();
                let is_on = inside.any(|one| *one == ("Enabled", "true"));
                self.aligns_lines |= is_on || !is_no(one.value) && !one.value.is_empty();
            }
            "AlignConsecutiveMacros" => {
                let has = |name: &str| one.inside.contains(&(name, "true"));
                self.aligns_macros = has("Enabled") || !is_no(one.value) && !one.value.is_empty();
                self.aligns_macros_across_lines =
                    has("AcrossEmptyLines") || one.value.starts_with("AcrossEmptyLines");
                self.aligns_macros_across_comments =
                    has("AcrossComments") || one.value.ends_with("Comments");
            }
            "AlignEscapedNewlines" | "AlignEscapedNewlinesLeft" => {
                self.aligns_escapes = !matches!(one.value, "DontAlign");
                self.escapes_at_the_end = matches!(one.value, "Right" | "false");
            }
            "ReflowComments" => self.reflows_comments = matches!(one.value, "true" | "Always"),
            "CommentPragmas" => {
                // The start of a comment, most of the time.
                self.kept_comments = vec![one.value.trim_start_matches('^').to_owned()];
            }
            "BreakStringLiterals" => self.cuts_texts = is_yes,
            "SortIncludes" => {
                let has = |name: &str| one.inside.contains(&(name, "true"));
                self.sorts_includes = has("Enabled") || !is_no(one.value) && !one.value.is_empty();
                self.ignores_case = has("IgnoreCase") || one.value == "CaseInsensitive";
            }
            "IncludeCategories" => {
                // Only the ones of LLVM are followed.
                let text: Vec<&str> = one
                    .list
                    .iter()
                    .chain(one.inside.iter().map(|(_, value)| value))
                    .copied()
                    .collect();
                self.has_categories = !text.join(" ").contains("llvm") && !text.is_empty();
            }
            "ForEachMacros" => self
                .loops
                .extend(one.list.iter().map(|&name| name.to_owned())),
            "IfMacros" => self
                .conditions
                .extend(one.list.iter().map(|&name| name.to_owned())),
            _ => return false,
        }
        true
    }
}

impl Braces {
    /// `Allman`, `Linux`... The ones of LLVM for any other name.
    pub fn named(name: &str) -> Self {
        let function = Self {
            after_function: true,
            ..Self::default()
        };
        match name {
            "Linux" | "WebKit" => function,
            "Stroustrup" => Self {
                before_else: true,
                ..function
            },
            "Mozilla" => Self {
                after_struct: true,
                after_union: true,
                after_enum: true,
                after_extern: true,
                ..function
            },
            "Allman" | "Whitesmiths" | "GNU" => Self {
                after_function: true,
                after_control: true,
                after_struct: true,
                after_union: true,
                after_enum: true,
                after_extern: true,
                after_case: true,
                before_else: true,
                before_while: name == "GNU",
            },
            _ => Self::default(),
        }
    }
}

fn is_no(value: &str) -> bool {
    matches!(value, "false" | "Never" | "None" | "Leave" | "No" | "0")
}

/// The part of YAML that these files use. Only what is for C is read, when there are several languages.
fn entries(text: &str) -> Vec<Entry<'_>> {
    let mut parts: Vec<Vec<Entry>> = vec![Vec::new()];
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or_default();
        let line = if line.starts_with('#') {
            ""
        } else {
            line.trim_end()
        };
        if line == "---" || line == "..." {
            parts.push(Vec::new());
            continue;
        }
        let Some(part) = parts.last_mut() else {
            continue;
        };
        let inside = line.trim_start();
        if let Some(value) = inside.strip_prefix("- ") {
            if let Some(last) = part.last_mut() {
                last.list.push(unquoted(value));
            }
            continue;
        }
        let Some((name, value)) = inside.split_once(':') else {
            continue;
        };
        let (name, value) = (name.trim(), unquoted(value.trim()));
        if inside.len() < line.len() {
            if let Some(last) = part.last_mut() {
                last.inside.push((name, value));
            }
            continue;
        }
        let list = value
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'));
        let list = list.into_iter().flat_map(|list| list.split(','));
        part.push(Entry {
            name,
            value,
            list: list.map(unquoted).filter(|one| !one.is_empty()).collect(),
            inside: Vec::new(),
        });
    }
    parts.retain(|part| !part.is_empty());
    let language = |part: &[Entry]| {
        let mut part = part.iter();
        part.find(|one| one.name == "Language")
            .map(|one| one.value.to_owned())
    };
    // `C` is for newer versions. A part without a language is for all of them.
    let is_for = |part: &Vec<Entry>, name: &str| language(part).as_deref() == Some(name);
    let own = parts.iter().position(|part| is_for(part, "C"));
    let own = own.or_else(|| parts.iter().position(|part| is_for(part, "Cpp")));
    let mut found = Vec::new();
    let mut number = 0;
    parts.retain_mut(|part| {
        if language(part).is_none() || Some(number) == own {
            found.append(part);
        }
        number += 1;
        false
    });
    found
}

fn unquoted(text: &str) -> &str {
    text.trim().trim_matches(['\'', '"'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux() {
        let text = "# SPDX\n---\nBraceWrapping:\n  AfterFunction: true\n  AfterEnum: false\nBreakBeforeBraces: Custom\nColumnLimit: 80\nForEachMacros:\n  - 'list_for_each'\n  - \"hash_for\"\nIndentWidth: 8\nUseTab: Always\nSortIncludes: false\n#IndentCaseLabels: true\nIndentGotoLabels: false\nSpaceBeforeParens: ControlStatementsExceptForEachMacros\n...\n";
        let (style, unknown) = Style::read(text);
        assert!(style.braces.after_function && !style.braces.after_enum);
        assert_eq!(
            (style.indent, style.tabs, style.indents_case),
            (8, Tabs::Always, false)
        );
        assert!(style.loops.contains("list_for_each") && style.loops.contains("hash_for"));
        assert_eq!(style.before_parens, BeforeParens::ControlExceptMacros);
        assert_eq!(unknown, [""; 0]);
    }

    #[test]
    fn of_a_file() {
        let found = |text: &str| {
            let style = Style::of_file(text.as_bytes());
            (style.indent, style.tabs)
        };
        assert_eq!(found(""), (2, Tabs::Never));
        assert_eq!(found("int a;\n    int b;\n"), (2, Tabs::Never));
        let four =
            "/* {\n * a\n */\nint f(int a,\n      int b) {\n    if (a) {\n        b();\n    }\n}\n";
        assert_eq!(found(four), (4, Tabs::Never));
        assert_eq!(
            found("void f(void)\r\n{\r\n   a();\r\n}\r\n"),
            (3, Tabs::Never)
        );
        assert_eq!(
            found("void f(void)\n{\n\tif (a) {\n\t\tb();\n\t}\n}\n"),
            (8, Tabs::Indentation)
        );
        // One line that isn't as the others.
        let most =
            "struct a {\n  int b;\n};\nstruct c {\n    int d;\n};\nstruct e {\n    int f;\n};\n";
        assert_eq!(found(most), (4, Tabs::Never));
    }

    #[test]
    fn several_parts() {
        let text = "BasedOnStyle: Google\n---\nLanguage: JavaScript\nIndentWidth: 7\n---\nLanguage: Cpp\nIndentWidth: 4\nIfMacros: [IF_A, 'IF_B']\n";
        let (style, _) = Style::read(text);
        assert_eq!(
            (style.indent, style.before_comments, style.pointers),
            (4, 2, None)
        );
        assert!(style.conditions.contains("IF_B"));
        let (_, unknown) = Style::read("BasedOnStyle: mine\n");
        assert_eq!(unknown, ["BasedOnStyle: mine"]);
    }
}
