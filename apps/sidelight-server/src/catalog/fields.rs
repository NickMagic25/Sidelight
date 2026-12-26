//! Project Info.plist onto the five public strings used by the library,
//! and the name of the app's program.
//! Unknown arrays and dictionaries are discarded as they are read. A plain
//! derived struct would recursively deserialize ignored data without a depth
//! limit, even if none of it ever appears in the response.
use serde::{
    Deserialize, Deserializer,
    de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor},
};
use std::fmt;

#[derive(Default)]
pub(super) struct Fields {
    pub bundle: Option<String>,
    pub display: Option<String>,
    pub name: Option<String>,
    pub build: Option<String>,
    pub version: Option<String>,
    pub program: Option<String>,
}

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_map(Self::default())
    }
}

impl<'de> Visitor<'de> for Fields {
    type Value = Self;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an Info.plist dictionary")
    }
    fn visit_map<M: MapAccess<'de>>(mut self, mut map: M) -> Result<Self, M::Error> {
        while let Some(key) = map.next_key::<String>()? {
            let slot = match key.as_str() {
                "CFBundleIdentifier" => &mut self.bundle,
                "CFBundleDisplayName" => &mut self.display,
                "CFBundleName" => &mut self.name,
                "CFBundleVersion" => &mut self.build,
                "CFBundleShortVersionString" => &mut self.version,
                "CFBundleExecutable" => &mut self.program,
                _ => {
                    map.next_value_seed(Discard(32))?;
                    continue;
                }
            };
            if slot.is_some() {
                return Err(M::Error::custom("duplicate Info.plist field"));
            }
            let text: String = map.next_value()?;
            if text.len() > 1024 {
                return Err(M::Error::custom("oversized Info.plist field"));
            }
            *slot = Some(text);
        }
        Ok(self)
    }
}

#[derive(Copy, Clone)]
struct Discard(u8);
impl<'de> DeserializeSeed<'de> for Discard {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        let depth = self
            .0
            .checked_sub(1)
            .ok_or_else(|| D::Error::custom("Info.plist nesting limit"))?;
        de.deserialize_any(Discard(depth))
    }
}

impl<'de> Visitor<'de> for Discard {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plist value")
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        while seq.next_element_seed(self)?.is_some() {}
        Ok(())
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        while map.next_entry_seed(self, self)?.is_some() {}
        Ok(())
    }
    fn visit_bool<E: Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E: Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E: Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E: Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E: Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
}
