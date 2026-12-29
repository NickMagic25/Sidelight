//! Apple's block on an Apple ID's signing (`docs/troubleshooting.md`, "The provisioning profile is banned"): the
//! device refuses everything that Apple ID's team signs, whatever the app, the certificate or the computer.

/// How iOS words the refusal: its codes in hex, as signed and unsigned numbers, and its own words.
const SIGNS: [&str; 8] = [
    "0xe8008024",
    "-402620380",
    "3892346916",
    "the provisioning profile is banned",
    "0xe8008018",
    "-402620392",
    "3892346904",
    "the identity used to sign the executable is no longer valid",
];

/// Whether an install's or a profile's error says the Apple ID's signing is blocked.
pub fn signing_blocked(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    SIGNS.iter().any(|sign| error.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::signing_blocked;

    #[test]
    fn both_refusals_are_recognised_however_they_are_written() {
        for words in [
            "Install error: Idevice error: Operation failed: Failed to verify code signature of \
             /private/var/installd/Library/Caches/com.apple.mobile.installd.staging/temp.Ab12/extracted/Payload/App.app \
             : 0xe8008024 (The provisioning profile is banned.)",
            "Failed to install app: Idevice error: Application verification failed: \
             0xE8008018 (The identity used to sign the executable is no longer valid.)",
            "Failed to install profile: install Status -402620380",
            "Failed to install profile: status 3892346904",
            "The provisioning profile is banned.",
        ] {
            assert!(signing_blocked(words), "{words}");
        }
    }

    #[test]
    fn other_refusals_are_not() {
        for words in [
            "Install error: 0xe8008015 (A valid provisioning profile for this executable was not found.)",
            "Install error: 0xe800801c (No code signature found.)",
            "Install error: 0xe8008029 (The code signature version is no longer supported.)",
            "Error: Developer API error 1100: Your session has expired. Please log in.",
            "Apple error -20209: This Apple Account has been locked for security reasons.",
            "",
        ] {
            assert!(!signing_blocked(words), "{words}");
        }
    }
}
