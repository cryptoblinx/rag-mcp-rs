//! The ceiling: the most one instance can see, fixed by a file (`RAG_CEILING`) and not by the request.

use std::path::Path;

use anyhow::anyhow;
use serde_norway::Value;

use crate::Profile;

/// Any other key fails: a typo would silently leave the exclusions out.
const KEYS: [&str; 4] = ["units", "exclude", "unidades", "excluir"];

/// Allowed units and LIKE patterns (`path#section`) that are never returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ceiling {
    pub units: Vec<String>,
    pub exclude: Vec<String>,
}

/// Python's `str()` of a YAML value, for the error messages.
fn as_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Null => "None".into(),
        other => serde_norway::to_string(other)
            .map(|s| s.trim_end().to_string())
            .unwrap_or_default(),
    }
}

impl Ceiling {
    /// A broken file, an unknown unit or a forbidden one fails at startup; it never opens everything.
    /// The 0.1 keys (`unidades`, `excluir`) are still read. Both spellings of one key at once is an error:
    /// half-read exclusions would open what the file meant to close.
    pub fn load(profile: &Profile, path: &Path) -> anyhow::Result<Self> {
        let shown = path.display();
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow!("unreadable ceiling ({shown}): {e}"))?;
        let data: Value = serde_norway::from_str(&text)
            .map_err(|e| anyhow!("unreadable ceiling ({shown}): {e}"))?;
        if let Value::Mapping(map) = &data {
            let known = |k: &Value| k.as_str().is_some_and(|name| KEYS.contains(&name));
            if let Some(key) = map.keys().find(|k| !known(k)) {
                return Err(anyhow!(
                    "invalid ceiling ({shown}): unknown key {}",
                    as_text(key)
                ));
            }
        }
        let field = |new: &str, old: &str| match (data.get(new), data.get(old)) {
            (Some(_), Some(_)) => Err(anyhow!(
                "invalid ceiling ({shown}): '{new}' and '{old}' are the same key"
            )),
            (a, b) => Ok(a.or(b)),
        };
        let units = match field("units", "unidades")? {
            Some(Value::Sequence(list)) if !list.is_empty() => list,
            _ => {
                return Err(anyhow!(
                    "invalid ceiling ({shown}): the 'units' list is missing"
                ));
            }
        };
        let exclude = match field("exclude", "excluir")? {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Sequence(list)) => list.iter().map(as_text).collect(),
            Some(_) => {
                return Err(anyhow!(
                    "invalid ceiling ({shown}): 'exclude' must be a list"
                ));
            }
        };
        let unknown: Vec<String> = units
            .iter()
            .filter(|u| !u.as_str().is_some_and(|name| profile.knows(name)))
            .map(as_text)
            .collect();
        if !unknown.is_empty() {
            return Err(anyhow!(
                "invalid ceiling ({shown}): unknown unit {}",
                unknown.join(", ")
            ));
        }
        let units: Vec<String> = units.iter().map(as_text).collect();
        let forbidden: Vec<&str> = units
            .iter()
            .map(String::as_str)
            .filter(|u| profile.forbidden.iter().any(|f| f == u))
            .collect();
        if !forbidden.is_empty() {
            return Err(anyhow!(
                "invalid ceiling ({shown}): forbidden unit {}",
                forbidden.join(", ")
            ));
        }
        Ok(Self { units, exclude })
    }

    pub fn allows(&self, unit: &str) -> bool {
        self.units.iter().any(|u| u == unit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> anyhow::Result<Ceiling> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ceiling.yaml");
        std::fs::write(&path, text).unwrap();
        Ceiling::load(&Profile::from_yaml(crate::profile::EXAMPLE).unwrap(), &path)
    }

    #[test]
    fn reads_the_yaml_under_both_names() {
        let expected = Ceiling {
            units: vec!["docs".into(), "sales".into()],
            exclude: vec!["a/b.md#%".into()],
        };
        assert_eq!(
            load("units: [docs, sales]\nexclude:\n  - 'a/b.md#%'\n").unwrap(),
            expected
        );
        assert_eq!(
            load("unidades: [docs, sales]\nexcluir:\n  - 'a/b.md#%'\n").unwrap(),
            expected
        );
    }

    #[test]
    fn both_spellings_of_one_key_fail() {
        assert!(load("units: [docs]\nunidades: [sales]\n").is_err());
        assert!(load("units: [docs]\nexclude: []\nexcluir: ['a#%']\n").is_err());
    }

    #[test]
    fn mistyped_key_fails() {
        let error = load("units: [docs]\nexclud: ['a#%']\n").unwrap_err();
        assert!(error.to_string().contains("unknown key exclud"));
    }

    #[test]
    fn malformed_or_without_units_fails() {
        for text in [
            "units: [docs\n",
            "exclude: []\n",
            "units: []\n",
            "units: [docs]\nexclude: something\n",
        ] {
            assert!(load(text).is_err(), "{text}");
        }
    }

    #[test]
    fn unknown_or_forbidden_unit_fails() {
        let error = load("units: [docs, mars]\n").unwrap_err();
        assert!(error.to_string().contains("mars"));
        let error = load("units: [docs, finance]\n").unwrap_err();
        assert!(error.to_string().contains("forbidden unit finance"));
    }
}
