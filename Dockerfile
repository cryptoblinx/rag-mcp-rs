# Streamable HTTP RAG MCP on :8080/mcp
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:bookworm-slim
COPY --from=build /src/target/release/rag-mcp /usr/local/bin/rag-mcp
USER 65534:65534
EXPOSE 8080
CMD ["rag-mcp"]
