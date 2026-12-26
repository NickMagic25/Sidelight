//! What an Info.plist's `CFBundleExecutable` may be. Only the standard library is used here: `sidelight-server`, which
//! doesn't depend on this crate, compiles this same file (`catalog/manifest/program.rs`).

/// The most bytes a program may take: signing holds the whole of it in memory.
pub const MAX_PROGRAM: u64 = 1 << 30;

/// One ordinary file name, the same on every system: never a path, `.` or `..`.
pub fn valid_program_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
        // On Windows a colon names a drive or a file's other stream.
        && !(cfg!(windows) && name.contains(':'))
}

#[cfg(test)]
mod tests {
    use super::valid_program_name;

    #[test]
    fn a_program_is_named_by_one_file_name() {
        let longest = "a".repeat(255);
        for name in ["App", "My App", "App.1", "..App", "Café", "应用", &longest] {
            assert!(valid_program_name(name), "{name:?}");
        }
        let too_long = "a".repeat(256);
        for name in [
            "", ".", "..", "/App", "../App", "a/App", "App/", "a\\App", "A\0pp", "App\n", &too_long,
        ] {
            assert!(!valid_program_name(name), "{name:?}");
        }
    }
}
