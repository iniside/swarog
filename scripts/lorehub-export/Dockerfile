FROM rust:1.99.1-slim-bookworm AS builder
ENV RUSTUP_TOOLCHAIN=1.99.1
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p server --no-default-features --features profile-lorehub \
    && cargo build --release --locked -p portal -p adminctl -p accountsctl -p authzctl -p apikeysctl \
    && mkdir -p /out/acme \
    && cp target/release/server target/release/portal target/release/adminctl target/release/accountsctl target/release/authzctl target/release/apikeysctl /out/

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS server
COPY --from=builder /out/server /out/adminctl /out/accountsctl /out/authzctl /out/apikeysctl /usr/local/bin/
COPY --from=builder --chown=65532:65532 /out/acme /var/lib/swarog/acme
COPY --from=builder /src/core/loreclient/THIRD-PARTY-NOTICES.md /usr/share/doc/swarog/THIRD-PARTY-NOTICES.md
# The allocator of Lore's crates otherwise keeps several times the memory (docs/reference/lorehub.md).
ENV LORE_ALLOCATOR=system
ENTRYPOINT ["/usr/local/bin/server"]
EXPOSE 8080/tcp 9100/udp

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS portal
COPY --from=builder /out/portal /usr/local/bin/portal
ENTRYPOINT ["/usr/local/bin/portal"]
EXPOSE 8081/tcp
