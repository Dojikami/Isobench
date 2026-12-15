//! Reject ambiguous objects, including nested method payloads and role bindings.
//! Walk keys before typed decoding so neither a map nor Value can overwrite one.
use serde::de::{self, Deserialize, DeserializeOwned, Deserializer, MapAccess, SeqAccess, Visitor};
use std::{collections::BTreeSet, fmt};

struct Unique;

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Unique)
    }
}
impl<'de> Visitor<'de> for Unique {
    type Value = Unique;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unambiguous JSON")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key) {
                return Err(de::Error::custom("duplicate field"));
            }
            map.next_value::<Unique>()?;
        }
        Ok(Unique)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<Unique>()?.is_some() {}
        Ok(Unique)
    }
    fn visit_str<E>(self, _: &str) -> Result<Unique, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Unique, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Unique, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Unique, E> {
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Unique, E> {
        Ok(self)
    }
    fn visit_unit<E>(self) -> Result<Unique, E> {
        Ok(self)
    }
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice::<Unique>(bytes)?;
    serde_json::from_slice(bytes)
}

#[test]
fn nested_and_escaped_duplicates_fail() {
    assert!(decode::<serde_json::Value>(br#"[{"x":0,"\u0078":1}]"#).is_err());
}
