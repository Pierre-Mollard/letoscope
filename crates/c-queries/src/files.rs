//! What a file is, from its name.

use build_files::has_options;
use hardware_files::Language;

/// Whether it has C code.
pub fn is_code(path: &str) -> bool {
    path.ends_with(".c") || path.ends_with(".h")
}

/// Whether it is compiled alone, and usually not included.
pub fn is_unit(path: &str) -> bool {
    path.ends_with(".c")
}

/// Whether a file is in another language that is followed. A header is one of the C code, even for a linker script.
pub fn is_elsewhere(path: &str) -> bool {
    !is_code(path) && (has_options(path) || Language::of(path).is_some())
}

/// Whether the preprocessor of C reads a file.
pub fn is_preprocessed(path: &str) -> bool {
    let end = path.rsplit('.').next().unwrap_or_default();
    matches!(
        end,
        "c" | "h" | "S" | "lds" | "dts" | "dtsi" | "def" | "inc" | "cpp" | "cc" | "hpp" | "in"
    ) && !path.ends_with("onfig.in")
}

/// Whether a file gives values to the options: `arm_defconfig`, `sdkconfig.defaults`.
pub fn has_values(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.ends_with("defconfig") || name.ends_with(".config") || name.starts_with("sdkconfig")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_files() {
        assert!(is_elsewhere("Kconfig") && is_elsewhere("a.S") && is_elsewhere("vmlinux.lds.S"));
        assert!(!is_elsewhere("vmlinux.lds.h") && !is_elsewhere("a.c") && !is_elsewhere("README"));
    }
}
