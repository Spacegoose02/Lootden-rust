# syntax=docker/dockerfile:1
# The LootDen server with its web UI (the Dioxus web build), served from /web.

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
# The two stages build at the same time; `sharing=locked` makes the second wait for the cache,
# so they don't unpack the same crate at once ("failed to unpack package ... File exists").
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    cargo build --release --locked -p lootden-server -p lootden-cli \
 && mkdir -p /out && cp target/release/lootden-server target/release/lootden /out/

# The web UI: dioxus-cli builds the wasm app and its index.html. Installed before the sources
# are copied in, so the layer stays cached between builds.
FROM rust:1-bookworm AS web
RUN rustup target add wasm32-unknown-unknown \
 && cargo install dioxus-cli --version 0.7.10 --locked
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    cd crates/lootden-ui \
 && dx build --platform web --features web --release --profile wasm-release \
 && mkdir -p /web && cp -r /src/target/dx/lootden-web/release/web/public/. /web/ \
 && test -f /web/index.html

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/ /usr/local/bin/
COPY --from=web /web/ /web/
ENV LOOTDEN_DATA_DIR=/data \
    LOOTDEN_GAMES_DIR=/games \
    LOOTDEN_WEB_DIR=/web \
    LOOTDEN_PORT=8080
VOLUME ["/data", "/games"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s CMD ["/usr/local/bin/lootden", "--server", "http://127.0.0.1:8080", "health"]
ENTRYPOINT ["/usr/local/bin/lootden-server"]
