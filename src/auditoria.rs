//! One audit line per `buscar` call (Agent Raft SECURITY.md contract): tool, decision, ceiling, known unit,
//! bytes and chunks. Never the question, the chunks, error text or the database URL.

use serde_json::Value;

const HERRAMIENTA: &str = "buscar";
const UNIDAD_OTRA: &str = "otra";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Permitido,
    Negado,
    Fallo,
}

impl Decision {
    pub fn como_str(self) -> &'static str {
        match self {
            Decision::Permitido => "permitido",
            Decision::Negado => "negado",
            Decision::Fallo => "fallo",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Auditoria {
    pub herramienta: &'static str,
    pub decision: Decision,
    pub con_techo: bool,
    pub unidad: String,
    pub bytes: usize,
    pub trozos: usize,
}

/// Only a name on the profile's closed list reaches the log; anything else the model sends becomes "otra".
fn unidad_conocida(unidad: &str, unidades: &[String]) -> String {
    if unidades.iter().any(|u| u == unidad) {
        unidad.to_string()
    } else {
        UNIDAD_OTRA.to_string()
    }
}

/// Resume el resultado de `Rag::buscar`: `Ok` con clave `error` es una consulta negada; `Err` es un fallo (sin texto).
pub fn auditoria_de(
    resultado: &anyhow::Result<Value>,
    unidad: &str,
    con_techo: bool,
    unidades: &[String],
) -> Auditoria {
    let (decision, bytes, trozos) = match resultado {
        Ok(valor) => {
            let bytes = serde_json::to_string(valor).map_or(0, |t| t.len());
            let trozos = valor
                .get("resultados")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let decision = if valor.get("error").is_some() {
                Decision::Negado
            } else {
                Decision::Permitido
            };
            (decision, bytes, trozos)
        }
        // Lo que recibe el agente es "Error executing tool buscar: <fallo>": se cuenta su tamaño, nunca su texto.
        Err(fallo) => (
            Decision::Fallo,
            format!("Error executing tool buscar: {fallo}").len(),
            0,
        ),
    };
    Auditoria {
        herramienta: HERRAMIENTA,
        decision,
        con_techo,
        unidad: unidad_conocida(unidad, unidades),
        bytes,
        trozos,
    }
}

/// Argumentos que no se pudieron leer: se niega sin unidad; los bytes son los del mensaje de error devuelto.
pub fn auditoria_argumentos_invalidos(mensaje: &str, con_techo: bool) -> Auditoria {
    Auditoria {
        herramienta: HERRAMIENTA,
        decision: Decision::Negado,
        con_techo,
        unidad: UNIDAD_OTRA.to_string(),
        bytes: mensaje.len(),
        trozos: 0,
    }
}

pub fn registrar(a: &Auditoria) {
    tracing::info!(
        target: "auditoria",
        herramienta = a.herramienta,
        decision = a.decision.como_str(),
        techo = a.con_techo,
        unidad = a.unidad.as_str(),
        bytes = a.bytes,
        trozos = a.trozos,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn unidades() -> Vec<String> {
        vec!["docs".to_string(), "sales".to_string()]
    }

    #[test]
    fn auditoria_permitida_cuenta_bytes_y_trozos() {
        let valor = json!({"unidad": "docs", "resultados": [{"texto": "a"}, {"texto": "b"}]});
        let esperado = serde_json::to_string(&valor).unwrap().len();
        let a = auditoria_de(&Ok(valor), "docs", false, &unidades());
        assert_eq!(a.decision, Decision::Permitido);
        assert_eq!(a.trozos, 2);
        assert_eq!(a.bytes, esperado);
        assert!(!a.con_techo);
    }

    #[test]
    fn auditoria_negada_si_hay_error() {
        let valor = json!({"error": "unidad no permitida", "resultados": []});
        let a = auditoria_de(&Ok(valor), "sales", true, &unidades());
        assert_eq!(a.decision, Decision::Negado);
        assert_eq!(a.trozos, 0);
        assert!(a.con_techo);
    }

    #[test]
    fn auditoria_fallo_no_lleva_texto() {
        let fallo: anyhow::Result<serde_json::Value> =
            Err(anyhow::anyhow!("conexión rechazada postgres://u:p@h/db"));
        let a = auditoria_de(&fallo, "docs", false, &unidades());
        assert_eq!(a.decision, Decision::Fallo);
        assert_eq!(
            a.bytes,
            "Error executing tool buscar: conexión rechazada postgres://u:p@h/db".len()
        );
        assert!(!format!("{a:?}").contains("postgres://"));
    }

    #[test]
    fn auditoria_no_contiene_la_pregunta() {
        let valor = json!({"error": "pregunta ana@x.com demasiado larga", "resultados": []});
        let a = auditoria_de(&Ok(valor), "docs", false, &unidades());
        assert!(!format!("{a:?}").contains("ana@x.com"));
    }

    #[test]
    fn rechazo_real_de_validar_queda_negado() {
        let perfil = crate::Perfil::desde_yaml(crate::perfil::EJEMPLO).unwrap();
        let crate::ConsultaInvalida(motivo) =
            crate::validar(&perfil, "marte", "x", 5, None).unwrap_err();
        let valor = json!({"error": motivo, "resultados": []});
        let a = auditoria_de(&Ok(valor), "marte", false, &unidades());
        assert_eq!(a.decision, Decision::Negado);
        assert_eq!(a.unidad, "otra");
    }

    #[test]
    fn unidad_desconocida_no_se_copia_al_registro() {
        let valor = json!({"error": "unidad desconocida", "resultados": []});
        let a = auditoria_de(&Ok(valor), "ana@x.com", false, &unidades());
        assert_eq!(a.unidad, "otra");
    }

    #[test]
    fn argumentos_invalidos_quedan_negados() {
        let a = auditoria_argumentos_invalidos("Error executing tool buscar: falta unidad", true);
        assert!(a.con_techo);
        assert_eq!(a.decision, Decision::Negado);
        assert_eq!(a.unidad, "otra");
        assert_eq!(a.bytes, "Error executing tool buscar: falta unidad".len());
    }
}
