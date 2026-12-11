# rag-mcp

![rag-mcp cover](assets/cover.jpg)

Read-only MCP server for hybrid RAG search (streamable HTTP on `/mcp`). Same contract family as a FastMCP `buscar` tool: capped chunks, optional ceiling YAML, Postgres + embeddings gateway.

## Configure

| Variable | Required | Meaning |
| --- | --- | --- |
| `DATABASE_URL` | yes | Postgres with the two search functions named in the profile |
| `GATEWAY_URL` | yes | OpenAI-compatible embeddings base URL |
| `RAG_PERFIL` | yes | Deployment profile YAML: units, forbidden units, notices, function names. Start from [`examples/perfil.example.yaml`](examples/perfil.example.yaml) and keep your real one private |
| `GATEWAY_API_KEY` | no | Bearer for the gateway |
| `RAG_TECHO` | no | Ceiling YAML (`unidades`, `excluir`): the server only serves those units and never returns the excluded `path#section` patterns |
| `RAG_PUERTO` / `RAG_DIRECCION` / `RAG_HOSTS` | no | Port (8080), bind address (0.0.0.0) and accepted Host headers (`localhost,127.0.0.1`; add your container names) |

The search functions take `(unidad text, embedding vector, pregunta text, limite int)` (the ceiling one adds `excluir text[]`) and return `ruta, seccion, nivel, texto, metadatos, nota_actualizada, relevancia`. The server connects read-only with a 5 s statement timeout.

## Docker

```
docker build -t rag-mcp .
docker run --rm -e DATABASE_URL=... -e GATEWAY_URL=... -e RAG_PERFIL=/perfil.yaml -v ./perfil.yaml:/perfil.yaml:ro -p 8080:8080 rag-mcp
```

## Audit

One log line per `buscar` call, target `auditoria`, following the [Agent Raft security contract](https://github.com/cryptoblinx/agent-raft/blob/master/SECURITY.md):

| Field | Meaning |
| --- | --- |
| `herramienta` | always `buscar` |
| `decision` | `permitido`, `negado` (invalid query or ceiling), `fallo` (database or embeddings error) |
| `techo` | `true` when a ceiling YAML is loaded |
| `unidad` | the unit, only if it is on the closed list; anything else (or missing) is logged as `otra` |
| `bytes` | size of the JSON answer (or of the error message) returned to the agent; the MCP envelope on the wire is larger |
| `trozos` | number of chunks returned |

Never logged: the question, the chunks, error text, `DATABASE_URL` or keys. Error details appear only with `RUST_LOG=rag_mcp=debug`, on purpose.

## Benchmark

Against the Python (FastMCP) server it replaced: see [BENCHMARK.md](BENCHMARK.md).

## License

MIT OR Apache-2.0
