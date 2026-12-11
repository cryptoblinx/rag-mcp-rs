# Context diet — rag-mcp

How to keep the answers small in the model's context. The response shape (`resultados`, `aviso`, caps) is the contract; agents depend on it.

| Lever | Default | Guidance for agents |
| --- | --- | --- |
| `limite` | 8, max 10 | Pass **`limite: 4`** (or 3) on the first search; raise it only if needed |
| `texto` | max 3000 chars per chunk | Prefer a smaller `limite` over asking for more text |
| Errors | `{error, resultados: []}` | Short; do not retry with a longer question (more than 500 chars fails) |
| Ceiling (`RAG_TECHO`) | off | Give each agent key only the units it needs; the tool description then names only those |
| Answer text | compact JSON | No indentation: fewer bytes for the model to read |

Measure median and p95 answer bytes before and after any contract change (see [BENCHMARK.md](BENCHMARK.md)).
