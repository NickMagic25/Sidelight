//! A device's name.

use serde::{Deserialize, Serialize};

/// A device's own name, which may be blank. It can't be printed as it is: `or_kind` is what people are shown, so no
/// message has a gap where a name should be.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceName(String);

impl DeviceName {
    /// The name, or the device's kind when it's blank.
    pub fn or_kind(&self, apple_tv: bool, tablet: bool) -> &str {
        self.given().unwrap_or(match (apple_tv, tablet) {
            (true, _) => "Apple TV",
            (false, true) => "iPad",
            (false, false) => "iPhone",
        })
    }

    /// The name, unless it's blank: for the log to hide.
    pub fn given(&self) -> Option<&str> {
        Some(self.0.as_str()).filter(|name| !name.trim().is_empty())
    }

    /// Nothing at all, not even a space.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for DeviceName {
    fn from(name: String) -> Self {
        Self(name)
    }
}

impl From<&str> for DeviceName {
    fn from(name: &str) -> Self {
        Self(name.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_name_is_shown_as_the_kind_and_saved_as_it_was() {
        for blank in ["", " "] {
            let name: DeviceName = serde_json::from_value(blank.into()).unwrap();
            assert_eq!(name.or_kind(true, false), "Apple TV");
            assert_eq!(name.or_kind(false, true), "iPad");
            assert_eq!(name.or_kind(false, false), "iPhone");
            assert_eq!(name.given(), None);
            assert_eq!(serde_json::to_value(&name).unwrap(), blank);
        }
        let den = DeviceName::from("Den");
        assert_eq!(
            (den.or_kind(true, false), den.given()),
            ("Den", Some("Den"))
        );
    }
}
