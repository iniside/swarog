FROM rust:1.99.1-slim-bookworm AS builder
ENV RUSTUP_TOOLCHAIN=1.99.1
# The module selection: the cargo feature string of cmd/server (a profile-* name or module features, comma
# separated; empty builds the base modules only). adminctl is built in its own cargo invocation so the
# server's selection does not unify with adminctl's dependency features.
ARG SWAROG_FEATURES=profile-full
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p server --no-default-features --features "$SWAROG_FEATURES" \
    && cargo build --release --locked -p adminctl \
    && mkdir -p /out/acme \
    && cp target/release/server target/release/adminctl /out/

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=builder /out/server /out/adminctl /usr/local/bin/
COPY --from=builder --chown=65532:65532 /out/acme /var/lib/swarog/acme
COPY --from=builder /src/core/loreclient/THIRD-PARTY-NOTICES.md /usr/share/doc/swarog/THIRD-PARTY-NOTICES.md
# The allocator of Lore's crates otherwise keeps several times the memory (docs/reference/lorehub.md).
ENV LORE_ALLOCATOR=system
ENTRYPOINT ["/usr/local/bin/server"]
EXPOSE 8080/tcp 9100/udp
