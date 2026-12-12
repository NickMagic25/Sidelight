//! Gives the Windows program its name and version in the file's properties.
include!("../../package/windows/resources.rs");

fn main() -> std::io::Result<()> {
    for watched in ["../../package/windows/resources.rs", "build.rs"] {
        println!("cargo:rerun-if-changed={watched}");
    }
    windows_resources("Sidelight command line", None)
}
