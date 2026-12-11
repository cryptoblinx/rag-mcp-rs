//! The deployment profile: everything that belongs to one install and not to the tool.
//!
//! Units, forbidden units, notices, the "unknown" marker, the SQL search functions and the
//! metadata sent with each embedding call are read once at startup from a YAML file
//! (`RAG_PERFIL`). The public crate ships only a generic example; each install keeps its own
//! profile private. A broken profile stops the server from starting: it never opens everything.

use std::{collections::BTreeMap, path::Path, sync::LazyLock};

use anyhow::{Context, anyhow, bail};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};

static IDENTIFICADOR_SQL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z_][a-z0-9_]*(\.[a-z_][a-z0-9_]*)?$").expect("regex fija"));
static NOMBRE_UNIDAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,63}$").expect("regex fija"));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Crudo {
    unidades: Vec<String>,
    #[serde(default)]
    descripcion_unidades: Option<String>,
    #[serde(default)]
    prohibidas: Vec<String>,
    descripcion: String,
    aviso: String,
    #[serde(default)]
    avisos: BTreeMap<String, String>,
    #[serde(default)]
    marca_desconocido: Option<String>,
    funcion_buscar: String,
    funcion_buscar_con_techo: String,
    #[serde(default = "modelo_por_defecto")]
    modelo_embedding: String,
    #[serde(default)]
    metadata: Map<String, Value>,
    #[serde(default = "nombre_por_defecto")]
    nombre: String,
    #[serde(default = "nombre_con_techo_por_defecto")]
    nombre_con_techo: String,
}

fn modelo_por_defecto() -> String {
    "embeddings".into()
}
fn nombre_por_defecto() -> String {
    "rag".into()
}
fn nombre_con_techo_por_defecto() -> String {
    "rag-ceiling".into()
}

/// One install's profile, validated.
#[derive(Debug, Clone)]
pub struct Perfil {
    pub unidades: Vec<String>,
    pub descripcion_unidades: String,
    pub prohibidas: Vec<String>,
    pub descripcion: String,
    pub aviso: String,
    pub avisos: BTreeMap<String, String>,
    pub marca_desconocido: Option<Regex>,
    pub funcion_buscar: String,
    pub funcion_buscar_con_techo: String,
    pub modelo_embedding: String,
    pub metadata: Map<String, Value>,
    pub nombre: String,
    pub nombre_con_techo: String,
}

impl Perfil {
    pub fn desde_yaml(texto: &str) -> anyhow::Result<Self> {
        let c: Crudo = serde_norway::from_str(texto).context("perfil ilegible")?;
        if c.unidades.is_empty() {
            bail!("perfil inválido: 'unidades' está vacía");
        }
        if let Some(mala) = c.unidades.iter().find(|u| !NOMBRE_UNIDAD.is_match(u)) {
            bail!("perfil inválido: nombre de unidad no permitido: {mala}");
        }
        let desconocidas: Vec<&str> = c
            .prohibidas
            .iter()
            .chain(c.avisos.keys())
            .filter(|u| !c.unidades.contains(u))
            .map(String::as_str)
            .collect();
        if !desconocidas.is_empty() {
            bail!(
                "perfil inválido: unidad desconocida {}",
                desconocidas.join(", ")
            );
        }
        for funcion in [&c.funcion_buscar, &c.funcion_buscar_con_techo] {
            if !IDENTIFICADOR_SQL.is_match(funcion) {
                bail!("perfil inválido: función SQL no permitida: {funcion}");
            }
        }
        let marca_desconocido = c
            .marca_desconocido
            .as_deref()
            .map(Regex::new)
            .transpose()
            .map_err(|e| anyhow!("perfil inválido: marca_desconocido: {e}"))?;
        let descripcion_unidades = c
            .descripcion_unidades
            .unwrap_or_else(|| c.unidades.join(", "));
        Ok(Self {
            unidades: c.unidades,
            descripcion_unidades,
            prohibidas: c.prohibidas,
            descripcion: c.descripcion,
            aviso: c.aviso,
            avisos: c.avisos,
            marca_desconocido,
            funcion_buscar: c.funcion_buscar,
            funcion_buscar_con_techo: c.funcion_buscar_con_techo,
            modelo_embedding: c.modelo_embedding,
            metadata: c.metadata,
            nombre: c.nombre,
            nombre_con_techo: c.nombre_con_techo,
        })
    }

    pub fn cargar(ruta: &Path) -> anyhow::Result<Self> {
        let texto = std::fs::read_to_string(ruta)
            .map_err(|e| anyhow!("perfil ilegible ({}): {e}", ruta.display()))?;
        Self::desde_yaml(&texto)
    }

    pub fn conoce(&self, unidad: &str) -> bool {
        self.unidades.iter().any(|u| u == unidad)
    }

    pub fn aviso_para(&self, unidad: &str) -> &str {
        self.avisos.get(unidad).unwrap_or(&self.aviso)
    }
}

#[cfg(test)]
pub(crate) const EJEMPLO: &str = include_str!("../examples/perfil.example.yaml");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_ejemplo_publico_carga() {
        let p = Perfil::desde_yaml(EJEMPLO).unwrap();
        assert!(p.conoce("docs"));
        assert_eq!(p.prohibidas, ["finance"]);
        assert_ne!(p.aviso_para("legal"), p.aviso);
        assert_eq!(p.aviso_para("docs"), p.aviso);
    }

    #[test]
    fn prohibida_fuera_de_las_unidades_falla() {
        let yaml = EJEMPLO.replace("prohibidas: [finance]", "prohibidas: [marte]");
        let error = Perfil::desde_yaml(&yaml).unwrap_err().to_string();
        assert!(error.contains("marte"));
    }

    #[test]
    fn funcion_sql_con_inyeccion_falla() {
        let yaml = EJEMPLO.replace(
            "funcion_buscar: kb.search_documents",
            "funcion_buscar: \"kb.x(); DROP TABLE y; --\"",
        );
        assert!(Perfil::desde_yaml(&yaml).is_err());
    }

    #[test]
    fn campo_desconocido_falla() {
        assert!(Perfil::desde_yaml(&format!("{EJEMPLO}\nsobrante: 1\n")).is_err());
    }

    #[test]
    fn sin_unidades_falla() {
        assert!(Perfil::desde_yaml("unidades: []\ndescripcion: x\naviso: x\nfuncion_buscar: a\nfuncion_buscar_con_techo: b\n").is_err());
    }
}
