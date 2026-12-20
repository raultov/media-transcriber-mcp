//! The `replacements` tool argument, before it is validated into rules.

use anyhow::Result;
use std::collections::BTreeMap;

use crate::audio::replacements::Replacements;

/// The `replacements` tool argument: `{ "<wrong>": "<right>", ... }`.
///
/// A newtype rather than a bare map because the tool-schema derive only
/// understands plain types; it calls [`Self::json_schema`] for this one.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(transparent)]
pub struct ReplacementMap(pub BTreeMap<String, String>);

impl ReplacementMap {
    /// JSON schema of the argument: an object whose values are strings.
    pub fn json_schema() -> serde_json::Map<String, serde_json::Value> {
        let mut map = serde_json::Map::new();
        map.insert("type".to_string(), "object".into());
        map.insert(
            "additionalProperties".to_string(),
            serde_json::json!({ "type": "string" }),
        );
        map
    }

    /// Validates the map into rules ready to apply.
    pub fn compile(&self) -> Result<Replacements> {
        Replacements::new(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_replacement_map_deserializes_from_an_object() {
        let map: ReplacementMap =
            serde_json::from_value(serde_json::json!({ "Not.cafeta": "knot.kz" })).unwrap();
        assert_eq!(map.0.get("Not.cafeta").map(String::as_str), Some("knot.kz"));
        assert_eq!(ReplacementMap::json_schema()["type"], "object");
    }

    #[test]
    fn test_compile_validates_the_map() {
        let map: ReplacementMap =
            serde_json::from_value(serde_json::json!({ "Not.cafeta": "knot.kz" })).unwrap();
        assert_eq!(map.compile().unwrap().apply("Not.cafeta"), "knot.kz");
        let empty_key = ReplacementMap([(String::new(), "x".to_string())].into());
        assert!(empty_key.compile().is_err());
    }
}
