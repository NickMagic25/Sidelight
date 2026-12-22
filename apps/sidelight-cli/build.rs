//! Gives the Windows program its name and version in the file's properties, and packs the licence notices small
//! enough to go inside the program.
use std::io::Write;

include!("../../package/windows/resources.rs");

fn main() -> std::io::Result<()> {
    let notices = "../../THIRD_PARTY_LICENSES.txt";
    for watched in ["../../package/windows/resources.rs", "build.rs", notices] {
        println!("cargo:rerun-if-changed={watched}");
    }
    let packed = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("licences.gz");
    let mut gzip =
        flate2::write::GzEncoder::new(std::fs::File::create(packed)?, flate2::Compression::best());
    gzip.write_all(&std::fs::read(notices)?)?;
    gzip.finish()?;
    windows_resources("Sidelight command line", None)
}
