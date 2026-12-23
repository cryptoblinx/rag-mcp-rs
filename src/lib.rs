//! Read-only RAG MCP server: one tool, `search(unit, question, limit)`, over streamable HTTP.
//!
//! Reads chunks through two Postgres search functions named in the deployment profile, on read-only
//! connections with a 5 s statement timeout. Everything that belongs to one install (units, forbidden
//! units, notices, the "unknown" marker, function names, embedding metadata) lives in the profile
//! (`RAG_PROFILE`, see `profile.rs`). With a ceiling YAML (`RAG_CEILING`) the allowed units and the
//! excluded paths are fixed by the file, not by the request. The 0.1 tool, `buscar`, still answers (`legacy.rs`).

mod audit;
mod ceiling;
mod legacy;
pub mod profile;

pub use ceiling::Ceiling;
pub use profile::Profile;

use std::{fmt, sync::Arc, time::Duration};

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
use sqlx::{
    PgPool, Row,
    postgres::{PgConnectOptions, PgPoolOptions, PgRow},
};

pub const TOOL: &str = "search";
/// Argument names, in the order unit, question, limit.
const ARGUMENTS: [&str; 3] = ["unit", "question", "limit"];
pub const MAX_QUESTION: usize = 500;
pub const DEFAULT_CHUNKS: i64 = 8;
pub const MAX_CHUNKS: i64 = 10;
pub const MAX_TEXT: usize = 3000;
const EMBEDDING_SECONDS: u64 = 30;
const QUERY_SECONDS: u64 = 5;

/// The call does not meet the limits; the reason is returned, never a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidQuery {
    /// With the units that may be asked for, already joined.
    UnknownUnit(String),
    OutsideCeiling,
    EmptyQuestion,
    LongQuestion,
}

impl fmt::Display for InvalidQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownUnit(valid) => write!(f, "unknown unit; valid: {valid}"),
            Self::OutsideCeiling => write!(f, "unit out of reach for this key"),
            Self::EmptyQuestion => write!(f, "empty question"),
            Self::LongQuestion => write!(f, "question longer than {MAX_QUESTION} characters"),
        }
    }
}

// --- pure functions ---

/// Whitespace as Python's `str.split()`/`str.strip()` see it (includes \x1c-\x1f).
fn is_blank(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `str.splitlines()`: breaks at \n, \r\n, \r, \v, \f, \x1c-\x1e, \x85, \u2028 and \u2029.
fn lines(text: &str) -> Vec<&str> {
    let mut output = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let is_break = matches!(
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
        if is_break {
            output.push(&text[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
                chars.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        output.push(&text[start..]);
    }
    output
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(is_blank)
}

pub fn validate(
    profile: &Profile,
    unit: &str,
    question: &str,
    limit: i64,
    ceiling: Option<&Ceiling>,
) -> Result<(String, String, i64), InvalidQuery> {
    if !profile.knows(unit) {
        let valid = ceiling.map_or(&profile.units, |c| &c.units);
        return Err(InvalidQuery::UnknownUnit(valid.join(", ")));
    }
    if ceiling.is_some_and(|c| !c.allows(unit)) {
        return Err(InvalidQuery::OutsideCeiling);
    }
    let clean = question
        .split(is_blank)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return Err(InvalidQuery::EmptyQuestion);
    }
    if clean.chars().count() > MAX_QUESTION {
        return Err(InvalidQuery::LongQuestion);
    }
    Ok((unit.to_string(), clean, limit.clamp(1, MAX_CHUNKS)))
}

/// fact, unknown (the whole section is marked) or mixed (some lines are), with the marked lines.
pub fn classify(marker: Option<&Regex>, section: &str, text: &str) -> (&'static str, Vec<String>) {
    let clean = |keep: &dyn Fn(&str) -> bool| -> Vec<String> {
        lines(text)
            .into_iter()
            .filter(|l| keep(l))
            .map(|l| trimmed(l).to_string())
            .collect()
    };
    let Some(marker) = marker else {
        return ("fact", Vec::new());
    };
    if marker.is_match(section) {
        return ("unknown", clean(&|l| !trimmed(l).is_empty()));
    }
    let marked = clean(&|l| marker.is_match(l));
    (if marked.is_empty() { "fact" } else { "mixed" }, marked)
}

/// One row returned by the profile's search function.
#[derive(Debug, Clone)]
pub struct Chunk {
    pub path: String,
    pub section: String,
    pub level: Option<String>,
    pub text: String,
    pub metadata: Option<Value>,
    pub note_updated: Option<NaiveDate>,
    pub relevance: f64,
}

impl Chunk {
    /// By position, so that functions with the 0.1 column names keep working.
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            path: row.try_get(0)?,
            section: row.try_get(1)?,
            level: row.try_get(2)?,
            text: row.try_get(3)?,
            metadata: row.try_get(4)?,
            note_updated: row.try_get(5)?,
            relevance: row.try_get(6)?,
        })
    }
}

/// Python's `round(x, 5)`: correct rounding of the exact binary value.
fn round5(x: f64) -> f64 {
    format!("{x:.5}").parse().unwrap_or(x)
}

pub fn format_chunk(marker: Option<&Regex>, chunk: &Chunk) -> Value {
    let (status, unknown) = classify(marker, &chunk.section, &chunk.text);
    json!({
        "source": {"file": chunk.path, "section": chunk.section},
        "updated": chunk.note_updated.map(|d| d.to_string()),
        "authority": chunk.level,
        "status": status,
        "unknown": unknown,
        "text": chunk.text.chars().take(MAX_TEXT).collect::<String>(),
        "metadata": chunk.metadata,
        "relevance": round5(chunk.relevance),
    })
}

/// The profile's metadata for one embedding call, plus the unit and a fresh task id.
pub fn call_metadata(profile: &Profile, unit: &str) -> Value {
    let mut meta = profile.metadata.clone();
    meta.insert("unit".into(), json!(unit));
    meta.insert("task_id".into(), json!(uuid::Uuid::new_v4().to_string()));
    Value::Object(meta)
}

// --- network and database ---

pub struct Config {
    pub profile: Profile,
    pub gateway_url: String,
    pub key: String,
    pub database_url: String,
    pub ceiling: Option<Ceiling>,
}

pub struct Rag {
    profile: Profile,
    ceiling: Option<Ceiling>,
    http: reqwest::Client,
    gateway_url: String,
    key: String,
    pool: PgPool,
    tools: [Tool; 2],
}

impl Rag {
    pub fn new(config: Config) -> anyhow::Result<Self> {
        let options: PgConnectOptions = config
            .database_url
            .parse()
            .context("invalid DATABASE_URL")?;
        let options = options.options([
            ("default_transaction_read_only", "on".to_string()),
            ("statement_timeout", (QUERY_SECONDS * 1000).to_string()),
        ]);
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .acquire_timeout(Duration::from_secs(QUERY_SECONDS * 2))
            .idle_timeout(Duration::from_secs(60))
            .connect_lazy_with(options);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(EMBEDDING_SECONDS))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let ceiling = config.ceiling.as_ref();
        let tools = [
            search_tool(&config.profile, ceiling),
            legacy::tool(&config.profile, ceiling),
        ];
        Ok(Self {
            profile: config.profile,
            ceiling: config.ceiling,
            http,
            gateway_url: config.gateway_url.trim_end_matches('/').to_string(),
            key: config.key,
            pool,
            tools,
        })
    }

    pub fn name(&self) -> &str {
        if self.ceiling.is_some() {
            &self.profile.ceiling_name
        } else {
            &self.profile.name
        }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    async fn embed(&self, question: &str, unit: &str) -> anyhow::Result<Vec<f64>> {
        let body = json!({
            "model": self.profile.embedding_model,
            "input": [format!("search_query: {question}")],
            "metadata": call_metadata(&self.profile, unit),
        });
        let response: Value = self
            .http
            .post(format!("{}/v1/embeddings", self.gateway_url))
            .bearer_auth(&self.key)
            .json(&body)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let vector = response["data"][0]["embedding"]
            .as_array()
            .ok_or_else(|| anyhow!("the gateway returned no embedding"))?;
        vector
            .iter()
            .map(|x| {
                x.as_f64()
                    .ok_or_else(|| anyhow!("embedding with a value that is not a number"))
            })
            .collect()
    }

    /// With a ceiling it uses the search with exclusions (even if the list is empty); without one, the plain search.
    async fn query(
        &self,
        unit: &str,
        question: &str,
        limit: i64,
        vector: &[f64],
    ) -> anyhow::Result<Vec<Chunk>> {
        let numbers: Vec<String> = vector.iter().map(f64::to_string).collect();
        let vector = format!("[{}]", numbers.join(", "));
        let limit = i32::try_from(limit)?;
        let sql = match &self.ceiling {
            None => format!(
                "SELECT * FROM {}($1, $2::text::vector, $3, $4)",
                self.profile.search_function
            ),
            Some(_) => format!(
                "SELECT * FROM {}($1, $2::text::vector, $3, $4, $5::text[])",
                self.profile.ceiling_search_function
            ),
        };
        let mut query = sqlx::query(&sql)
            .bind(unit)
            .bind(vector)
            .bind(question)
            .bind(limit);
        if let Some(ceiling) = &self.ceiling {
            query = query.bind(&ceiling.exclude);
        }
        let rows = query.fetch_all(&self.pool).await?;
        Ok(rows.iter().map(Chunk::from_row).collect::<Result<_, _>>()?)
    }

    /// The outer error is a failure of the network or the database; the inner one, a query that is not allowed.
    pub async fn search(
        &self,
        unit: &str,
        question: &str,
        limit: i64,
    ) -> anyhow::Result<Result<Value, InvalidQuery>> {
        let (unit, question, limit) =
            match validate(&self.profile, unit, question, limit, self.ceiling.as_ref()) {
                Ok(valid) => valid,
                Err(invalid) => return Ok(Err(invalid)),
            };
        let vector = self.embed(&question, &unit).await?;
        let chunks = self.query(&unit, &question, limit, &vector).await?;
        let marker = self.profile.unknown_marker.as_ref();
        Ok(Ok(json!({
            "unit": unit,
            "status": if chunks.is_empty() { "unknown" } else { "has_results" },
            "notice": self.profile.notice_for(&unit),
            "results": chunks.iter().map(|c| format_chunk(marker, c)).collect::<Vec<_>>(),
        })))
    }
}

fn search_tool(profile: &Profile, ceiling: Option<&Ceiling>) -> Tool {
    build_tool(
        TOOL,
        ARGUMENTS,
        profile,
        ceiling,
        "Returns chunks with their source (file and section), the date they were updated and a status (fact, mixed or unknown).",
    )
}

fn capitalized(name: &str) -> String {
    let (first, rest) = name.split_at(1);
    first.to_uppercase() + rest
}

/// The tool as announced to the model: with a ceiling, it only names the units it may ask for.
fn build_tool(
    name: &'static str,
    arguments: [&str; 3],
    profile: &Profile,
    ceiling: Option<&Ceiling>,
    returns: &str,
) -> Tool {
    let units = ceiling.map_or_else(|| profile.units_description.clone(), |c| c.units.join(", "));
    let [unit, question, limit] = arguments;
    let description = format!("{}\n\n{unit}: {units}.\n{returns}", profile.description);
    let input = json!({
        "properties": {
            unit: {"title": capitalized(unit), "type": "string"},
            question: {"title": capitalized(question), "type": "string"},
            limit: {"default": DEFAULT_CHUNKS, "title": capitalized(limit), "type": "integer"},
        },
        "required": [unit, question],
        "title": format!("{name}Arguments"),
        "type": "object",
    });
    let output = json!({"additionalProperties": true, "title": format!("{name}DictOutput"), "type": "object"});
    let as_object = |v: Value| -> Arc<JsonObject> {
        match v {
            Value::Object(o) => Arc::new(o),
            _ => unreachable!("fixed schema"),
        }
    };
    Tool::new(name, description, as_object(input)).with_raw_output_schema(as_object(output))
}

/// The arguments with pydantic's tolerance: the limit may arrive as an integer, 8.0 or "8".
fn read_arguments(
    names: [&str; 3],
    arguments: Option<&JsonObject>,
) -> Result<(String, String, i64), String> {
    let empty = JsonObject::new();
    let arguments = arguments.unwrap_or(&empty);
    let [unit, question, limit] = names;
    let text = |name: &str| match arguments.get(name) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("{name}: Input should be a valid string")),
        None => Err(format!("{name}: Field required")),
    };
    let (unit, question) = (text(unit)?, text(question)?);
    let not_an_integer = || format!("{limit}: Input should be a valid integer");
    let number = match arguments.get(limit) {
        None | Some(Value::Null) => DEFAULT_CHUNKS,
        Some(Value::Number(n)) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i,
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 9e15 => f as i64,
            _ => return Err(not_an_integer()),
        },
        Some(Value::String(s)) => s.trim().parse().map_err(|_| not_an_integer())?,
        Some(_) => return Err(not_an_integer()),
    };
    Ok((unit, question, number))
}

#[derive(Clone)]
pub struct Server(pub Arc<Rag>);

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new(self.0.name(), env!("CARGO_PKG_VERSION")),
        )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.0.tools.to_vec()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.0.tools.iter().find(|t| t.name == name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let error = |text: String| CallToolResult::error(vec![ContentBlock::text(text)]).into();
        let (tool, names) = match request.name.as_ref() {
            TOOL => (TOOL, ARGUMENTS),
            legacy::TOOL => (legacy::TOOL, legacy::ARGUMENTS),
            other => return Ok(error(format!("Unknown tool: {other}"))),
        };
        let is_legacy = tool == legacy::TOOL;
        let has_ceiling = self.0.ceiling.is_some();
        let (unit, question, limit) = match read_arguments(names, request.arguments.as_ref()) {
            Ok(arguments) => arguments,
            Err(reason) => {
                let message = format!("Error executing tool {tool}: {reason}");
                audit::record(&audit::audit_invalid_arguments(tool, &message, has_ceiling));
                return Ok(error(message));
            }
        };
        let result = self.0.search(&unit, &question, limit).await.map(|answer| {
            answer.unwrap_or_else(|invalid| {
                let reason = if is_legacy {
                    legacy::reason(&invalid)
                } else {
                    invalid.to_string()
                };
                json!({"error": reason, "results": []})
            })
        });
        let chunks = result
            .as_ref()
            .ok()
            .and_then(|answer| answer["results"].as_array())
            .map_or(0, Vec::len);
        let result = result.map(|answer| {
            if is_legacy {
                legacy::answer(answer)
            } else {
                answer
            }
        });
        audit::record(&audit::audit_of(
            tool,
            &result,
            chunks,
            &unit,
            has_ceiling,
            &self.0.profile.units,
        ));
        match result {
            Ok(answer) => Ok(CallToolResult::structured(answer).into()),
            Err(failure) => {
                // No error text or raw unit: they may carry connection details or model text.
                // Details only with RUST_LOG=rag_mcp=debug, on purpose.
                tracing::warn!("search failed");
                tracing::debug!(error = %failure, "failure detail");
                Ok(error(format!("Error executing tool {tool}: {failure}")))
            }
        }
    }
}

#[cfg(test)]
mod tests;
