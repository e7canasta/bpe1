//! URL serde helper — parse/format `url::Url` in TOML.

use serde::{de, Deserialize, Deserializer, Serializer};

// Used via #[serde(deserialize_with/serialize_with)] — proc-macro expansion
// is invisible to the compiler.
#[allow(dead_code)]
pub fn deserialize<'de, D>(d: D) -> Result<url::Url, D::Error>
where
    D: Deserializer<'de>,
{
    let s = String::deserialize(d)?;
    url::Url::parse(&s).map_err(de::Error::custom)
}

#[allow(dead_code)]
pub fn serialize<S>(url: &url::Url, s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    s.serialize_str(url.as_str())
}
