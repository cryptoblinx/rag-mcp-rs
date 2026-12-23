//! The deployment profile: everything that belongs to one install and not to the tool.
//!
//! Units, forbidden units, notices, the "unknown" marker, the SQL search functions and the
//! metadata sent with each embedding call are read once at startup from a YAML file
//! (`RAG_PROFILE`). The public crate ships only a generic example; each install keeps its own
//! profile private. A broken profile stops the server from starting: it never opens everything.
//! The 0.1 key names (Spanish) are still read as aliases.

use std::{collections::BTreeMap, path::Path, sync::LazyLock};

use anyhow::{Context, anyhow, bail};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};

static SQL_IDENTIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z_][a-z0-9_]*(\.[a-z_][a-z0-9_]*)?$").expect("fixed regex"));
static UNIT_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,63}$").expect("fixed regex"));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(alias = "unidades")]
    units: Vec<String>,
    #[serde(default, alias = "descripcion_unidades")]
    units_description: Option<String>,
    #[serde(default, alias = "prohibidas")]
    forbidden: Vec<String>,
    #[serde(alias = "descripcion")]
    description: String,
    #[serde(alias = "aviso")]
    notice: String,
    #[serde(default, alias = "avisos")]
    notices: BTreeMap<String, String>,
    #[serde(default, alias = "marca_desconocido")]
    unknown_marker: Option<String>,
    #[serde(alias = "funcion_buscar")]
    search_function: String,
    #[serde(alias = "funcion_buscar_con_techo")]
    ceiling_search_function: String,
    #[serde(default = "default_model", alias = "modelo_embedding")]
    embedding_model: String,
    #[serde(default)]
    metadata: Map<String, Value>,
    #[serde(default = "default_name", alias = "nombre")]
    name: String,
    #[serde(default = "default_ceiling_name", alias = "nombre_con_techo")]
    ceiling_name: String,
}

fn default_model() -> String {
    "embeddings".into()
}
fn default_name() -> String {
    "rag".into()
}
fn default_ceiling_name() -> String {
    "rag-ceiling".into()
}

/// One install's profile, validated.
#[derive(Debug, Clone)]
pub struct Profile {
    pub units: Vec<String>,
    pub units_description: String,
    pub forbidden: Vec<String>,
    pub description: String,
    pub notice: String,
    pub notices: BTreeMap<String, String>,
    pub unknown_marker: Option<Regex>,
    pub search_function: String,
    pub ceiling_search_function: String,
    pub embedding_model: String,
    pub metadata: Map<String, Value>,
    pub name: String,
    pub ceiling_name: String,
}

impl Profile {
    pub fn from_yaml(text: &str) -> anyhow::Result<Self> {
        let raw: Raw = serde_norway::from_str(text).context("unreadable profile")?;
        if raw.units.is_empty() {
            bail!("invalid profile: 'units' is empty");
        }
        if let Some(bad) = raw.units.iter().find(|u| !UNIT_NAME.is_match(u)) {
            bail!("invalid profile: unit name not allowed: {bad}");
        }
        let unknown: Vec<&str> = raw
            .forbidden
            .iter()
            .chain(raw.notices.keys())
            .filter(|u| !raw.units.contains(u))
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            bail!("invalid profile: unknown unit {}", unknown.join(", "));
        }
        for function in [&raw.search_function, &raw.ceiling_search_function] {
            if !SQL_IDENTIFIER.is_match(function) {
                bail!("invalid profile: SQL function not allowed: {function}");
            }
        }
        let unknown_marker = raw
            .unknown_marker
            .as_deref()
            .map(Regex::new)
            .transpose()
            .map_err(|e| anyhow!("invalid profile: unknown_marker: {e}"))?;
        let units_description = raw
            .units_description
            .unwrap_or_else(|| raw.units.join(", "));
        Ok(Self {
            units: raw.units,
            units_description,
            forbidden: raw.forbidden,
            description: raw.description,
            notice: raw.notice,
            notices: raw.notices,
            unknown_marker,
            search_function: raw.search_function,
            ceiling_search_function: raw.ceiling_search_function,
            embedding_model: raw.embedding_model,
            metadata: raw.metadata,
            name: raw.name,
            ceiling_name: raw.ceiling_name,
        })
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow!("unreadable profile ({}): {e}", path.display()))?;
        Self::from_yaml(&text)
    }

    pub fn knows(&self, unit: &str) -> bool {
        self.units.iter().any(|u| u == unit)
    }

    pub fn notice_for(&self, unit: &str) -> &str {
        self.notices.get(unit).unwrap_or(&self.notice)
    }
}

#[cfg(test)]
pub(crate) const EXAMPLE: &str = include_str!("../examples/profile.example.yaml");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_example_loads() {
        let p = Profile::from_yaml(EXAMPLE).unwrap();
        assert!(p.knows("docs"));
        assert_eq!(p.forbidden, ["finance"]);
        assert_ne!(p.notice_for("legal"), p.notice);
        assert_eq!(p.notice_for("docs"), p.notice);
    }

    #[test]
    fn old_key_names_load_the_same_profile() {
        let old = EXAMPLE
            .replace("\nunits:", "\nunidades:")
            .replace("\nunits_description:", "\ndescripcion_unidades:")
            .replace("\nforbidden:", "\nprohibidas:")
            .replace("\ndescription:", "\ndescripcion:")
            .replace("\nnotice:", "\naviso:")
            .replace("\nnotices:", "\navisos:")
            .replace("\nunknown_marker:", "\nmarca_desconocido:")
            .replace("\nsearch_function:", "\nfuncion_buscar:")
            .replace("\nceiling_search_function:", "\nfuncion_buscar_con_techo:")
            .replace("\nembedding_model:", "\nmodelo_embedding:")
            .replace("\nname:", "\nnombre:")
            .replace("\nceiling_name:", "\nnombre_con_techo:");
        assert_eq!(old.matches("funcion_buscar").count(), 2);
        assert_eq!(
            format!("{:?}", Profile::from_yaml(&old).unwrap()),
            format!("{:?}", Profile::from_yaml(EXAMPLE).unwrap())
        );
    }

    #[test]
    fn forbidden_unit_outside_the_list_fails() {
        let yaml = EXAMPLE.replace("forbidden: [finance]", "forbidden: [mars]");
        let error = Profile::from_yaml(&yaml).unwrap_err().to_string();
        assert!(error.contains("mars"));
    }

    #[test]
    fn sql_function_with_injection_fails() {
        let yaml = EXAMPLE.replace(
            "\nsearch_function: kb.search_documents",
            "\nsearch_function: \"kb.x(); DROP TABLE y; --\"",
        );
        assert_ne!(yaml, EXAMPLE);
        assert!(Profile::from_yaml(&yaml).is_err());
    }

    #[test]
    fn unknown_field_fails() {
        assert!(Profile::from_yaml(&format!("{EXAMPLE}\nextra: 1\n")).is_err());
    }

    #[test]
    fn no_units_fails() {
        assert!(Profile::from_yaml("units: []\ndescription: x\nnotice: x\nsearch_function: a\nceiling_search_function: b\n").is_err());
    }
}
