# syntax=docker/dockerfile:1.7

FROM rust:1.88-bookworm AS builder

ARG RMOCK_GIT_COMMIT=unknown
ENV RMOCK_GIT_COMMIT=${RMOCK_GIT_COMMIT} \
    CARGO_INCREMENTAL=0 \
    CARGO_TERM_COLOR=never \
    SOURCE_DATE_EPOCH=0 \
    RUSTFLAGS="--remap-path-prefix=/src=."

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY examples ./examples
COPY xtask ./xtask

RUN cargo build --locked --release --package rm-cli \
    && cp target/release/rmock /tmp/rmock

FROM debian:bookworm-slim

ARG VERSION=1.0.0
ARG REVISION=unknown

LABEL org.opencontainers.image.title="Rmock Rust port" \
      org.opencontainers.image.description="Rmock mock server implemented in Rust" \
      org.opencontainers.image.authors="oldboy" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.source="https://github.com/rmock/rmock" \
      org.opencontainers.image.url="https://rmock.org"

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates wget \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 10001 rmock \
    && useradd -r -u 10001 -g rmock -M -d /home/rmock -s /usr/sbin/nologin rmock \
    && mkdir -p /home/rmock/mappings /home/rmock/__files /home/rmock/message-mappings \
    && chown -R rmock:rmock /home/rmock

COPY --from=builder --chown=rmock:rmock /tmp/rmock /usr/local/bin/rmock

USER rmock
WORKDIR /home/rmock

EXPOSE 8080 8443
VOLUME ["/home/rmock/mappings", "/home/rmock/__files", "/home/rmock/message-mappings"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD wget -qO- http://127.0.0.1:8080/__admin/health > /dev/null || exit 1

ENTRYPOINT ["/usr/local/bin/rmock"]
CMD ["--port", "8080", "--root-dir", "/home/rmock"]
