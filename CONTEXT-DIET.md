# Context diet — rag-mcp

How to keep the answers small in the model's context. The response shape (`results`, `notice`, caps) is the contract; agents depend on it.

| Lever | Default | Guidance for agents |
| --- | --- | --- |
| `limit` | 8, max 10 | Pass **`limit: 4`** (or 3) on the first search; raise it only if needed |
| `text` | max 3000 chars per chunk | Prefer a smaller `limit` over asking for more text |
| Errors | `{error, results: []}` | Short; do not retry with a longer question (more than 500 chars fails) |
| Ceiling (`RAG_CEILING`) | off | Give each agent key only the units it needs; the tool description then names only those |
| Answer text | compact JSON | No indentation: fewer bytes for the model to read |

Measure median and p95 answer bytes before and after any contract change (see [BENCHMARK.md](BENCHMARK.md)).
