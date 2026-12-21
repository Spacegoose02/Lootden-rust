# syntax=docker/dockerfile:1
# The LootDen server with its web UI (the Dioxus web build), served from /web.

FROM rust:1-bookworm AS build
# The two build stages run at the same time; sharing=locked stops them unpacking crates into the
# shared registry cache at once ("failed to unpack package ... File exists").
WORKDIR /src
COPY . .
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

# The runtime: Debian slim rather than distroless, because import needs two programs the TS image
# has too. 7-Zip unpacks and re-zips finished downloads; Debian's 7zip is built without RAR, so
# this is the official static build from 7-zip.org (falling back to its GitHub releases, tried
# three times), and the build fails if it ever lacks RAR. innoextract unpacks Inno Setup
# installers (most GOG games) so PCs get the game ready to play; without it installers run on a
# PC. Same user id as distroless's nonroot (65532), so existing volumes keep working.
FROM debian:bookworm-slim
ARG SEVENZIP_VERSION=2602
ARG TARGETARCH
# TabStationToo (PCSX2 compiled to WebAssembly, GPL-3.0) for PS2 games in the browser: the build
# the TS app's "PS2 browser emulator" workflow publishes for the commit pinned in its
# emulators/tabstationtoo.env (keep this in step with that file). It's a separate program served
# as it is; SOURCE.txt and COPYING.GPLv3 beside it name its source and licence. Without it the
# image still builds and PS2 games just don't offer browser play.
ARG TABSTATIONTOO_COMMIT=5a9a7b489e428f3cea87d52621429f749c969f41
ARG TABSTATIONTOO_URL=
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates wget xz-utils \
 && (apt-get install -y --no-install-recommends innoextract \
     || echo "innoextract isn't available here; installers will run on PCs") \
 && case "${TARGETARCH:-$(uname -m)}" in \
      amd64|x86_64) arch=x64 ;; arm64|aarch64) arch=arm64 ;; arm|armv7l) arch=arm ;; 386|i686) arch=x86 ;; \
      *) echo "No 7-Zip build for ${TARGETARCH:-$(uname -m)}" >&2; exit 1 ;; \
    esac \
 && file="7z${SEVENZIP_VERSION}-linux-${arch}.tar.xz" \
 && tag="${SEVENZIP_VERSION%??}.${SEVENZIP_VERSION#??}" \
 && for try in 1 2 3; do \
      wget -qO /tmp/7z.tar.xz "https://www.7-zip.org/a/${file}" \
        || wget -qO /tmp/7z.tar.xz "https://github.com/ip7z/7zip/releases/download/${tag}/${file}" \
        && break; \
      [ "$try" = 3 ] && { echo "Couldn't download ${file}" >&2; exit 1; }; sleep 5; \
    done \
 && xz -dc /tmp/7z.tar.xz | tar -x -C /tmp 7zzs \
 && install -m 755 /tmp/7zzs /usr/local/bin/7zz && ln -s 7zz /usr/local/bin/7z \
 && rm -f /tmp/7z.tar.xz /tmp/7zzs \
 && 7zz i | sed -n '/^Codecs:/,$p' | grep -qw Rar5 \
 && tag="tabstationtoo-$(echo "$TABSTATIONTOO_COMMIT" | cut -c1-12)" \
 && url="${TABSTATIONTOO_URL:-https://github.com/Spacegoose02/lootden/releases/download/$tag/$tag.tar.gz}" \
 && mkdir -p /emulators/ps2 \
 && if wget -qO /tmp/tabstationtoo.tar.gz "$url"; then \
      tar -xzf /tmp/tabstationtoo.tar.gz -C /emulators/ps2 && test -f /emulators/ps2/index.html; \
    else echo "No TabStationToo build at $url; PS2 games won't play in the browser" >&2; fi \
 && rm -f /tmp/tabstationtoo.tar.gz \
 && apt-get purge -y --auto-remove wget xz-utils \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd -g 65532 nonroot && useradd -u 65532 -g 65532 -M -d /nonexistent -s /usr/sbin/nologin nonroot \
 && mkdir -p /data /games && chown 65532:65532 /data /games
USER 65532:65532
COPY --from=build /out/ /usr/local/bin/
COPY --from=web /web/ /web/
ENV LOOTDEN_DATA_DIR=/data \
    LOOTDEN_GAMES_DIR=/games \
    LOOTDEN_WEB_DIR=/web \
    LOOTDEN_PS2_EMULATOR_DIR=/emulators/ps2 \
    LOOTDEN_PORT=8080
VOLUME ["/data", "/games"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s CMD ["/usr/local/bin/lootden", "--server", "http://127.0.0.1:8080", "health"]
ENTRYPOINT ["/usr/local/bin/lootden-server"]
