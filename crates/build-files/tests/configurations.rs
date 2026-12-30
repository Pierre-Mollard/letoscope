//! The configurations that a project lists itself, and what each one gives.

mod common;

use build_files::{Condition, OneBuild, Unknown, configurations};
use common::Files;

fn text(files: Files, path: &str) -> Option<String> {
    let mut files = files.iter();
    let found = files.find(|(known, _)| *known == path)?;
    Some(found.1.to_owned())
}

fn listed(files: Files) -> Vec<String> {
    configurations(files.iter().map(|(path, _)| *path), &|path| {
        text(files, path)
    })
}

fn chosen(files: Files, name: &str) -> OneBuild {
    let paths = files.iter().map(|(path, _)| *path);
    OneBuild::configured(paths, &|path| text(files, path), name).unwrap()
}

/// `A=y B=2 C=?`: the options that are on, and those that nobody knows.
fn values(files: Files, name: &str) -> String {
    let build = chosen(files, name);
    let on = build
        .written()
        .map(|(name, value)| format!("{name}={value}"));
    let unclear = build.unclear().map(|name| format!("{name}=?"));
    let all = on.chain(unclear);
    let mut all: Vec<String> = all.map(|one| one.replace("CONFIG_", "")).collect();
    all.sort();
    all.join(" ")
}

/// With one `defconfig`.
fn of(kconfig: &str, given: &str) -> String {
    let files = [("Kconfig", kconfig), ("configs/a_defconfig", given)];
    values(&files, "configs/a_defconfig")
}

#[test]
fn which_ones() {
    let files = [
        ("Kconfig", ""),
        ("arch/arm/configs/a_defconfig", ""),
        ("boards/b/configs/nsh/defconfig", ""),
        // Only a part of a configuration.
        ("boards/b/b_defconfig", ""),
        ("CMakeLists.txt", ""),
        (
            "CMakePresets.json",
            r#"{ "configurePresets": [{ "name": "base", "hidden": true }, { "name": "release" }] }"#,
        ),
        (
            "doc/CMakePresets.json",
            r#"{ "configurePresets": [{ "name": "x" }] }"#,
        ),
    ];
    let expected = [
        "CMakePresets.json:release",
        "arch/arm/configs/a_defconfig",
        "boards/b/configs/nsh/defconfig",
    ];
    assert_eq!(listed(&files), expected);
    assert!(listed(&[("configs/a_defconfig", "")]).is_empty());
}

#[test]
fn usual_values() {
    let kconfig = "config A\n\tbool \"a\"\n\tdefault y\nconfig B\n\tbool \"b\"\n\tdepends on A\n\tselect C\nconfig C\n\tbool\n\
        config N\n\tint \"n\"\n\tdefault 3 if C\n\tdefault 2\n\trange 0 4\nconfig S\n\tstring\n\tdefault \"x\" if B\n";
    assert_eq!(of(kconfig, ""), "A=y N=2");
    assert_eq!(of(kconfig, "CONFIG_B=y\n"), "A=y B=y C=y N=3 S=\"x\"");
    // What isn't possible isn't taken.
    assert_eq!(of(kconfig, "CONFIG_B=y\n# CONFIG_A is not set\n"), "N=2");
    assert_eq!(of(kconfig, "CONFIG_C=y\nCONFIG_OLD=y\n"), "A=y N=2");
    assert_eq!(of(kconfig, "CONFIG_N=9\n"), "A=y N=4");
}

#[test]
fn modules() {
    let kconfig = "config MODULES\n\tbool \"modules\"\n\tmodules\nconfig A\n\ttristate \"a\"\n\tselect B\nconfig B\n\ttristate\n\
        config C\n\ttristate \"c\"\n\tdepends on A\n\tdefault y\nconfig D\n\tbool \"d\"\n\tdepends on A\n\tdefault y\n";
    assert_eq!(
        of(kconfig, "CONFIG_MODULES=y\nCONFIG_A=m\n"),
        "A=m B=m C=m D=y MODULES=y"
    );
    assert_eq!(of(kconfig, "CONFIG_A=m\n"), "A=y B=y C=y D=y");
}

#[test]
fn choices() {
    let choice = |more: &str| {
        format!(
            "config E\n\tbool \"e\"\nchoice\n\tprompt \"one\"{more}\n\tdefault B\nconfig A\n\tbool \"a\"\nconfig B\n\tbool \"b\"\nendchoice\n"
        )
    };
    assert_eq!(of(&choice(""), ""), "B=y");
    assert_eq!(of(&choice(""), "CONFIG_A=y\n"), "A=y");
    // The last one counts.
    assert_eq!(of(&choice(""), "CONFIG_A=y\nCONFIG_B=y\n"), "B=y");
    assert_eq!(of(&choice("\n\toptional"), ""), "");
    assert_eq!(of(&choice("\n\toptional"), "CONFIG_A=y\n"), "A=y");
    // Nobody asks the question.
    assert_eq!(of(&choice(" if E"), ""), "");
    assert_eq!(of(&choice(" if E"), "CONFIG_E=y\n"), "B=y E=y");
}

/// What the compiler says is not known, nor what depends on it. The rest is.
#[test]
fn not_known() {
    let kconfig = "config HAS\n\tdef_bool $(cc-option,-fx)\nconfig A\n\tbool \"a\"\n\tdepends on HAS\n\tdefault y\n\
        config B\n\tbool \"b\"\n\tdefault y if HAS || !HAS2\nconfig HAS2\n\tbool\nconfig V\n\tint\n\tdefault 5 if HAS\n\tdefault 5\n\
        config W\n\tint\n\tdefault 1 if HAS\n\tdefault 2\n";
    assert_eq!(of(kconfig, ""), "A=? B=y HAS=? V=5 W=?");
    // Never on, whatever the compiler says.
    assert_eq!(of(kconfig, "# CONFIG_A is not set\n"), "B=y HAS=? V=5 W=?");
    let files = [("Kconfig", kconfig), ("configs/a_defconfig", "")];
    let build = chosen(&files, "configs/a_defconfig");
    let is = |name: &str| {
        let name = Unknown::Option(name.into());
        build.is_true(&Condition::Is(name, "y".into()))
    };
    assert_eq!(
        [is("CONFIG_A"), is("CONFIG_B"), is("CONFIG_HAS2")],
        [None, Some(true), Some(false)]
    );
    assert_eq!(is("CONFIG_NOT_THERE"), Some(false));
}

/// The options of the other architectures are left out, even when they have the same name.
#[test]
fn architectures() {
    let files = [
        ("Kconfig", "source \"arch/$(SRCARCH)/Kconfig\"\n"),
        (
            "arch/arm/Kconfig",
            "config ARM\n\tdef_bool y\nconfig K\n\tbool \"k\"\nconfig L\n\tbool \"l\" if \"$(ARCH)\" = \"arm\"\n",
        ),
        (
            "arch/x86/Kconfig",
            "config X86\n\tdef_bool y\nconfig K\n\tint \"k\"\n\tdefault 4\n",
        ),
        ("arch/arm/configs/a_defconfig", "CONFIG_K=y\nCONFIG_L=y\n"),
        ("arch/x86/configs/a_defconfig", ""),
    ];
    assert_eq!(
        values(&files, "arch/arm/configs/a_defconfig"),
        "ARCH=arm ARM=y K=y L=y SRCARCH=arm"
    );
    assert_eq!(
        values(&files, "arch/x86/configs/a_defconfig"),
        "ARCH=x86 K=4 SRCARCH=x86 X86=y"
    );
    let build = chosen(&files, "arch/x86/configs/a_defconfig");
    assert_eq!(build.architecture.as_deref(), Some("x86"));
}

#[test]
fn one_that_includes_another() {
    let files = [
        ("Kconfig", "config A\n\tint \"a\"\nconfig B\n\tint \"b\"\n"),
        ("configs/base_defconfig", "CONFIG_A=1\nCONFIG_B=1\n"),
        (
            "configs/a_defconfig",
            "#include <configs/base_defconfig>\n\nCONFIG_B=2\n",
        ),
    ];
    assert_eq!(values(&files, "configs/a_defconfig"), "A=1 B=2");
}

/// `apps` is another project: its options are not described here.
#[test]
fn options_from_elsewhere() {
    let files = [
        (
            "Kconfig",
            "config A\n\tbool \"a\"\nsource \"$APPSDIR/Kconfig\"\n",
        ),
        ("configs/a/defconfig", "CONFIG_APP=y\n"),
    ];
    let build = chosen(&files, "configs/a/defconfig");
    assert!(build.is_open);
    let is_set = |name: &str| build.is_true(&Condition::IsSet(Unknown::Option(name.into())));
    let all = ["CONFIG_APP", "CONFIG_A", "CONFIG_OTHER"].map(is_set);
    assert_eq!(all, [Some(true), Some(false), None]);
}

#[test]
fn presets() {
    let files = [
        ("CMakeLists.txt", ""),
        (
            "CMakePresets.json",
            r#"{ "version": 4, "include": ["cmake/more.json"], "configurePresets": [
                { "name": "base", "hidden": true, "cacheVariables": { "TLS": true, "ZLIB": "ON", "OUT": "${sourceDir}/x", "OLD": "1" } },
                { "name": "release", "inherits": ["base", "small"], "cacheVariables": {
                    "ZLIB": { "type": "BOOL", "value": "OFF" }, "OLD": null } }
            ] }"#,
        ),
        (
            "cmake/more.json",
            r#"{ "configurePresets": [{ "name": "small", "cacheVariables": { "SMALL": "yes", "TLS": false } }] }"#,
        ),
    ];
    assert_eq!(
        listed(&files),
        ["CMakePresets.json:small", "CMakePresets.json:release"]
    );
    assert_eq!(
        values(&files, "CMakePresets.json:release"),
        "SMALL=yes TLS=TRUE ZLIB=OFF"
    );
}
