// Included by the programs' build.rs: a Windows program's details (product name, description, the version from
// Cargo.toml) and, where given, its icon. Code signing needs the product name and version on every signed program.
fn windows_resources(description: &str, icon: Option<&str>) -> std::io::Result<()> {
    if std::env::var("CARGO_CFG_TARGET_FAMILY").as_deref() != Ok("windows") {
        return Ok(());
    }
    let mut resources = winresource::WindowsResource::new();
    match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        // MinGW's own tools, by their full names.
        Ok("gnu") => {
            resources
                .set_ar_path("x86_64-w64-mingw32-ar")
                .set_windres_path("x86_64-w64-mingw32-windres");
        }
        Ok("msvc") => {}
        other => panic!("no resource compiler for the {other:?} toolchain"),
    }
    if let Some(icon) = icon {
        resources.set_icon(icon);
    }
    resources.set("ProductName", "Sidelight").set("FileDescription", description);
    resources.compile()
}
