FROM rust:1.99.1-slim-bookworm AS builder
ENV RUSTUP_TOOLCHAIN=1.99.1
# The cargo profile of server and adminctl: `release`, or `profiling` for `loadgen run --profile-cpu`.
ARG SERVER_PROFILE=release
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --profile "$SERVER_PROFILE" --locked -p server -p adminctl \
    && mkdir -p /out/acme \
    && cp "target/$SERVER_PROFILE/server" "target/$SERVER_PROFILE/adminctl" /out/

FROM rust:1.99.1-slim-bookworm AS loadgen-builder
ENV RUSTUP_TOOLCHAIN=1.99.1
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p loadgen \
    && mkdir -p /out \
    && cp target/release/loadgen /out/

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS loadgen
COPY --from=loadgen-builder /out/loadgen /usr/local/bin/loadgen
ENTRYPOINT ["/usr/local/bin/loadgen"]

FROM rust:1.99.1-slim-bookworm AS inferno-builder
ENV RUSTUP_TOOLCHAIN=1.99.1
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install --locked --version 0.12.8 --root /out inferno

# The `perf` sidecar of compose.loadgen.yaml: perf records the server, inferno folds the stacks and draws the graph.
FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS perf
RUN apt-get update \
    && apt-get install -y --no-install-recommends linux-perf \
    && rm -rf /var/lib/apt/lists/*
COPY --from=inferno-builder /out/bin/inferno-collapse-perf /out/bin/inferno-flamegraph /usr/local/bin/

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=builder /out/server /out/adminctl /usr/local/bin/
COPY --from=builder --chown=65532:65532 /out/acme /var/lib/swarog/acme
ENTRYPOINT ["/usr/local/bin/server"]
EXPOSE 8080/tcp 9100/udp
