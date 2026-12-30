//! What the CMake files of a project compile and make.

mod common;

use common::{Files, Values, agrees, build, build_one, commands, products};

const START: &str = "cmake_minimum_required(VERSION 3.20)\nproject(P C)\n";

/// A project with some C files, `CMakeLists.txt` in its folder, and maybe others.
fn with<'f>(others: Files<'f>) -> Vec<(&'f str, &'f str)> {
    let sources = ["a.c", "b.c", "c.c", "d.c", "lib/a.c", "lib/b.c", "inc/a.h"];
    let sources = sources.into_iter().map(|path| (path, ""));
    sources.chain(others.iter().copied()).collect()
}

fn text(lines: &str) -> String {
    format!("{START}{lines}")
}

/// How the files are compiled, without what is there for all of them.
fn compiled(files: Files) -> Vec<String> {
    let usual = [
        ", $(CMAKE_C_FLAGS)",
        ": $(CMAKE_C_FLAGS)",
        ", -DNDEBUG=1 when CMAKE_BUILD_TYPE = Release or CMAKE_BUILD_TYPE = RelWithDebInfo or \
         CMAKE_BUILD_TYPE = MinSizeRel",
        " -DNDEBUG=1 when CMAKE_BUILD_TYPE = Release or CMAKE_BUILD_TYPE = RelWithDebInfo or \
         CMAKE_BUILD_TYPE = MinSizeRel",
    ];
    let commands = commands(&build(&with(files))).into_iter();
    let commands = commands.map(|line| {
        let line = usual
            .iter()
            .fold(line, |line, usual| line.replace(usual, ""));
        line.trim_end_matches(':').replace(":,", ":")
    });
    commands.collect()
}

fn one(lines: &str) -> Vec<String> {
    compiled(&[("CMakeLists.txt", &text(lines))])
}

fn made(lines: &str) -> Vec<String> {
    products(&build(&with(&[("CMakeLists.txt", &text(lines))])))
}

fn not_read(lines: &str) -> Vec<String> {
    let build = build(&with(&[("CMakeLists.txt", &text(lines))]));
    let reports = build.not_read.iter();
    reports
        .map(|one| format!("{}: {}", one.place.line, one.reason))
        .collect()
}

#[test]
fn programs_and_libraries() {
    let lines = "set(SOURCES a.c)\nif(TLS)\n  list(APPEND SOURCES b.c)\nendif()\n\
        add_executable(prog ${SOURCES})\nadd_library(one STATIC lib/a.c)\nadd_library(two SHARED lib/b.c)\n\
        target_link_libraries(prog one m -lz)";
    let expected = [
        "build/libone.a (static): lib/a.c",
        "build/libtwo.so (shared): lib/b.c",
        "build/prog (program): a.c, b.c when TLS is on, [build/libone.a], [-lm], [-lz]",
    ];
    assert_eq!(made(lines), expected);
    // Without a kind, the user chooses.
    let expected = [
        "build/libx.a (static) when not (BUILD_SHARED_LIBS is on): a.c",
        "build/libx.so (shared) when BUILD_SHARED_LIBS is on: a.c",
    ];
    assert_eq!(made("add_library(x a.c)"), expected);
    // One word that is not always the same.
    let lines = "set(KIND STATIC)\nif(S)\n  set(KIND SHARED)\nendif()\nset(NAME x)\n\
        if(S)\n  string(APPEND NAME _s)\nendif()\nadd_library(${NAME} ${KIND} a.c)";
    let expected = [
        "build/libx.a (static) when not (S is on): a.c",
        "build/libx_s.so (shared) when S is on: a.c",
    ];
    assert_eq!(made(lines), expected);
}

#[test]
fn folders_and_macros() {
    let lines = "add_library(low STATIC a.c)\n\
        target_include_directories(low PUBLIC inc PRIVATE src INTERFACE ${CMAKE_CURRENT_BINARY_DIR}/gen)\n\
        target_compile_definitions(low PUBLIC LOW=1 PRIVATE -DOWN INTERFACE USER)\n\
        add_library(high STATIC b.c)\ntarget_link_libraries(high PUBLIC low)\n\
        add_executable(prog c.c)\ntarget_link_libraries(prog PRIVATE high)\n\
        target_include_directories(prog SYSTEM PRIVATE lib)";
    let expected = [
        "a.c: -Iinc, -Isrc, -DLOW=1, -DOWN=1",
        "b.c: -Iinc, -Ibuild/gen, -DLOW=1, -DUSER=1",
        "c.c: -Iinc, -Ibuild/gen, -isystem lib, -DLOW=1, -DUSER=1",
    ];
    assert_eq!(one(lines), expected);
}

#[test]
fn options_of_a_folder() {
    let lines = "add_definitions(-DALL=1 -Wall)\ninclude_directories(inc)\nadd_subdirectory(lib)\n\
        include_directories(late)\nadd_definitions(-DLATE)\nadd_executable(prog a.c)\n\
        set(CMAKE_C_FLAGS \"${CMAKE_C_FLAGS} -DFLAG -Iflag -include first.h\")\n\
        target_compile_options(prog PRIVATE $<$<CONFIG:Debug>:-DDEBUG=2>)\n\
        set_source_files_properties(a.c PROPERTIES COMPILE_DEFINITIONS ALONE)";
    let files = [
        ("CMakeLists.txt", &*text(lines)),
        (
            "lib/CMakeLists.txt",
            "add_library(x STATIC a.c)\nadd_definitions(-DAFTER)",
        ),
    ];
    // The folder of the build is the one where the compiler runs.
    let expected = [
        "a.c: -Iinc, -Ilate, -Ibuild/flag, -DALL=1, -DALONE=1, -DDEBUG=2 when CMAKE_BUILD_TYPE = Debug, \
         -DFLAG=1, -DLATE=1, -include build/first.h",
        "lib/a.c: -Iinc, -DAFTER=1, -DALL=1",
    ];
    assert_eq!(compiled(&files), expected);
}

#[test]
fn options_of_the_user() {
    let lines = "option(TLS \"\" ON)\nset(LEVEL 3 CACHE STRING \"\")\n\
        include(CMakeDependentOption)\ncmake_dependent_option(FAST \"\" ON \"TLS;NOT OLD\" OFF)\n\
        if(NOT DEFINED NAME)\n  set(NAME x)\nendif()\n\
        if(TLS)\n  add_definitions(-DTLS)\nendif()\nif(FAST)\n  add_definitions(-DFAST)\nendif()\n\
        add_definitions(-DLEVEL=${LEVEL} -DNAME=${NAME})\nadd_executable(prog a.c)";
    let expected = "a.c: -DFAST=1 when TLS is on and not (OLD is on) and FAST is on, -DLEVEL=3 when LEVEL is not \
        given, -DLEVEL=$(LEVEL) when LEVEL is given, -DNAME=x when NAME is not given, -DNAME=$(NAME) when NAME is \
        given, -DTLS=1 when TLS is on";
    assert_eq!(one(lines), [expected]);
    // `FILES` is only for the project: nobody gives it.
    let lines =
        "if(A)\n  list(APPEND FILES b.c)\nendif()\nadd_executable(prog a.c ${FILES} ${MORE})";
    assert_eq!(
        made(lines),
        ["build/prog (program): a.c, b.c when A is on, ($(MORE))"]
    );
}

#[test]
fn functions_and_macros() {
    let lines = "function(add name)\n  cmake_parse_arguments(A \"FAST\" \"NEED\" \"FILES\" ${ARGN})\n\
        \x20 add_library(${name} STATIC ${A_FILES})\n  if(A_FAST)\n    target_compile_definitions(${name} PRIVATE FAST)\n\
        \x20 endif()\n  target_link_libraries(${name} PRIVATE ${A_NEED})\n  set(LAST ${name} PARENT_SCOPE)\n\
        \x20 return()\n  message(FATAL_ERROR never)\nendfunction()\n\
        macro(twice value)\n  set(OUT ${value}${value}-${ARGC})\nendmacro()\n\
        add(one FILES a.c b.c FAST NEED m)\nadd(two FILES c.c)\ntwice(x)\n\
        target_compile_definitions(${LAST} PRIVATE OUT=\"${OUT}\")";
    assert_eq!(
        one(lines),
        ["a.c: -DFAST=1", "b.c: -DFAST=1", "c.c: -DOUT=\"xx-1\""]
    );
    // The place is the one of the call.
    let build = build(&with(&[("CMakeLists.txt", &text(lines))]));
    assert_eq!(build.compiled[0].place.line, 17);
}

#[test]
fn loops() {
    let lines = "foreach(file a.c b.c c.c d.c)\n  if(file STREQUAL b.c)\n    continue()\n  endif()\n\
        \x20 if(file STREQUAL d.c AND SMALL)\n    break()\n  endif()\n  list(APPEND FILES ${file})\nendforeach()\n\
        foreach(name IN ITEMS X Y)\n  if(WITH_${name})\n    add_definitions(-D${name})\n  endif()\nendforeach()\n\
        add_executable(prog ${FILES})";
    let options = "-DX=1 when WITH_X is on, -DY=1 when WITH_Y is on";
    let expected = [
        format!("a.c: {options}"),
        format!("c.c: {options}"),
        format!("d.c when not (SMALL is on): {options}"),
    ];
    assert_eq!(one(lines), expected);
}

#[test]
fn expressions() {
    let lines = "add_executable(prog a.c)\ntarget_compile_definitions(prog PRIVATE $<$<BOOL:${A}>:A>\n\
        \x20 $<$<AND:$<CONFIG:Debug,Release>,$<NOT:$<PLATFORM_ID:Windows>>>:B> $<IF:$<C_COMPILER_ID:GNU>,C,D>\n\
        \x20 $<$<COMPILE_LANGUAGE:CXX>:CPP> \"E=$<JOIN:x;y,_>\")\n\
        target_include_directories(prog PRIVATE $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/inc>\n\
        \x20 $<INSTALL_INTERFACE:include>)";
    let expected = "a.c: -Iinc, -DA=1 when A is on, -DB=1 when (CMAKE_BUILD_TYPE = Debug or CMAKE_BUILD_TYPE = \
        Release) and CMAKE_SYSTEM_NAME != Windows, -DC=1 when \
        CMAKE_C_COMPILER_ID = GNU, -DD=1 when CMAKE_C_COMPILER_ID != GNU, -DE=x_y";
    assert_eq!(one(lines), [expected]);
}

#[test]
fn object_libraries_and_other_names() {
    let lines = "add_library(objects OBJECT a.c)\ntarget_link_libraries(objects PRIVATE m)\n\
        add_library(low STATIC b.c)\ntarget_link_libraries(low PRIVATE z)\nadd_library(P::low ALIAS low)\n\
        add_library(give INTERFACE)\ntarget_link_libraries(give INTERFACE P::low)\n\
        add_executable(prog c.c $<TARGET_OBJECTS:objects>)\ntarget_link_libraries(prog give)\n\
        add_library(all SHARED)\ntarget_sources(all PRIVATE d.c)\ntarget_link_libraries(all PRIVATE objects)\n\
        set_target_properties(all PROPERTIES OUTPUT_NAME every PREFIX \"\")";
    let expected = [
        "build/every.so (shared): a.c, d.c, [-lm]",
        "build/liblow.a (static): b.c, [-lz]",
        "build/prog (program): a.c, c.c, [build/liblow.a], [-lz]",
    ];
    assert_eq!(made(lines), expected);
}

#[test]
fn a_library_or_another_name() {
    let lines = "option(SHARED \"\")\nif(SHARED)\nadd_library(uv SHARED a.c)\nendif()\n\
        add_library(uv_a STATIC a.c)\nadd_executable(prog b.c)\ntarget_link_libraries(prog uv)\n\
        if(NOT SHARED)\nadd_library(uv ALIAS uv_a)\nendif()";
    let expected = [
        "build/libuv.so (shared) when SHARED is on: a.c",
        "build/libuv_a.a (static): a.c",
        "build/prog (program): b.c, [build/libuv.so] when SHARED is on, \
            [build/libuv_a.a] when not (SHARED is on)",
    ];
    assert_eq!(made(lines), expected);
}

/// FreeType has a file for iOS that says `UNIX`, which CMake also says by itself.
#[test]
fn system_set_by_the_project() {
    let files = [
        (
            "CMakeLists.txt",
            &*text(
                "if(UNIX)\nset(FILES a.c)\nelse()\nset(FILES b.c)\nendif()\nadd_executable(prog ${FILES})",
            ),
        ),
        ("cmake/iOS.cmake", "set(UNIX True)"),
    ];
    let expected = "build/prog (program): a.c when UNIX is on, b.c when not (UNIX is on)";
    assert_eq!(products(&build(&with(&files))), [expected]);
}

#[test]
fn several_folders() {
    let files = [
        (
            "CMakeLists.txt",
            &*text(
                "list(APPEND CMAKE_MODULE_PATH ${CMAKE_SOURCE_DIR}/cmake)\ninclude(Tools)\ninclude(options.txt)\n\
                 set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/out)\nset(HERE 1)\n\
                 add_subdirectory(lib)\nadd_executable(prog a.c)\ntarget_link_libraries(prog low ${FROM_LIB})\n\
                 file(GLOB FOUND lib/*.c)\nadd_library(all STATIC ${FOUND})",
            ),
        ),
        ("cmake/Tools.cmake", "include_guard()\nset(TOOLS -DTOOLS)"),
        ("options.txt", "add_definitions(${TOOLS})"),
        (
            "lib/CMakeLists.txt",
            "add_library(low STATIC a.c ${CMAKE_CURRENT_BINARY_DIR}/made.c)\n\
             target_compile_definitions(low PRIVATE HERE=${HERE})\nset(FROM_LIB m PARENT_SCOPE)",
        ),
        (
            "other/CMakeLists.txt",
            "cmake_minimum_required(VERSION 3.1)\nproject(Other)\nadd_executable(x ../b.c)",
        ),
        ("alone/CMakeLists.txt", "add_executable(y y.c)"),
    ];
    let build = build(&with(&files));
    let expected = [
        "build/out/liball.a (static): lib/a.c, lib/b.c",
        "build/out/liblow.a (static): lib/a.c, (build/lib/made.c)",
        "build/prog (program): a.c, [build/out/liblow.a], [-lm]",
        "other/build/x (program): b.c",
    ];
    assert_eq!(products(&build), expected);
    let expected = [
        "a.c: -DTOOLS=1",
        "b.c",
        "lib/a.c: -DTOOLS=1",
        "lib/a.c: -DHERE=1, -DTOOLS=1",
        "lib/b.c: -DTOOLS=1",
    ];
    assert_eq!(compiled(&files), expected);
    let reports: Vec<_> = build
        .not_read
        .iter()
        .map(|one| (&*one.place.file, &*one.reason))
        .collect();
    assert_eq!(
        reports,
        [(
            "alone/CMakeLists.txt",
            "a CMakeLists.txt that no other one adds"
        )]
    );
}

#[test]
fn texts() {
    let lines = "set(V 1.2.3)\nstring(REPLACE \".\" \";\" PARTS ${V})\nlist(GET PARTS 1 MINOR)\nlist(LENGTH PARTS N)\n\
        string(REGEX MATCH \"^([0-9]+)\" X ${V})\nstring(TOUPPER \"ab\" UP)\nmath(EXPR SUM \"(${N} + 2) * 4\")\n\
        get_filename_component(NAME src/x.tar.gz NAME_WE)\ncmake_path(GET CMAKE_CURRENT_SOURCE_DIR PARENT_PATH D)\n\
        file(READ version.txt TEXT)\nstring(STRIP \"${TEXT}\" TEXT)\n\
        add_definitions(-DA=${MINOR} -DB=${CMAKE_MATCH_1} -DC=${UP} -DD=${SUM} -DE=${NAME} -DF=${TEXT})\n\
        add_executable(prog a.c)";
    let files = [("CMakeLists.txt", &*text(lines)), ("version.txt", " 7.8\n")];
    assert_eq!(
        compiled(&files),
        ["a.c: -DA=2, -DB=1, -DC=AB, -DD=20, -DE=x, -DF=7.8"]
    );
}

/// curl writes its list of files in a CMake file, from the one of its Makefiles.
#[test]
fn a_file_that_the_project_writes() {
    let lines = "function(convert from to)\n  file(READ ${from} text)\n\
        \x20 string(REGEX REPLACE \"\\\\\\\\\\n\" \"!^!^!\" text ${text})\n\
        \x20 string(REGEX REPLACE \"([A-Z_]+)[ ]*=[ ]*([^\\n]*)\" \"set(\\\\1 \\\\2)\" text ${text})\n\
        \x20 string(REPLACE \"!^!^!\" \"\\n\" text ${text})\n\
        \x20 string(REGEX REPLACE \"\\\\$\\\\(([A-Z_]+)\\\\)\" \"\\${\\\\1}\" text ${text})\n\
        \x20 file(WRITE ${to} ${text})\nendfunction()\n\
        convert(Makefile.inc ${CMAKE_CURRENT_BINARY_DIR}/files.cmake)\n\
        include(${CMAKE_CURRENT_BINARY_DIR}/files.cmake)\nadd_executable(prog ${FILES})";
    let files = [
        ("CMakeLists.txt", &*text(lines)),
        (
            "Makefile.inc",
            "FIRST = a.c \\\n  b.c\nFILES = $(FIRST) c.c\n",
        ),
    ];
    let build = build(&with(&files));
    assert_eq!(products(&build), ["build/prog (program): a.c, b.c, c.c"]);
}

#[test]
fn what_is_not_read() {
    let lines = "strange(a)\nadd_subdirectory(${WHERE})\ninclude(nothing.cmake)\nfind_package(ZLIB)\n\
        include(CheckSymbolExists)\nadd_executable(prog a.c)\nif(TARGET ZLIB::ZLIB)\n\
        target_link_libraries(prog ZLIB::ZLIB)\nendif()\ntarget_sources(gone PRIVATE b.c)\n\
        if(WIN32)\nmessage(FATAL_ERROR \"no\")\nendif()";
    let expected = [
        "3: a function that is not known: strange",
        "4: a folder without a CMakeLists.txt in the project: $(WHERE)",
        "5: a file that is not in the project: nothing.cmake",
        "12: a target that is not known: gone",
    ];
    assert_eq!(not_read(lines), expected);
    let expected = "build/prog (program): a.c, [-lZLIB::ZLIB] when the target ZLIB::ZLIB exists";
    assert_eq!(made(lines), [expected]);
    let build = build(&with(&[("CMakeLists.txt", &text(lines))]));
    assert_eq!(build.refused[0].1.to_string(), "WIN32 is on");
}

/// The options are independent: their values must not be multiplied.
#[test]
fn many_options() {
    let lines: String = (0..60)
        .map(|number| {
            format!(
                "check_c_compiler_flag(-W{number} HAS_{number})\nif(HAS_{number})\n\
                 set(CMAKE_C_FLAGS \"${{CMAKE_C_FLAGS}} -D{number}\")\nlist(APPEND FILES f{number}.c)\n\
                 set(SUMMARY \"${{SUMMARY}} ${{FILES}}\")\nendif()\n"
            )
        })
        .collect();
    let lines = format!("{lines}message(\"${{SUMMARY}}\")\nadd_executable(prog a.c ${{FILES}})");
    let build = build(&with(&[("CMakeLists.txt", &text(&lines))]));
    assert_eq!(build.compiled[0].macros.len(), 61);
    assert_eq!(build.products[0].missing.len(), 60);
}

#[test]
fn makefiles_and_cmake() {
    let files = [
        (
            "CMakeLists.txt",
            &*text("add_executable(prog a.c)\ntarget_compile_definitions(prog PRIVATE CMAKE)"),
        ),
        ("Makefile", "prog: a.c\n\tcc -DMAKE -o prog a.c"),
    ];
    assert_eq!(compiled(&files), ["a.c: -DCMAKE=1", "a.c: -DMAKE=1"]);
    assert_eq!(
        products(&build(&with(&files))),
        ["build/prog (program): a.c", "prog (program): a.c"]
    );
}

/// What all the configurations say is right for each one.
#[test]
fn one_configuration() {
    let lines = "option(TLS \"\" ON)\nset(MODE slow CACHE STRING \"\")\nset(FILES a.c)\n\
        function(more out)\n  if(TLS)\n    list(APPEND ${out} b.c)\n  elseif(ARGC GREATER 1)\n\
        \x20   list(APPEND ${out} c.c)\n  endif()\n  set(${out} ${${out}} PARENT_SCOPE)\nendfunction()\n\
        more(FILES x)\nif(NOT MODE STREQUAL slow OR SMALL)\n  list(REMOVE_ITEM FILES a.c)\n  list(APPEND FILES d.c)\n\
        endif()\nforeach(file ${FILES} ${EXTRA})\n  if(file STREQUAL b.c AND SMALL)\n    break()\n  endif()\n\
        \x20 list(APPEND SEEN x)\nendforeach()\nlist(LENGTH SEEN COUNT)\nadd_definitions(-DCOUNT=${COUNT})\nadd_library(x ${FILES})\n\
        target_compile_definitions(x PRIVATE $<$<CONFIG:Debug>:DEBUG> $<$<STREQUAL:${MODE},fast>:QUICK>)\n\
        add_executable(prog a.c)\ntarget_link_libraries(prog x)";
    let lines = text(lines);
    let list = [("CMakeLists.txt", &*lines)];
    let files = with(&list);
    let values: [&[(&'static str, &'static str)]; 8] = [
        &[],
        &[("TLS", "OFF")],
        &[("MODE", "fast")],
        &[("SMALL", "1"), ("TLS", "ON")],
        &[("SMALL", "YES"), ("TLS", "0"), ("BUILD_SHARED_LIBS", "ON")],
        &[("EXTRA", "d.c"), ("CMAKE_BUILD_TYPE", "Debug")],
        &[("CMAKE_BUILD_TYPE", "Release"), ("SMALL", "OFF")],
        &[
            ("MODE", ""),
            ("TLS", "NOTFOUND"),
            ("BUILD_SHARED_LIBS", "OFF"),
        ],
    ];
    agrees(&files, &values);
}

/// The user can give several files at once, or none.
#[test]
fn lists_of_the_user() {
    let lines = "list(LENGTH MORE count)\nlist(APPEND files b.c ${MORE})\nlist(LENGTH files all)\n\
        add_library(x STATIC a.c)\nif(count)\n  target_compile_definitions(x PRIVATE COUNT)\nendif()\n\
        if(b.c IN_LIST MORE)\n  target_compile_definitions(x PRIVATE B)\nendif()\n\
        if(c.c IN_LIST MORE)\n  target_compile_definitions(x PRIVATE C)\nendif()\n\
        target_compile_definitions(x PRIVATE ALL=${all})";
    let expected = "a.c: -DALL=1 when MORE is empty, -DALL=the number of items of files when MORE is not \
        empty, -DB=1 when MORE contains b.c, -DC=1 when MORE contains c.c, -DCOUNT=1 when MORE is not empty \
        and the number of items of MORE is on";
    assert_eq!(one(lines), [expected]);
}

/// Another value doesn't cut the words of this one.
#[test]
fn a_list_that_replaces_another_one() {
    let start = text(
        "if(DOC OR BT)\n  add_subdirectory(lib)\nendif()\nadd_library(x STATIC a.c)\n\
         target_include_directories(x PRIVATE ${dirs})",
    );
    let files = [
        ("CMakeLists.txt", &*start),
        (
            "lib/CMakeLists.txt",
            "if(DOC)\n  set(dirs \"${CMAKE_CURRENT_LIST_DIR}/api\" PARENT_SCOPE)\n  return()\nendif()\n\
             list(APPEND dirs \"${CMAKE_CURRENT_LIST_DIR}/osi\" \"${CMAKE_CURRENT_LIST_DIR}/api\")\n\
             set(dirs \"${dirs}\" PARENT_SCOPE)",
        ),
    ];
    let expected =
        "a.c: -Ilib/osi when not (DOC is on) and BT is on, -Ilib/api when DOC is on or BT is on";
    assert_eq!(compiled(&files), [expected]);
}

/// A library that another one also brings.
#[test]
fn a_library_that_is_asked_for_twice() {
    let lines = "add_library(low STATIC a.c)\nadd_library(mid STATIC b.c)\nif(LOW)\n\
        \x20 target_link_libraries(mid PUBLIC low)\nendif()\nadd_library(top STATIC c.c)\n\
        target_link_libraries(top PRIVATE mid low)";
    let expected = "build/libtop.a (static): c.c, [build/libmid.a], [build/liblow.a]";
    let made = made(lines);
    assert!(made.iter().any(|one| one == expected), "{made:?}");
}

#[test]
fn the_file_of_a_function() {
    let start = text("include(lib/all.cmake)\nadd_all(prog)");
    let files = [
        ("CMakeLists.txt", &*start),
        (
            "lib/all.cmake",
            "function(add_all name)\n  add_executable(${name} ${CMAKE_CURRENT_FUNCTION_LIST_DIR}/a.c)\nendfunction()",
        ),
    ];
    assert_eq!(compiled(&files), ["lib/a.c"]);
}

/// Two components of an application for ESP-IDF, which is somewhere else.
const COMPONENTS: &[(&str, &str)] = &[
    (
        "CMakeLists.txt",
        "cmake_minimum_required(VERSION 3.22)\ninclude($ENV{IDF_PATH}/tools/cmake/project.cmake)\nproject(app)",
    ),
    ("main/main.c", ""),
    (
        "main/CMakeLists.txt",
        "idf_component_register(SRCS main.c INCLUDE_DIRS .)",
    ),
    ("components/led/led.c", ""),
    ("components/led/etm.c", ""),
    (
        "components/led/CMakeLists.txt",
        "set(srcs led.c)\nif(CONFIG_SOC_ETM)\n  list(APPEND srcs etm.c)\nendif()\n\
         idf_component_register(SRCS ${srcs} INCLUDE_DIRS include PRIV_INCLUDE_DIRS src\n\
         REQUIRES bus PRIV_REQUIRES esp_timer)\ntarget_compile_definitions(${COMPONENT_LIB} PRIVATE LED=1)",
    ),
    ("components/bus/src/bus.c", ""),
    ("components/bus/src/old.c", ""),
    ("components/bus/linux/fake.c", ""),
    (
        "components/bus/CMakeLists.txt",
        "idf_build_get_property(target IDF_TARGET)\nif(${target} STREQUAL \"linux\")\n\
         idf_component_register(SRCS linux/fake.c INCLUDE_DIRS linux)\n  return()\nendif()\n\
         idf_component_register(SRC_DIRS src EXCLUDE_SRCS src/old.c INCLUDE_DIRS include ${target}/include)",
    ),
];

#[test]
fn components_of_esp_idf() {
    let build = build(COMPONENTS);
    assert_eq!(build.not_read, []);
    let chip = "IDF_TARGET != linux";
    let expected = [
        "build/app.elf (program): [build/esp-idf/main/libmain.a], [build/esp-idf/bus/libbus.a], \
         [build/esp-idf/led/libled.a], [-lesp_timer]",
        "build/esp-idf/bus/libbus.a (static) when IDF_TARGET = linux: components/bus/linux/fake.c",
        "build/esp-idf/bus/libbus.a (static) when IDF_TARGET != linux: components/bus/src/bus.c",
        "build/esp-idf/led/libled.a (static): components/led/etm.c when CONFIG_SOC_ETM is on, \
         components/led/led.c, [build/esp-idf/bus/libbus.a], [-lesp_timer]",
        // It can use all the others, without asking for them.
        "build/esp-idf/main/libmain.a (static): main/main.c",
    ];
    assert_eq!(products(&build), expected);
    let lines = commands(&build);
    let led = lines.iter().find(|line| line.contains("led.c")).unwrap();
    for part in [
        "-Icomponents/led/include, -Icomponents/led/src, -Ibuild/config",
        "-Icomponents/bus/linux when IDF_TARGET = linux",
        &format!("-Icomponents/bus/include when {chip}"),
        "-Icomponents/bus/esp32c3/include when IDF_TARGET = esp32c3",
        "-DESP_PLATFORM=1, -DLED=1",
    ] {
        assert!(led.contains(part), "{part} is not in {led}");
    }
    // What a component gives to nobody stays with it.
    let main = lines.iter().find(|line| line.contains("main.c")).unwrap();
    assert!(main.contains("-Icomponents/led/include"), "{main}");
    assert!(
        !main.contains("-Icomponents/led/src") && !main.contains("LED"),
        "{main}"
    );
    agrees(
        COMPONENTS,
        &[
            &[("IDF_TARGET", "linux")],
            &[("IDF_TARGET", "esp32c3"), ("CONFIG_SOC_ETM", "y")],
        ],
    );
    // Without a chip, ESP-IDF takes the first one.
    let alone = |values: &[_]| commands(&build_one(COMPONENTS, &Values(values.to_vec())));
    assert_eq!(alone(&[]), alone(&[("IDF_TARGET", "esp32")]));
    let refused = build_one(COMPONENTS, &Values(vec![("IDF_TARGET", "z80")])).refused;
    assert_eq!(refused.len(), 1);
}

#[test]
fn esp_idf_itself() {
    let register = |file| format!("idf_component_register(SRCS {file} INCLUDE_DIRS include)");
    let log = register("log.c");
    let files = [
        (
            "CMakeLists.txt",
            "cmake_minimum_required(VERSION 3.22)\nproject(esp-idf)",
        ),
        (
            "tools/cmake/idf.cmake",
            "function(idf_component_register)\n  run()\nendfunction()",
        ),
        ("components/log/CMakeLists.txt", &*log),
        ("components/log/log.c", ""),
        ("components/soc/esp32/include/soc/soc_caps.h", ""),
        ("components/soc/esp32c3/include/soc/soc_caps.h", ""),
        ("components/soc/esp32p4/include/soc/soc_caps.h", ""),
        ("components/soc/esp32p4/CMakeLists.txt", ""),
        // The folder of the chip has its own files.
        (
            "components/soc/CMakeLists.txt",
            "idf_component_register(INCLUDE_DIRS include)\nadd_subdirectory(${IDF_TARGET})",
        ),
        (
            "components/soc/esp32/CMakeLists.txt",
            "target_include_directories(${COMPONENT_LIB} INTERFACE one)",
        ),
        (
            "components/soc/esp32c3/CMakeLists.txt",
            "target_include_directories(${COMPONENT_LIB} INTERFACE two)",
        ),
        (
            "components/old/CMakeLists.txt",
            "set(COMPONENT_SRCDIRS \"src more\")\nset(COMPONENT_ADD_INCLUDEDIRS include)\nregister_component()",
        ),
        ("components/old/src/a.c", ""),
        ("components/old/more/b.c", ""),
        // An example has its own `log`.
        (
            "examples/one/CMakeLists.txt",
            "include($ENV{IDF_PATH}/tools/cmake/project.cmake)\nproject(one)",
        ),
        (
            "examples/one/main/CMakeLists.txt",
            "idf_component_register(SRCS m.c REQUIRES log soc)\n\
             idf_component_get_property(lib old COMPONENT_LIB)\ntarget_compile_definitions(${lib} PRIVATE MINE)",
        ),
        ("examples/one/main/m.c", ""),
        (
            "examples/one/components/log/CMakeLists.txt",
            "idf_component_register(SRCS mine.c INCLUDE_DIRS mine)",
        ),
        ("examples/one/components/log/mine.c", ""),
    ];
    let build = build(&files);
    // The other projects don't have it.
    let [change] = &build.not_read[..] else {
        panic!("{:?}", build.not_read);
    };
    assert_eq!(
        change.reason,
        "a change of the component old, for one project only"
    );
    let expected = [
        "build/esp-idf/log/liblog.a (static): components/log/log.c",
        "build/esp-idf/old/libold.a (static): components/old/more/b.c, components/old/src/a.c",
        "examples/one/build/esp-idf/log/liblog.a (static): examples/one/components/log/mine.c",
        "examples/one/build/esp-idf/main/libmain.a (static): examples/one/main/m.c, \
         [examples/one/build/esp-idf/log/liblog.a]",
        "examples/one/build/one.elf (program): [examples/one/build/esp-idf/main/libmain.a], \
         [build/esp-idf/old/libold.a], [examples/one/build/esp-idf/log/liblog.a]",
    ];
    assert_eq!(products(&build), expected);
    // All the components need `log` and `soc`, without saying it.
    let commands = commands(&build);
    let old = commands.iter().find(|line| line.contains("/a.c")).unwrap();
    for part in [
        "-Icomponents/log/include",
        "-Icomponents/soc/esp32/one when IDF_TARGET = esp32,",
        "-Icomponents/soc/esp32c3/two when IDF_TARGET = esp32c3",
    ] {
        assert!(old.contains(part), "{part} is not in {old}");
    }
    let main = commands.iter().find(|line| line.contains("/m.c")).unwrap();
    assert!(
        main.contains("-Iexamples/one/components/log/mine"),
        "{main}"
    );
    assert!(!main.contains("-Icomponents/log/include"), "{main}");
}

/// The bootloader has its own project, and some components have other files for it.
#[test]
fn programs_of_esp_idf() {
    let project = |lines: &str, name: &str| {
        let start = "cmake_minimum_required(VERSION 3.22)";
        let include = "include($ENV{IDF_PATH}/tools/cmake/project.cmake)";
        format!("{start}\n{include}\n{lines}\nproject({name})")
    };
    let register = |file: &str, needs: &str| {
        format!("idf_component_register(SRCS {file} INCLUDE_DIRS . REQUIRES {needs})")
    };
    let log = format!(
        "if(BOOTLOADER_BUILD)\n{}\nelse()\n{}\nendif()",
        register("early.c", ""),
        register("log.c", "")
    );
    let lists = [
        ("components/log", log),
        ("components/flash", register("flash.c", "log")),
        ("components/wifi", register("wifi.c", "flash")),
        ("components/heap", register("heap.c", "")),
        (
            "components/boot/subproject/main",
            register("start.c", "log"),
        ),
        (
            "components/boot/subproject",
            project(
                "set(COMPONENTS main)\nset(BOOTLOADER_BUILD 1)\n\
                 idf_build_set_property(__COMPONENT_REQUIRES_COMMON \"log\")",
                "bootloader",
            ),
        ),
        ("examples/all/main", register("all.c", "")),
        ("examples/all", project("", "all")),
        ("examples/small/main", register("small.c", "flash")),
        (
            "examples/small",
            project("idf_build_set_property(MINIMAL_BUILD ON)", "small"),
        ),
    ];
    let mut files = vec![("tools/cmake/idf.cmake".to_owned(), String::new())];
    for (folder, text) in lists {
        for word in text.split(' ').filter(|word| word.ends_with(".c")) {
            files.push((format!("{folder}/{word}"), String::new()));
        }
        files.push((format!("{folder}/CMakeLists.txt"), text));
    }
    let files = files.iter().map(|(path, text)| (&**path, &**text));
    let build = build(&files.collect::<Vec<_>>());
    assert_eq!(build.not_read, []);
    let app = "when the program = application";
    let (log, heap) = (
        "[build/esp-idf/log/liblog.a]",
        "[build/esp-idf/heap/libheap.a]",
    );
    let flash = "[build/esp-idf/flash/libflash.a]";
    let expected = [
        format!("build/esp-idf/flash/libflash.a (static) {app}: components/flash/flash.c, {log}"),
        format!("build/esp-idf/heap/libheap.a (static) {app}: components/heap/heap.c"),
        // There is only one other program here.
        "build/esp-idf/log/liblog.a (static) when the program != application: components/log/early.c"
            .to_owned(),
        format!("build/esp-idf/log/liblog.a (static) {app}: components/log/log.c"),
        format!("build/esp-idf/wifi/libwifi.a (static) {app}: components/wifi/wifi.c, {flash}"),
        // It has neither `heap` nor `flash`.
        format!(
            "components/boot/subproject/build/bootloader.elf (program) when the program != application: \
             [components/boot/subproject/build/esp-idf/main/libmain.a], {log}"
        ),
        format!(
            "components/boot/subproject/build/esp-idf/main/libmain.a (static) when the program != \
             application: components/boot/subproject/main/start.c, {log}"
        ),
        format!(
            "examples/all/build/all.elf (program) {app}: \
             [examples/all/build/esp-idf/main/libmain.a], {flash}, {heap}, {log}, \
             [build/esp-idf/wifi/libwifi.a]"
        ),
        format!(
            "examples/all/build/esp-idf/main/libmain.a (static) {app}: examples/all/main/all.c"
        ),
        format!(
            "examples/small/build/esp-idf/main/libmain.a (static) {app}: \
             examples/small/main/small.c, {flash}"
        ),
        // `wifi` is not needed.
        format!(
            "examples/small/build/small.elf (program) {app}: \
             [examples/small/build/esp-idf/main/libmain.a], {log}, {heap}, {flash}"
        ),
    ];
    assert_eq!(products(&build), expected);
}
