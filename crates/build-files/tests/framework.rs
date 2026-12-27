//! An application, and ESP-IDF somewhere else on the disk.

use std::collections::BTreeMap;

use build_files::{Build, Framework, Visible};

/// A small ESP-IDF.
const IDF: [(&str, &str); 14] = [
    ("tools/cmake/project.cmake", ""),
    ("tools/cmake/idf.cmake", ""),
    (
        "Kconfig",
        "orsource \"./components/soc/$IDF_TARGET/include/soc/Kconfig.soc_caps.in\"\n\
         config IDF_TARGET\n  string\n  default \"$IDF_TARGET\"\n\
         config IDF_TARGET_ESP32\n  bool\n  default \"y\" if IDF_TARGET=\"esp32\"\n\
         menu \"Components\"\n  source \"$COMPONENT_KCONFIGS_SOURCE_FILE\"\nendmenu\n",
    ),
    (
        "components/log/CMakeLists.txt",
        "idf_component_register(SRCS log.c INCLUDE_DIRS include)",
    ),
    ("components/log/include/log.h", ""),
    (
        "components/driver/CMakeLists.txt",
        "idf_component_register(SRCS gpio.c INCLUDE_DIRS include ${IDF_TARGET}/include\n\
         PRIV_INCLUDE_DIRS private REQUIRES soc)",
    ),
    ("components/driver/private/hidden.h", ""),
    (
        "components/soc/CMakeLists.txt",
        "idf_component_register(INCLUDE_DIRS ${idf_target}/include)",
    ),
    ("components/soc/esp32/include/soc/soc_caps.h", ""),
    (
        "components/soc/esp32/include/soc/Kconfig.soc_caps.in",
        "config SOC_WIFI_SUPPORTED\n  bool\n  default y\n",
    ),
    ("components/soc/esp32c3/include/soc/soc_caps.h", ""),
    (
        "components/wifi/CMakeLists.txt",
        "if(NOT CONFIG_WIFI_ENABLED)\n  idf_component_register(INCLUDE_DIRS none)\n  return()\nendif()\n\
         idf_component_register(SRCS wifi.c INCLUDE_DIRS include)\n\
         if(CONFIG_WIFI_MESH)\n  target_include_directories(${COMPONENT_LIB} PUBLIC mesh)\nendif()",
    ),
    (
        "components/wifi/Kconfig",
        "config WIFI_ENABLED\n  bool\n  default y if SOC_WIFI_SUPPORTED\n\
         config WIFI_MESH\n  bool \"Mesh\"\n  depends on WIFI_ENABLED\n",
    ),
    ("components/wifi/include/wifi.h", ""),
];

const LIST: &str = "cmake_minimum_required(VERSION 3.16)\n\
    include($ENV{IDF_PATH}/tools/cmake/project.cmake)\nproject(app)\n";

type Files<'f> = [(&'f str, &'f str)];

fn framework(files: &Files) -> Option<&'static Framework> {
    let texts: BTreeMap<&str, &str> = files.iter().copied().collect();
    let read = |path: &str| texts.get(path).map(|text| (*text).to_owned());
    Build::read(texts.keys().copied(), &read).framework
}

/// What an application sees, with the files that only the disk has.
fn visible(files: &Files, on_disk: &Files) -> Visible {
    let own = files.iter().map(|(path, _)| *path);
    let read = |path: &str| {
        let mut all = files.iter().chain(on_disk);
        all.find(|(other, _)| *other == path)
            .map(|(_, text)| (*text).to_owned())
    };
    let read_other = |path: &str| {
        let mut all = IDF.iter();
        all.find(|(other, _)| *other == path)
            .map(|(_, text)| (*text).to_owned())
    };
    let framework = framework(files).expect("it is an application");
    framework.read(own, IDF.iter().map(|(path, _)| *path), &read, &read_other)
}

/// The folders of a file, without the start that they all have.
fn of_file(found: &Visible, file: &str) -> Vec<String> {
    let numbers = found.of_files[file].iter();
    let folders = numbers.map(|&number| &found.folders[number]);
    let mut folders: Vec<String> = folders
        .map(|path| path.replace("components/", ""))
        .collect();
    folders.sort();
    folders
}

#[test]
fn application_that_was_never_configured() {
    let files = [
        ("CMakeLists.txt", LIST),
        (
            "main/CMakeLists.txt",
            "idf_component_register(SRCS main.c INCLUDE_DIRS .)",
        ),
        ("main/main.c", ""),
        (
            "components/led/CMakeLists.txt",
            "idf_component_register(SRCS led.c INCLUDE_DIRS include PRIV_REQUIRES driver)",
        ),
        ("components/led/led.c", ""),
    ];
    let found = visible(&files, &[]);
    // `main` sees everything. The option of the wifi is on by default, on this chip.
    let all = [
        "driver/esp32/include",
        "driver/include",
        "log/include",
        "soc/esp32/include",
        "wifi/include",
    ];
    assert_eq!(of_file(&found, "main/main.c"), all);
    // The private folder of the driver is only for itself, and `log` is for all the components.
    assert_eq!(
        of_file(&found, "components/led/led.c"),
        [
            "driver/esp32/include",
            "driver/include",
            "log/include",
            "soc/esp32/include"
        ]
    );
    // What an option that is off gives is there too, after the others.
    let others = &found.folders[found.usual..];
    let expected = ["components/wifi/none", "components/wifi/mesh"].map(Box::from);
    assert_eq!(others, expected);
}

#[test]
fn options_of_an_application() {
    let main = "idf_component_register(SRCS main.c INCLUDE_DIRS .)";
    let files = [
        ("app/CMakeLists.txt", LIST),
        ("app/main/CMakeLists.txt", main),
        ("app/main/main.c", ""),
    ];
    // Only the first options that are given.
    let found = visible(
        &files,
        &[("app/sdkconfig.defaults", "CONFIG_WIFI_MESH=y\n")],
    );
    let all = [
        "driver/esp32/include",
        "driver/include",
        "log/include",
        "soc/esp32/include",
        "wifi/include",
        "wifi/mesh",
    ];
    assert_eq!(of_file(&found, "app/main/main.c"), all);
    // All of them: what is not there is off.
    let configured = "CONFIG_IDF_TARGET=\"esp32c3\"\n# CONFIG_WIFI_ENABLED is not set\n";
    let found = visible(&files, &[("app/sdkconfig", configured)]);
    let all = [
        "driver/esp32c3/include",
        "driver/include",
        "log/include",
        "soc/esp32c3/include",
        "wifi/none",
    ];
    assert_eq!(of_file(&found, "app/main/main.c"), all);
}

#[test]
fn projects_without_a_framework() {
    let is_there = |files: &Files| framework(files).is_some();
    assert!(!is_there(&[
        ("CMakeLists.txt", "project(A C)\nadd_executable(a a.c)"),
        ("a.c", "")
    ]));
    // ESP-IDF is one of its folders.
    let mut files = vec![
        ("CMakeLists.txt", LIST),
        ("main/CMakeLists.txt", "idf_component_register(SRCS main.c)"),
        ("main/main.c", ""),
    ];
    assert!(is_there(&files));
    files.extend([
        ("esp-idf/tools/cmake/project.cmake", ""),
        ("esp-idf/tools/cmake/idf.cmake", ""),
    ]);
    assert!(!is_there(&files));
}

#[test]
fn values_in_a_file() {
    let text =
        r#"{ "idf_path" : "C:\\esp\/idf", "other": 1, "idf_path": 2, "a": { "idf_path": "/b" } }"#;
    assert_eq!(Framework::values(text, "idf_path"), ["C:\\esp/idf", "/b"]);
    assert_eq!(
        Framework::values("\"idf_path\": \"/never closed", "idf_path"),
        [""; 0]
    );
}
