# Benchmark: Python (FastMCP) vs Rust (`rag-mcp`)

Same tool contract (`buscar`, the name of `search` in 0.1), same database, same questions. Measured 2026-12-11 on a Windows 11 PC (dev box), not in production.

## Results

| | Python (FastMCP 1.30) | Rust (`rag-mcp`) | Change |
| --- | ---: | ---: | ---: |
| Memory at rest | 64.1 MiB | 11.1 MiB | **−83 %** |
| Memory after 18 searches | 74.6 MiB | 14.7 MiB | **−80 %** |
| Container image | 280 MB | 129 MB | −54 % |
| Text the model reads, median per search | 612 B | 465 B | **−24 %** |
| Text the model reads, total over 18 searches | 37,988 B | 34,257 B | −9.8 % |
| Structured answer (`structuredContent`) | identical | identical | 0 |
| Cold image build | — | 48 s | one-time cost |

Why the text is smaller: Python sends the JSON in `content[].text` indented (`indent=2`); Rust sends it compact. Same content, fewer bytes for the model to read.

## How it was checked

- **Parity:** 29 calls (18 without a ceiling, 7 with one, plus raw POSTs and a Host-header check) through the official MCP Python client. 0 differences in parsed results and in `tools/list`.
- **Byte replay with [Rust Anything](https://github.com/erkamyaman/rust-anything) 5.3.1:** 19 recorded HTTP requests against the Python server, replayed against Rust. `tools/list` is byte-identical; the 18 searches differ only in the indentation of `content[0].text` (see above).
- **Memory:** resident set of the process tree (Python can run behind a launcher), at rest and after the 18 searches.
- **Database:** a throwaway Postgres 16 + pgvector container with seeded chunks and a fake embeddings gateway. No real data.

## Caveats

- Windows numbers. Linux containers will differ; re-measure where you deploy.
- 18 searches is a small sample. The audit log (one line per call with `bytes`) gives real-traffic numbers after a week.
