# syntax=docker/dockerfile:1
# The LootDen server. Phase 0: API only (the web UI is added once it replaces the TS one).

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p lootden-server -p lootden-cli \
 && mkdir -p /out && cp target/release/lootden-server target/release/lootden /out/

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/ /usr/local/bin/
ENV LOOTDEN_DATA_DIR=/data \
    LOOTDEN_GAMES_DIR=/games \
    LOOTDEN_PORT=8080
VOLUME ["/data", "/games"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s CMD ["/usr/local/bin/lootden", "--server", "http://127.0.0.1:8080", "health"]
ENTRYPOINT ["/usr/local/bin/lootden-server"]
