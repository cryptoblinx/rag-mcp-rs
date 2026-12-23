//! The 0.1 contract: the tool `buscar(unidad, pregunta, limite)` and its Spanish answer, kept while callers move
//! to `search`. Everything old lives in this file, so dropping it is deleting it and its uses.

use rmcp::model::Tool;
use serde_json::{Map, Value};

use crate::{Ceiling, InvalidQuery, MAX_QUESTION, Profile, build_tool};

pub const TOOL: &str = "buscar";
/// Argument names, in the order unit, question, limit.
pub const ARGUMENTS: [&str; 3] = ["unidad", "pregunta", "limite"];

const KEYS: [(&str, &str); 13] = [
    ("unit", "unidad"),
    ("notice", "aviso"),
    ("results", "resultados"),
    ("status", "estado"),
    ("source", "fuente"),
    ("file", "archivo"),
    ("section", "seccion"),
    ("updated", "actualizado"),
    ("authority", "autoridad"),
    ("unknown", "desconocido"),
    ("text", "texto"),
    ("metadata", "metadatos"),
    ("relevance", "relevancia"),
];
const STATUSES: [(&str, &str); 4] = [
    ("has_results", "con_resultados"),
    ("fact", "dato"),
    ("mixed", "mixto"),
    ("unknown", "desconocido"),
];

fn old_name(pairs: &[(&str, &str)], name: &str) -> String {
    let found = pairs.iter().find(|(new, _)| *new == name);
    found.map_or(name, |(_, old)| old).to_string()
}

/// A `search` answer with the old names. What the chunk itself stores (`metadata`) passes through untouched.
pub fn answer(new: Value) -> Value {
    match new {
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| {
                    let value = match (key.as_str(), value) {
                        ("status", Value::String(s)) => Value::String(old_name(&STATUSES, &s)),
                        ("metadata", kept) => kept,
                        (_, other) => answer(other),
                    };
                    (old_name(&KEYS, &key), value)
                })
                .collect::<Map<_, _>>(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(answer).collect()),
        other => other,
    }
}

pub fn reason(invalid: &InvalidQuery) -> String {
    match invalid {
        InvalidQuery::UnknownUnit(valid) => format!("unidad desconocida; válidas: {valid}"),
        InvalidQuery::OutsideCeiling => "unidad fuera del alcance de esta llave".into(),
        InvalidQuery::EmptyQuestion => "pregunta vacía".into(),
        InvalidQuery::LongQuestion => format!("pregunta de más de {MAX_QUESTION} caracteres"),
    }
}

pub fn tool(profile: &Profile, ceiling: Option<&Ceiling>) -> Tool {
    build_tool(
        TOOL,
        ARGUMENTS,
        profile,
        ceiling,
        "Devuelve trozos con fuente (archivo y sección), fecha de actualización y estado (dato, mixto o desconocido).",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answer_has_the_old_names_in_the_old_order() {
        let new = json!({
            "unit": "docs", "status": "has_results", "notice": "n",
            "results": [{
                "source": {"file": "x.md", "section": "status"}, "updated": null, "authority": "record",
                "status": "mixed", "unknown": ["unknown"], "text": "source",
                "metadata": {"status": "unknown", "source": {"file": 1}}, "relevance": 0.5,
            }],
        });
        let old = json!({
            "unidad": "docs", "estado": "con_resultados", "aviso": "n",
            "resultados": [{
                "fuente": {"archivo": "x.md", "seccion": "status"}, "actualizado": null, "autoridad": "record",
                "estado": "mixto", "desconocido": ["unknown"], "texto": "source",
                "metadatos": {"status": "unknown", "source": {"file": 1}}, "relevancia": 0.5,
            }],
        });
        assert_eq!(answer(new).to_string(), old.to_string());
    }

    #[test]
    fn rejected_query_keeps_its_shape() {
        let new = json!({"error": reason(&InvalidQuery::EmptyQuestion), "results": []});
        assert_eq!(
            answer(new).to_string(),
            json!({"error": "pregunta vacía", "resultados": []}).to_string()
        );
    }
}
