//! The files of Meson.

mod common;

use common::{Files, build, commands, products};

/// The programs of a project that has only one `meson.build`, with the files that it names.
#[track_caller]
fn check(lines: &str, expected: &[&str]) {
    let text = format!("project('test', 'c', version: '1.2')\n{lines}");
    let files = ["a.c", "b.c", "c.c", "src/d.c", "src/a.h"];
    let options = "option('gui', type: 'boolean', value: false)\noption('zlib', type: 'feature')\n\
        option('kind', type: 'combo', choices: ['one', 'two'])\n\
        option('depths', type: 'array', choices: ['8', '16'])\n";
    let mut all = vec![("meson.build", &*text), ("meson_options.txt", options)];
    all.extend(files.map(|path| (path, "")));
    assert_eq!(products(&build(&all)), expected);
}

#[test]
fn targets() {
    check(
        "lib = static_library('low', files('a.c'), 'b.c')\nexecutable('prog', ['c.c', 'src/a.h'], link_with: lib,\n  \
         dependencies: dependency('zlib'))\nshared_module('plug', 'src/d.c', name_prefix: '')\n",
        &[
            "build/liblow.a (static): a.c, b.c",
            "build/plug.so (shared): src/d.c",
            "build/prog (program): c.c, [build/liblow.a], [-lzlib]",
        ],
    );
    check(
        "library('x', 'a.c')\ntest('t', executable('t', 'b.c'))\n",
        &[
            "build/libx.a (static) when default_library = static or default_library = both: a.c",
            "build/libx.so (shared) when default_library != static: a.c",
            "build/t (program): b.c",
        ],
    );
}

#[test]
fn conditions() {
    check(
        "src = files('a.c')\nif get_option('gui')\n  src += files('b.c')\nelif host_machine.system() == 'linux'\n  \
         src += files('c.c')\nendif\nexecutable('prog', src)\n",
        &[
            "build/prog (program): a.c, b.c when gui is on, c.c when not (gui is on) and the system = linux",
        ],
    );
    check(
        "z = dependency('zlib', required: get_option('zlib'))\nif z.found()\n  executable('prog', 'a.c')\nendif\n",
        &[
            "build/prog (program) when zlib = enabled or (zlib != disabled and the library zlib is there): a.c",
        ],
    );
    check(
        "if get_option('kind') == 'one' and not meson.get_compiler('c').has_function('poll')\n  error('no')\nendif\n\
         assert(get_option('gui'))\nexecutable('prog', 'a.c')\n",
        &["build/prog (program): a.c"],
    );
}

#[test]
fn loops() {
    check(
        "foreach name, src : {'one': 'a.c', 'two': 'b.c', 'three': 'c.c'}\n  if name == 'two'\n    continue\n  endif\n  \
         executable(name + '-@0@'.format(src.split('.')[0]), src)\nendforeach\n",
        &["build/one-a (program): a.c", "build/three-c (program): c.c"],
    );
    // Those that come after the first one that is there.
    check(
        "foreach src : ['a', 'b']\n  if get_option('gui') and src == 'b'\n    break\n  endif\n  \
         executable(src, src + '.c')\nendforeach\nforeach depth : get_option('depths')\n  \
         static_library('d' + depth, 'src/d.c', c_args: ['-DDEPTH=@0@'.format(depth)])\nendforeach\n",
        &[
            "build/a (program): a.c",
            "build/b (program) when not (gui is on): b.c",
            "build/libd16.a (static) when depths contains 16: src/d.c",
            "build/libd8.a (static) when depths contains 8: src/d.c",
        ],
    );
}

/// The objects of another target are not compiled again.
#[test]
fn objects_and_made_files() {
    check(
        "lib = static_library('low', 'a.c', 'b.c')\nexecutable('prog', 'c.c', objects: lib.extract_objects('b.c'))\n\
         gen = custom_target('gen', output: ['gen.c', 'gen.h'], command: ['x'])\nexecutable('made', gen)\n\
         other = generator(find_program('x'), output: '@BASENAME@-out.c')\nexecutable('more', other.process('src/a.h'))\n",
        &[
            "build/liblow.a (static): a.c, b.c",
            "build/made (program): (build/gen.c)",
            "build/more (program): (build/a-out.c)",
            "build/prog (program): b.c, c.c",
        ],
    );
}

/// `subdir()` shares the variables, and paths are those of the folder that is read.
#[test]
fn folders_and_options() {
    let files: Files = &[
        (
            "meson.build",
            "project('test', 'c')\nadd_project_arguments('-DALL', '-include', 'config.h', language: 'c')\n\
             inc = include_directories('include', '.')\nconfigure_file(output: 'config.h', configuration: {})\n\
             subdir('lib')\nsubdir('src')\n",
        ),
        (
            "lib/meson.build",
            "if get_option('nothing') == 'x'\n  subdir_done()\nendif\nlow = static_library('low', 'low.c')\n\
             low_dep = declare_dependency(link_with: low, include_directories: '.', compile_args: '-DLOW=1')\n",
        ),
        ("lib/low.c", ""),
        (
            "src/meson.build",
            "executable('prog', 'main.c', dependencies: low_dep, include_directories: inc, c_args: ['-DOWN'])\n",
        ),
        ("src/main.c", ""),
        ("include/a.h", ""),
        ("alone/meson.build", "x = 1\n"),
    ];
    let build = build(files);
    let found = commands(&build);
    let main = found.iter().find(|one| one.starts_with("src/main.c"));
    let main = main.expect("it is compiled");
    // The folder where it is built comes first.
    let start =
        "src/main.c: -Ibuild/src, -Isrc, -Ibuild/include, -Iinclude, -Ibuild, -I, -Ibuild/lib";
    assert!(main.starts_with(start), "{main}");
    for option in ["-DALL=1", "-DLOW=1", "-DOWN=1", "-include config.h"] {
        assert!(main.contains(option), "{main}");
    }
    let reports: Vec<_> = build.not_read.iter().map(|one| &*one.place.file).collect();
    assert_eq!(reports, ["alone/meson.build"]);
}

/// A project inside this one is used when the system doesn't have its library.
#[test]
fn inner_projects() {
    let files: Files = &[
        (
            "meson.build",
            "project('test', 'c')\nz = dependency('zlib', fallback: ['zlib', 'z_dep'])\n\
             other = dependency('other', required: false, fallback: ['downloaded', 'x'])\n\
             executable('prog', 'a.c', dependencies: [z, other])\n",
        ),
        ("a.c", ""),
        (
            "subprojects/zlib/meson.build",
            "project('zlib', 'c')\nz = static_library('z', 'z.c')\nz_dep = declare_dependency(link_with: z)\n",
        ),
        ("subprojects/zlib/z.c", ""),
        ("subprojects/downloaded.wrap", "[wrap-git]\n"),
    ];
    let expected = [
        "build/prog (program): a.c, [build/subprojects/zlib/libz.a] when not (the library zlib is there), \
            [-lzlib] when the library zlib is there, \
            [-lother] when the library other is there",
        "build/subprojects/zlib/libz.a (static) when not (the library zlib is there): subprojects/zlib/z.c",
    ];
    assert_eq!(products(&build(files)), expected);
}

/// The files that the build writes say the options, and the names of what is built.
#[test]
fn options_of_the_build() {
    let files: Files = &[
        (
            "meson.build",
            "project('test', 'c')\nkeyval = import('keyval')\nss = import('sourceset')\n\
             host = keyval.load(meson.current_build_dir() / 'config.mak')\nset = ss.source_set()\n\
             set.add(files('main.c'))\nset.add(when: 'CONFIG_USB', if_true: files('usb.c'), if_false: files('none.c'))\n\
             foreach target : host['TARGETS'].split()\n  config = keyval.load('targets' / target + '.mak')\n  \
             arch = config['ARCH']\n  all = set.apply(config + host)\n  \
             executable('run-' + target, all.sources(), 'arch' / arch / 'cpu.c', include_directories: 'arch' / arch)\n\
             endforeach\n",
        ),
        ("targets/arm-one.mak", "ARCH=arm\nCONFIG_USB=y\n"),
        ("targets/x86.mak", "ARCH=x86\n"),
        ("main.c", ""),
        ("usb.c", ""),
        ("none.c", ""),
        ("arch/arm/cpu.c", ""),
        ("arch/x86/cpu.c", ""),
    ];
    let build = build(files);
    let found = commands(&build);
    let of = |file: &str| {
        found
            .iter()
            .find(|one| one.starts_with(file))
            .unwrap()
            .clone()
    };
    let arm = of("arch/arm/cpu.c");
    assert!(
        arm.starts_with("arch/arm/cpu.c when target = arm-one: "),
        "{arm}"
    );
    assert!(
        arm.contains("-Iarch/arm") && !arm.contains("arch/x86"),
        "{arm}"
    );
    assert!(of("usb.c").contains("target = arm-one"), "{}", of("usb.c"));
    assert!(build.not_read.is_empty(), "{:?}", build.not_read);
}
