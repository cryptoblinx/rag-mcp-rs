//! One audit line per search call (Agent Raft SECURITY.md contract): tool, decision, ceiling, known unit,
//! bytes and chunks. Never the question, the chunks, error text or the database URL.

use serde_json::Value;

const OTHER_UNIT: &str = "other";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allowed,
    Denied,
    Failed,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Decision::Allowed => "allowed",
            Decision::Denied => "denied",
            Decision::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audit {
    pub tool: &'static str,
    pub decision: Decision,
    pub has_ceiling: bool,
    pub unit: String,
    pub bytes: usize,
    pub chunks: usize,
}

/// Only a name on the profile's closed list reaches the log; anything else the model sends becomes "other".
fn known_unit(unit: &str, units: &[String]) -> String {
    if units.iter().any(|u| u == unit) {
        unit.to_string()
    } else {
        OTHER_UNIT.to_string()
    }
}

/// Summarises one call: `Ok` with an `error` key is a denied query; `Err` is a failure (without its text).
/// `answer` is what the agent receives, so its bytes are the real ones; `chunks` is counted by the caller.
pub fn audit_of(
    tool: &'static str,
    answer: &anyhow::Result<Value>,
    chunks: usize,
    unit: &str,
    has_ceiling: bool,
    units: &[String],
) -> Audit {
    let (decision, bytes) = match answer {
        Ok(value) => {
            let bytes = serde_json::to_string(value).map_or(0, |t| t.len());
            let denied = value.get("error").is_some();
            (
                if denied {
                    Decision::Denied
                } else {
                    Decision::Allowed
                },
                bytes,
            )
        }
        // The agent receives "Error executing tool <tool>: <failure>": its size counts, its text never does.
        Err(failure) => (
            Decision::Failed,
            format!("Error executing tool {tool}: {failure}").len(),
        ),
    };
    Audit {
        tool,
        decision,
        has_ceiling,
        unit: known_unit(unit, units),
        bytes,
        chunks,
    }
}

/// Arguments that could not be read: denied without a unit; the bytes are those of the error returned.
pub fn audit_invalid_arguments(tool: &'static str, message: &str, has_ceiling: bool) -> Audit {
    Audit {
        tool,
        decision: Decision::Denied,
        has_ceiling,
        unit: OTHER_UNIT.to_string(),
        bytes: message.len(),
        chunks: 0,
    }
}

pub fn record(a: &Audit) {
    tracing::info!(
        target: "audit",
        tool = a.tool,
        decision = a.decision.as_str(),
        ceiling = a.has_ceiling,
        unit = a.unit.as_str(),
        bytes = a.bytes,
        chunks = a.chunks,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn units() -> Vec<String> {
        vec!["docs".to_string(), "sales".to_string()]
    }

    #[test]
    fn allowed_call_counts_bytes_and_chunks() {
        let value = json!({"unit": "docs", "results": [{"text": "a"}, {"text": "b"}]});
        let expected = serde_json::to_string(&value).unwrap().len();
        let a = audit_of("search", &Ok(value), 2, "docs", false, &units());
        assert_eq!(a.tool, "search");
        assert_eq!(a.decision, Decision::Allowed);
        assert_eq!(a.chunks, 2);
        assert_eq!(a.bytes, expected);
        assert!(!a.has_ceiling);
    }

    #[test]
    fn error_key_is_denied() {
        let value = json!({"error": "unit not allowed", "results": []});
        let a = audit_of("search", &Ok(value), 0, "sales", true, &units());
        assert_eq!(a.decision, Decision::Denied);
        assert_eq!(a.chunks, 0);
        assert!(a.has_ceiling);
    }

    #[test]
    fn failure_carries_no_text() {
        let failure: anyhow::Result<Value> =
            Err(anyhow::anyhow!("connection refused postgres://u:p@h/db"));
        let a = audit_of("search", &failure, 0, "docs", false, &units());
        assert_eq!(a.decision, Decision::Failed);
        assert_eq!(
            a.bytes,
            "Error executing tool search: connection refused postgres://u:p@h/db".len()
        );
        assert!(!format!("{a:?}").contains("postgres://"));
    }

    #[test]
    fn the_question_is_never_recorded() {
        let value = json!({"error": "question ana@x.com too long", "results": []});
        let a = audit_of("search", &Ok(value), 0, "docs", false, &units());
        assert!(!format!("{a:?}").contains("ana@x.com"));
    }

    #[test]
    fn unknown_unit_is_not_copied_to_the_log() {
        let value = json!({"error": "unknown unit", "results": []});
        let a = audit_of("search", &Ok(value), 0, "ana@x.com", false, &units());
        assert_eq!(a.unit, "other");
    }

    #[test]
    fn invalid_arguments_are_denied() {
        let message = "Error executing tool search: unit missing";
        let a = audit_invalid_arguments("search", message, true);
        assert!(a.has_ceiling);
        assert_eq!(a.decision, Decision::Denied);
        assert_eq!(a.unit, "other");
        assert_eq!(a.bytes, message.len());
    }
}
