//! Rebuilds the app when its translations or icon change (both live outside this folder), and gives the Windows
//! program its icon and its name in Task Manager and the file's properties.
include!("../../package/windows/resources.rs");

const ICON: &str = "../../package/windows/icon.ico";

fn main() -> std::io::Result<()> {
    for watched in [
        "../../locales",
        ICON,
        "../../package/windows/resources.rs",
        "build.rs",
    ] {
        println!("cargo:rerun-if-changed={watched}");
    }
    windows_resources("Sidelight", Some(ICON))
}
