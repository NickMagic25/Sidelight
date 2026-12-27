//! What bundle ID an app may come with. `sidelight-server` compiles this file too: only `std` here.

/// Apple's letters, digits, dots and hyphens, and the underscore some apps have all the same.
pub fn valid_bundle_id(id: &str) -> bool {
    (1..=255).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::valid_bundle_id;

    #[test]
    fn an_app_may_come_with_an_underscore_but_never_a_path() {
        for id in ["org.example.app", "Demo", "org.my_app.demo-2"] {
            assert!(valid_bundle_id(id), "{id:?}");
        }
        for id in [
            "",
            "org/example",
            "org example",
            "org.exämple",
            "a\\b",
            "a\nb",
        ] {
            assert!(!valid_bundle_id(id), "{id:?}");
        }
        assert!(!valid_bundle_id(&"a".repeat(256)));
    }
}
