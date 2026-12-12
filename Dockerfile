# blobby-server, which divvun-actions builds and pushes as
# ghcr.io/divvun/blobby:sha-<commit> on every push to main; deploy/ runs it.
FROM rust:1-bookworm AS builder
WORKDIR /usr/src/blobby
COPY . .
RUN cargo build --locked --release --bin blobby-server

FROM debian:bookworm-slim
LABEL org.opencontainers.image.source=https://github.com/divvun/blobby
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /usr/src/blobby/target/release/blobby-server /usr/local/bin/blobby-server
USER nobody
EXPOSE 8080
ENTRYPOINT ["blobby-server"]
