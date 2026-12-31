//! The server image gets only what its dockerignore admits, and no pull request builds it.

use std::path::Path;

/// Never compiled for the server, and their manifests name their library file.
const DESKTOP_ONLY: [&str; 5] = ["auto-launcher-", "cosmic-text-", "iced_", "rfd-", "skrifa-"];

#[test]
fn the_server_image_is_given_every_carried_library_it_compiles() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rules = std::fs::read_to_string(root.join("apps/sidelight-server/Dockerfile.dockerignore"))
        .unwrap();
    let admitted: Vec<&str> = rules
        .lines()
        .filter_map(|line| {
            line.strip_prefix("!3rdparty/")?
                .strip_suffix("/src/**/*.rs")
        })
        .collect();
    for library in std::fs::read_dir(root.join("3rdparty")).unwrap() {
        let name = library.unwrap().file_name().into_string().unwrap();
        if DESKTOP_ONLY.iter().any(|start| name.starts_with(start)) {
            continue;
        }
        assert!(
            admitted.iter().any(|rule| match rule.strip_suffix('*') {
                Some(start) => name.starts_with(start),
                None => name == *rule,
            }),
            "3rdparty/{name}: admit its src in Dockerfile.dockerignore, or list it as desktop only"
        );
    }
}
