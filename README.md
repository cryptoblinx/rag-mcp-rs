# rag-mcp

![rag-mcp cover](assets/cover.jpg)

Read-only MCP server for hybrid RAG search (streamable HTTP on `/mcp`). One tool, `search(unit, question, limit)`: capped chunks, optional ceiling YAML, Postgres + embeddings gateway.

## Configure

| Variable | Required | Meaning |
| --- | --- | --- |
| `DATABASE_URL` | yes | Postgres with the two search functions named in the profile |
| `GATEWAY_URL` | yes | OpenAI-compatible embeddings base URL |
| `RAG_PROFILE` | yes | Deployment profile YAML: units, forbidden units, notices, function names. Start from [`examples/profile.example.yaml`](examples/profile.example.yaml) and keep your real one private |
| `GATEWAY_API_KEY` | no | Bearer for the gateway |
| `RAG_CEILING` | no | Ceiling YAML (`units`, `exclude`): the server only serves those units and never returns the excluded `path#section` patterns |
| `RAG_PORT` / `RAG_BIND` / `RAG_HOSTS` | no | Port (8080), bind address (0.0.0.0) and accepted Host headers (`localhost,127.0.0.1`; add your container names) |

The search functions take `(unit text, embedding vector, question text, limit int)` (the ceiling one adds `exclude text[]`) and return, in this order, `path, section, level, text, metadata, note_updated, relevance`. The server connects read-only with a 5 s statement timeout.

## Docker

```
docker build -t rag-mcp .
docker run --rm -e DATABASE_URL=... -e GATEWAY_URL=... -e RAG_PROFILE=/profile.yaml -v ./profile.yaml:/profile.yaml:ro -p 8080:8080 rag-mcp
```

## Answer

`{unit, status, notice, results}`, with `status` `has_results` or `unknown`. Each result: `source{file, section}`, `updated`, `authority`, `status` (`fact`, `mixed` or `unknown`), `unknown` (the marked lines), `text`, `metadata`, `relevance`. A query that is not allowed returns `{error, results: []}`.

## Coming from 0.1

0.2 renames everything that was in Spanish. The old names still work, so nothing has to change on the same day; they will go in a later version.

- Tool: `buscar(unidad, pregunta, limite)` is still served, with its old answer, next to `search`.
- Variables: `RAG_PERFIL`, `RAG_TECHO`, `RAG_PUERTO` and `RAG_DIRECCION` are read when the new one is not set.
- Profile and ceiling: the old keys are read as aliases.
- Search functions: columns are read by position, whatever their names.

Two things change at once: the audit line below, and the embedding metadata, which now carries `unit` and `task_id` (they were `unidad` and `tarea_id`).

## Audit

One log line per call, target `audit`, following the [Agent Raft security contract](https://github.com/cryptoblinx/agent-raft/blob/master/SECURITY.md):

| Field | Meaning |
| --- | --- |
| `tool` | `search`, or `buscar` for a caller still on 0.1 |
| `decision` | `allowed`, `denied` (invalid query or ceiling), `failed` (database or embeddings error) |
| `ceiling` | `true` when a ceiling YAML is loaded |
| `unit` | the unit, only if it is on the closed list; anything else (or missing) is logged as `other` |
| `bytes` | size of the JSON answer (or of the error message) returned to the agent; the MCP envelope on the wire is larger |
| `chunks` | number of chunks returned |

Never logged: the question, the chunks, error text, `DATABASE_URL` or keys. Error details appear only with `RUST_LOG=rag_mcp=debug`, on purpose.

## Benchmark

Against the Python (FastMCP) server it replaced: see [BENCHMARK.md](BENCHMARK.md).

## License

MIT OR Apache-2.0
