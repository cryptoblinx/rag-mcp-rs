//! Read-only RAG MCP server: one tool, `buscar(unidad, pregunta, limite)`, over streamable HTTP.
//!
//! Reads chunks through two Postgres search functions named in the deployment profile, on read-only
//! connections with a 5 s statement timeout. Everything that belongs to one install (units, forbidden
//! units, notices, the "unknown" marker, function names, embedding metadata) lives in the profile
//! (`RAG_PERFIL`, see `perfil.rs`). With a ceiling YAML (`RAG_TECHO`) the allowed units and the
//! excluded paths are fixed by the file, not by the request.

mod auditoria;
pub mod perfil;

pub use perfil::Perfil;

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{Context, anyhow};
use chrono::NaiveDate;
use regex::Regex;
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
        Tool,
    },
    service::RequestContext,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row, postgres::PgConnectOptions, postgres::PgPoolOptions};

pub const MAX_PREGUNTA: usize = 500;
pub const TROZOS_DEFECTO: i64 = 8;
pub const MAX_TROZOS: i64 = 10;
pub const MAX_TEXTO: usize = 3000;
const SEGUNDOS_EMBEDDING: u64 = 30;
const SEGUNDOS_CONSULTA: u64 = 5;
/// La llamada no cumple los límites; se devuelve el motivo, nunca un resultado.
#[derive(Debug, PartialEq, Eq)]
pub struct ConsultaInvalida(pub String);

/// Lo máximo que una instancia puede ver: unidades permitidas y patrones LIKE (`ruta#seccion`) que nunca devuelve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Techo {
    pub unidades: Vec<String>,
    pub excluir: Vec<String>,
}

// --- pure functions ---

/// Espacio en blanco tal como lo entiende `str.split()`/`str.strip()` de Python (incluye \x1c-\x1f).
fn es_blanco(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.splitlines()` de Python: corta en \n, \r\n, \r, \v, \f, \x1c-\x1e, \x85, \u2028 y \u2029.
fn lineas(texto: &str) -> Vec<&str> {
    let mut salida = Vec::new();
    let mut inicio = 0;
    let mut chars = texto.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let corte = matches!(
            c,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if corte {
            salida.push(&texto[inicio..i]);
            let mut fin = i + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|&(_, s)| s == '\n') {
                chars.next();
                fin += 1;
            }
            inicio = fin;
        }
    }
    if inicio < texto.len() {
        salida.push(&texto[inicio..]);
    }
    salida
}

fn recortar(texto: &str) -> &str {
    texto.trim_matches(es_blanco)
}

pub fn validar(
    perfil: &Perfil,
    unidad: &str,
    pregunta: &str,
    limite: i64,
    techo: Option<&Techo>,
) -> Result<(String, String, i64), ConsultaInvalida> {
    if !perfil.conoce(unidad) {
        let validas = match techo {
            Some(t) => t.unidades.join(", "),
            None => perfil.unidades.join(", "),
        };
        return Err(ConsultaInvalida(format!(
            "unidad desconocida; válidas: {validas}"
        )));
    }
    if techo.is_some_and(|t| !t.unidades.iter().any(|u| u == unidad)) {
        return Err(ConsultaInvalida(
            "unidad fuera del alcance de esta llave".into(),
        ));
    }
    let limpia = pregunta
        .split(es_blanco)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if limpia.is_empty() {
        return Err(ConsultaInvalida("pregunta vacía".into()));
    }
    if limpia.chars().count() > MAX_PREGUNTA {
        return Err(ConsultaInvalida(format!(
            "pregunta de más de {MAX_PREGUNTA} caracteres"
        )));
    }
    Ok((unidad.to_string(), limpia, limite.clamp(1, MAX_TROZOS)))
}

/// dato, desconocido (the whole section is marked) or mixto (some lines are), with the marked lines.
pub fn clasificar(
    marca: Option<&Regex>,
    seccion: &str,
    texto: &str,
) -> (&'static str, Vec<String>) {
    let limpias = |filtro: &dyn Fn(&str) -> bool| -> Vec<String> {
        lineas(texto)
            .into_iter()
            .filter(|l| filtro(l))
            .map(|l| recortar(l).to_string())
            .collect()
    };
    let Some(marca) = marca else {
        return ("dato", Vec::new());
    };
    if marca.is_match(seccion) {
        return ("desconocido", limpias(&|l| !recortar(l).is_empty()));
    }
    let marcadas = limpias(&|l| marca.is_match(l));
    (if marcadas.is_empty() { "dato" } else { "mixto" }, marcadas)
}

/// One row returned by the profile's search function.
#[derive(Debug, Clone)]
pub struct Fila {
    pub ruta: String,
    pub seccion: String,
    pub nivel: Option<String>,
    pub texto: String,
    pub metadatos: Option<Value>,
    pub nota_actualizada: Option<NaiveDate>,
    pub relevancia: f64,
}

/// `round(x, 5)` de Python: redondeo correcto del valor binario exacto.
fn redondear5(x: f64) -> f64 {
    format!("{x:.5}").parse().unwrap_or(x)
}

pub fn formatear(marca: Option<&Regex>, fila: &Fila) -> Value {
    let (estado, desconocido) = clasificar(marca, &fila.seccion, &fila.texto);
    json!({
        "fuente": {"archivo": fila.ruta, "seccion": fila.seccion},
        "actualizado": fila.nota_actualizada.map(|d| d.to_string()),
        "autoridad": fila.nivel,
        "estado": estado,
        "desconocido": desconocido,
        "texto": fila.texto.chars().take(MAX_TEXTO).collect::<String>(),
        "metadatos": fila.metadatos,
        "relevancia": redondear5(fila.relevancia),
    })
}

/// The profile's metadata for one embedding call, plus the unit and a fresh task id.
pub fn metadata_llamada(perfil: &Perfil, unidad: &str) -> Value {
    let mut meta = perfil.metadata.clone();
    meta.insert("unidad".into(), json!(unidad));
    meta.insert("tarea_id".into(), json!(uuid::Uuid::new_v4().to_string()));
    Value::Object(meta)
}

/// Representación de Python (`str()`) de un valor del YAML, para los mensajes de error.
fn como_texto(valor: &serde_norway::Value) -> String {
    match valor {
        serde_norway::Value::String(s) => s.clone(),
        serde_norway::Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        serde_norway::Value::Null => "None".into(),
        otro => serde_norway::to_string(otro)
            .map(|s| s.trim_end().to_string())
            .unwrap_or_default(),
    }
}

/// Reads the ceiling YAML. A broken file, an unknown unit or a forbidden one fails at startup; it never opens all.
pub fn cargar_techo(perfil: &Perfil, ruta: &Path) -> anyhow::Result<Techo> {
    let muestra = ruta.display();
    let texto =
        std::fs::read_to_string(ruta).map_err(|e| anyhow!("techo ilegible ({muestra}): {e}"))?;
    let datos: serde_norway::Value =
        serde_norway::from_str(&texto).map_err(|e| anyhow!("techo ilegible ({muestra}): {e}"))?;
    let unidades = match datos.get("unidades") {
        Some(serde_norway::Value::Sequence(lista)) if !lista.is_empty() => lista,
        _ => {
            return Err(anyhow!(
                "techo inválido ({muestra}): falta la lista 'unidades'"
            ));
        }
    };
    let excluir = match datos.get("excluir") {
        None | Some(serde_norway::Value::Null) => Vec::new(),
        Some(serde_norway::Value::Sequence(lista)) => lista.iter().map(como_texto).collect(),
        Some(_) => {
            return Err(anyhow!(
                "techo inválido ({muestra}): 'excluir' debe ser una lista"
            ));
        }
    };
    let unidades: Vec<String> = unidades.iter().map(como_texto).collect();
    let es_texto = |i: usize| datos["unidades"][i].is_string();
    let desconocidas: Vec<&str> = unidades
        .iter()
        .enumerate()
        .filter(|(i, u)| !es_texto(*i) || !perfil.conoce(u))
        .map(|(_, u)| u.as_str())
        .collect();
    if !desconocidas.is_empty() {
        return Err(anyhow!(
            "techo inválido ({muestra}): unidad desconocida {}",
            desconocidas.join(", ")
        ));
    }
    let prohibidas: Vec<&str> = unidades
        .iter()
        .map(String::as_str)
        .filter(|u| perfil.prohibidas.iter().any(|p| p == u))
        .collect();
    if !prohibidas.is_empty() {
        return Err(anyhow!(
            "techo inválido ({muestra}): unidad prohibida {}",
            prohibidas.join(", ")
        ));
    }
    Ok(Techo { unidades, excluir })
}

// --- red y base ---

pub struct Config {
    pub perfil: Perfil,
    pub gateway_url: String,
    pub llave: String,
    pub database_url: String,
    pub techo: Option<Techo>,
}

pub struct Rag {
    perfil: Perfil,
    techo: Option<Techo>,
    http: reqwest::Client,
    gateway_url: String,
    llave: String,
    base: PgPool,
    herramienta: Tool,
}

impl Rag {
    pub fn nuevo(config: Config) -> anyhow::Result<Self> {
        let opciones: PgConnectOptions = config
            .database_url
            .parse()
            .context("DATABASE_URL inválida")?;
        let opciones = opciones.options([
            ("default_transaction_read_only", "on".to_string()),
            ("statement_timeout", (SEGUNDOS_CONSULTA * 1000).to_string()),
        ]);
        let base = PgPoolOptions::new()
            .max_connections(4)
            .acquire_timeout(Duration::from_secs(SEGUNDOS_CONSULTA * 2))
            .idle_timeout(Duration::from_secs(60))
            .connect_lazy_with(opciones);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(SEGUNDOS_EMBEDDING))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let herramienta = herramienta_buscar(&config.perfil, config.techo.as_ref());
        Ok(Self {
            perfil: config.perfil,
            techo: config.techo,
            http,
            gateway_url: config.gateway_url.trim_end_matches('/').to_string(),
            llave: config.llave,
            base,
            herramienta,
        })
    }

    pub fn nombre(&self) -> &str {
        if self.techo.is_some() {
            &self.perfil.nombre_con_techo
        } else {
            &self.perfil.nombre
        }
    }

    pub fn perfil(&self) -> &Perfil {
        &self.perfil
    }

    async fn embeber(&self, pregunta: &str, unidad: &str) -> anyhow::Result<Vec<f64>> {
        let cuerpo = json!({
            "model": self.perfil.modelo_embedding,
            "input": [format!("search_query: {pregunta}")],
            "metadata": metadata_llamada(&self.perfil, unidad),
        });
        let respuesta: Value = self
            .http
            .post(format!("{}/v1/embeddings", self.gateway_url))
            .bearer_auth(&self.llave)
            .json(&cuerpo)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let vector = respuesta["data"][0]["embedding"]
            .as_array()
            .ok_or_else(|| anyhow!("el gateway no devolvió el embedding"))?;
        vector
            .iter()
            .map(|x| {
                x.as_f64()
                    .ok_or_else(|| anyhow!("embedding con un valor no numérico"))
            })
            .collect()
    }

    /// Con techo usa la búsqueda con exclusiones (aunque la lista esté vacía); sin él, la de siempre.
    async fn consultar(
        &self,
        unidad: &str,
        pregunta: &str,
        limite: i64,
        vector: &[f64],
    ) -> anyhow::Result<Vec<Fila>> {
        let vector = format!(
            "[{}]",
            vector
                .iter()
                .map(f64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        let limite = i32::try_from(limite)?;
        let columnas = "ruta, seccion, nivel, texto, metadatos, nota_actualizada, relevancia";
        let filas = match &self.techo {
            None => {
                sqlx::query(&format!(
                    "SELECT {columnas} FROM {}($1, $2::text::vector, $3, $4)",
                    self.perfil.funcion_buscar
                ))
                .bind(unidad)
                .bind(vector)
                .bind(pregunta)
                .bind(limite)
                .fetch_all(&self.base)
                .await?
            }
            Some(techo) => {
                sqlx::query(&format!(
                    "SELECT {columnas} FROM {}($1, $2::text::vector, $3, $4, $5::text[])",
                    self.perfil.funcion_buscar_con_techo
                ))
                .bind(unidad)
                .bind(vector)
                .bind(pregunta)
                .bind(limite)
                .bind(&techo.excluir)
                .fetch_all(&self.base)
                .await?
            }
        };
        filas
            .iter()
            .map(|f| {
                Ok(Fila {
                    ruta: f.try_get("ruta")?,
                    seccion: f.try_get("seccion")?,
                    nivel: f.try_get("nivel")?,
                    texto: f.try_get("texto")?,
                    metadatos: f.try_get("metadatos")?,
                    nota_actualizada: f.try_get("nota_actualizada")?,
                    relevancia: f.try_get("relevancia")?,
                })
            })
            .collect()
    }

    /// `buscar_en_rag`: una consulta inválida devuelve `{"error", "resultados": []}`; un fallo de red o de base, Err.
    pub async fn buscar(&self, unidad: &str, pregunta: &str, limite: i64) -> anyhow::Result<Value> {
        let (unidad, pregunta, limite) =
            match validar(&self.perfil, unidad, pregunta, limite, self.techo.as_ref()) {
                Ok(valida) => valida,
                Err(ConsultaInvalida(motivo)) => {
                    return Ok(json!({"error": motivo, "resultados": []}));
                }
            };
        let vector = self.embeber(&pregunta, &unidad).await?;
        let filas = self.consultar(&unidad, &pregunta, limite, &vector).await?;
        Ok(json!({
            "unidad": unidad,
            "estado": if filas.is_empty() { "desconocido" } else { "con_resultados" },
            "aviso": self.perfil.aviso_para(&unidad),
            "resultados": filas
                .iter()
                .map(|f| formatear(self.perfil.marca_desconocido.as_ref(), f))
                .collect::<Vec<_>>(),
        }))
    }
}

/// The tool as announced to the model: with a ceiling, it only names the units it may ask for.
pub fn herramienta_buscar(perfil: &Perfil, techo: Option<&Techo>) -> Tool {
    let unidades = match techo {
        Some(t) => t.unidades.join(", "),
        None => perfil.descripcion_unidades.clone(),
    };
    let primera = &perfil.descripcion;
    let descripcion = format!(
        "{primera}\n\n\
         unidad: {unidades}.\n\
         Devuelve trozos con fuente (archivo y sección), fecha de actualización y estado (dato, mixto o desconocido)."
    );
    let entrada = json!({
        "properties": {
            "unidad": {"title": "Unidad", "type": "string"},
            "pregunta": {"title": "Pregunta", "type": "string"},
            "limite": {"default": TROZOS_DEFECTO, "title": "Limite", "type": "integer"},
        },
        "required": ["unidad", "pregunta"],
        "title": "buscarArguments",
        "type": "object",
    });
    let salida =
        json!({"additionalProperties": true, "title": "buscarDictOutput", "type": "object"});
    let como_objeto = |v: Value| -> Arc<JsonObject> {
        match v {
            Value::Object(o) => Arc::new(o),
            _ => unreachable!("esquema fijo"),
        }
    };
    Tool::new("buscar", descripcion, como_objeto(entrada))
        .with_raw_output_schema(como_objeto(salida))
}

/// Los argumentos con la tolerancia de pydantic: `limite` puede llegar como número entero, 8.0 o "8".
fn leer_argumentos(argumentos: Option<&JsonObject>) -> Result<(String, String, i64), String> {
    let vacio = JsonObject::new();
    let argumentos = argumentos.unwrap_or(&vacio);
    let texto = |nombre: &str| match argumentos.get(nombre) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("{nombre}: Input should be a valid string")),
        None => Err(format!("{nombre}: Field required")),
    };
    let unidad = texto("unidad")?;
    let pregunta = texto("pregunta")?;
    let limite = match argumentos.get("limite") {
        None | Some(Value::Null) => TROZOS_DEFECTO,
        Some(Value::Number(n)) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i,
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 9e15 => f as i64,
            _ => return Err("limite: Input should be a valid integer".into()),
        },
        Some(Value::String(s)) => s
            .trim()
            .parse()
            .map_err(|_| "limite: Input should be a valid integer".to_string())?,
        Some(_) => return Err("limite: Input should be a valid integer".into()),
    };
    Ok((unidad, pregunta, limite))
}

#[derive(Clone)]
pub struct Servidor(pub Arc<Rag>);

impl ServerHandler for Servidor {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new(self.0.nombre(), env!("CARGO_PKG_VERSION")),
        )
    }

    async fn list_tools(
        &self,
        _peticion: Option<PaginatedRequestParams>,
        _contexto: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(vec![
            self.0.herramienta.clone(),
        ]))
    }

    fn get_tool(&self, nombre: &str) -> Option<Tool> {
        (nombre == "buscar").then(|| self.0.herramienta.clone())
    }

    async fn call_tool(
        &self,
        peticion: CallToolRequestParams,
        _contexto: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let error = |texto: String| CallToolResult::error(vec![ContentBlock::text(texto)]).into();
        if peticion.name != "buscar" {
            return Ok(error(format!("Unknown tool: {}", peticion.name)));
        }
        let con_techo = self.0.techo.is_some();
        let (unidad, pregunta, limite) = match leer_argumentos(peticion.arguments.as_ref()) {
            Ok(argumentos) => argumentos,
            Err(motivo) => {
                let mensaje = format!("Error executing tool buscar: {motivo}");
                auditoria::registrar(&auditoria::auditoria_argumentos_invalidos(
                    &mensaje, con_techo,
                ));
                return Ok(error(mensaje));
            }
        };
        let resultado = self.0.buscar(&unidad, &pregunta, limite).await;
        auditoria::registrar(&auditoria::auditoria_de(
            &resultado,
            &unidad,
            con_techo,
            &self.0.perfil.unidades,
        ));
        match resultado {
            Ok(valor) => Ok(CallToolResult::structured(valor).into()),
            Err(fallo) => {
                // No error text or raw unit: they may carry connection details or model text.
                // Details only with RUST_LOG=rag_mcp=debug, on purpose.
                tracing::warn!("buscar falló");
                tracing::debug!(error = %fallo, "detalle del fallo");
                Ok(error(format!("Error executing tool buscar: {fallo}")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn perfil() -> Perfil {
        Perfil::desde_yaml(perfil::EJEMPLO).unwrap()
    }

    fn marca() -> Option<Regex> {
        perfil().marca_desconocido
    }

    fn techo(unidades: &[&str], excluir: &[&str]) -> Techo {
        Techo {
            unidades: unidades.iter().map(|s| s.to_string()).collect(),
            excluir: excluir.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn escribir(dir: &tempfile::TempDir, texto: &str) -> std::path::PathBuf {
        let ruta = dir.path().join("techo.yaml");
        std::fs::write(&ruta, texto).unwrap();
        ruta
    }

    #[test]
    fn unidad_fuera_de_las_validas_se_rechaza() {
        assert!(validar(&perfil(), "privado", "algo", 5, None).is_err());
    }

    #[test]
    fn pregunta_vacia_o_larga_se_rechaza() {
        let p = perfil();
        assert!(validar(&p, "docs", "   ", 5, None).is_err());
        assert!(validar(&p, "docs", &"x".repeat(MAX_PREGUNTA + 1), 5, None).is_err());
        assert!(validar(&p, "docs", &"ñ".repeat(MAX_PREGUNTA), 5, None).is_ok());
    }

    #[test]
    fn pregunta_se_normaliza_como_split_de_python() {
        let p = perfil();
        assert_eq!(
            validar(&p, "docs", "  price \t of\n plan ", 5, None)
                .unwrap()
                .1,
            "price of plan"
        );
        assert_eq!(validar(&p, "docs", "a\u{1f}b", 5, None).unwrap().1, "a b");
    }

    #[test]
    fn limite_se_recorta_al_tope() {
        let p = perfil();
        assert_eq!(validar(&p, "docs", "x", 99, None).unwrap().2, MAX_TROZOS);
        assert_eq!(validar(&p, "docs", "x", 0, None).unwrap().2, 1);
        assert_eq!(validar(&p, "docs", "x", -3, None).unwrap().2, 1);
    }

    #[test]
    fn seccion_marcada_es_toda_desconocida() {
        let (estado, lineas) = clasificar(marca().as_ref(), "TODO", "- How many.\n- Who signs.");
        assert_eq!(estado, "desconocido");
        assert_eq!(lineas, ["- How many.", "- Who signs."]);
    }

    #[test]
    fn linea_marcada_hace_el_trozo_mixto() {
        let (estado, lineas) = clasificar(
            marca().as_ref(),
            "State",
            "There is a gateway.\r\nThe router is UNKNOWN.",
        );
        assert_eq!(estado, "mixto");
        assert_eq!(lineas, ["The router is UNKNOWN."]);
    }

    #[test]
    fn marca_dentro_de_otra_palabra_no_cuenta() {
        assert_eq!(
            clasificar(marca().as_ref(), "State", "UNKNOWNS no, XUNKNOWN no"),
            ("dato", vec![])
        );
    }

    #[test]
    fn sin_marca_en_el_perfil_todo_es_dato() {
        assert_eq!(clasificar(None, "TODO", "UNKNOWN"), ("dato", vec![]));
    }

    #[test]
    fn formatear_devuelve_fuente_fecha_y_relevancia_redondeada() {
        let salida = formatear(
            marca().as_ref(),
            &Fila {
                ruta: "notes/x.md".into(),
                seccion: "What".into(),
                nivel: Some("sheet".into()),
                texto: "Hello".into(),
                metadatos: Some(json!({"id": "x"})),
                nota_actualizada: NaiveDate::from_ymd_opt(2026, 10, 30),
                relevancia: 0.0312345,
            },
        );
        assert_eq!(
            salida["fuente"],
            json!({"archivo": "notes/x.md", "seccion": "What"})
        );
        assert_eq!(salida["actualizado"], "2026-10-30");
        assert_eq!(salida["autoridad"], "sheet");
        assert_eq!(salida["relevancia"], 0.03123);
        let claves: Vec<&str> = salida
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            claves,
            [
                "fuente",
                "actualizado",
                "autoridad",
                "estado",
                "desconocido",
                "texto",
                "metadatos",
                "relevancia"
            ]
        );
    }

    #[test]
    fn formatear_corta_el_texto_por_caracteres() {
        let fila = Fila {
            ruta: "a".into(),
            seccion: "b".into(),
            nivel: None,
            texto: "é".repeat(MAX_TEXTO + 10),
            metadatos: None,
            nota_actualizada: None,
            relevancia: 0.0,
        };
        let salida = formatear(None, &fila);
        assert_eq!(salida["texto"].as_str().unwrap().chars().count(), MAX_TEXTO);
        assert_eq!(salida["actualizado"], Value::Null);
    }

    #[test]
    fn metadata_del_perfil_mas_unidad_y_tarea_id() {
        let meta = metadata_llamada(&perfil(), "docs");
        assert_eq!(meta["agente"], "rag");
        assert_eq!(meta["unidad"], "docs");
        assert!(meta["tarea_id"].as_str().is_some_and(|t| t.len() == 36));
    }

    #[test]
    fn techo_rechaza_lo_que_no_es_suyo() {
        let p = perfil();
        let t = techo(&["docs", "sales"], &[]);
        for unidad in ["legal", "finance"] {
            let error = validar(&p, unidad, "x", 5, Some(&t)).unwrap_err();
            assert_eq!(error.0, "unidad fuera del alcance de esta llave");
        }
        assert_eq!(validar(&p, "sales", "x", 5, Some(&t)).unwrap().0, "sales");
        assert_eq!(validar(&p, "finance", "x", 5, None).unwrap().0, "finance");
    }

    #[test]
    fn unidad_desconocida_con_techo_solo_ensena_las_suyas() {
        let error = validar(&perfil(), "mars", "x", 5, Some(&techo(&["sales"], &[]))).unwrap_err();
        assert_eq!(error.0, "unidad desconocida; válidas: sales");
    }

    #[test]
    fn cargar_techo_lee_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = escribir(&dir, "unidades: [docs, sales]\nexcluir:\n  - 'a/b.md#%'\n");
        assert_eq!(
            cargar_techo(&perfil(), &ruta).unwrap(),
            techo(&["docs", "sales"], &["a/b.md#%"])
        );
    }

    #[test]
    fn cargar_techo_malformado_o_sin_unidades_falla() {
        let p = perfil();
        let dir = tempfile::tempdir().unwrap();
        assert!(cargar_techo(&p, &escribir(&dir, "unidades: [docs\n")).is_err());
        assert!(cargar_techo(&p, &escribir(&dir, "excluir: []\n")).is_err());
        assert!(cargar_techo(&p, &escribir(&dir, "unidades: []\n")).is_err());
        assert!(cargar_techo(&p, &escribir(&dir, "unidades: [docs]\nexcluir: algo\n")).is_err());
    }

    #[test]
    fn cargar_techo_con_unidad_desconocida_o_prohibida_falla() {
        let p = perfil();
        let dir = tempfile::tempdir().unwrap();
        let error = cargar_techo(&p, &escribir(&dir, "unidades: [docs, mars]\n")).unwrap_err();
        assert!(error.to_string().contains("mars"));
        let error = cargar_techo(&p, &escribir(&dir, "unidades: [docs, finance]\n")).unwrap_err();
        assert!(error.to_string().contains("prohibida finance"));
    }

    #[test]
    fn la_descripcion_con_techo_solo_nombra_sus_unidades() {
        let p = perfil();
        let con = herramienta_buscar(&p, Some(&techo(&["docs", "sales"], &[])));
        let descripcion = con.description.unwrap();
        assert!(descripcion.starts_with(&p.descripcion));
        assert!(descripcion.contains("unidad: docs, sales.\n"));
        assert!(!descripcion.contains("finance"));
        assert!(
            herramienta_buscar(&p, None)
                .description
                .unwrap()
                .contains("legal (public statutes)")
        );
    }

    #[test]
    fn argumentos_con_la_tolerancia_de_pydantic() {
        let leer = |v: Value| leer_argumentos(v.as_object());
        assert_eq!(
            leer(json!({"unidad": "docs", "pregunta": "p"})).unwrap().2,
            TROZOS_DEFECTO
        );
        assert_eq!(
            leer(json!({"unidad": "docs", "pregunta": "p", "limite": 3}))
                .unwrap()
                .2,
            3
        );
        assert_eq!(
            leer(json!({"unidad": "docs", "pregunta": "p", "limite": 3.0}))
                .unwrap()
                .2,
            3
        );
        assert_eq!(
            leer(json!({"unidad": "docs", "pregunta": "p", "limite": "4"}))
                .unwrap()
                .2,
            4
        );
        assert!(leer(json!({"unidad": "docs", "pregunta": "p", "limite": 3.5})).is_err());
        assert!(leer(json!({"pregunta": "p"})).is_err());
        assert!(leer(json!({"unidad": 1, "pregunta": "p"})).is_err());
    }

    #[test]
    fn lineas_como_splitlines_de_python() {
        assert_eq!(lineas("a\nb\r\nc\rd\u{2028}e\n"), ["a", "b", "c", "d", "e"]);
        assert_eq!(lineas(""), Vec::<&str>::new());
    }
}
