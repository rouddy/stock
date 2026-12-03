# syntax=docker/dockerfile:1
ARG RUST_BUILD_PLATFORM=$TARGETPLATFORM
FROM --platform=$BUILDPLATFORM node:24-bookworm-slim AS web-build
WORKDIR /build
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci
COPY web/ ./
RUN npm run build

FROM scratch AS web-dist
COPY --from=web-build /build/dist/ /

FROM --platform=$RUST_BUILD_PLATFORM rust:1.95-trixie AS server-build
ARG RUST_BUILD_PLATFORM
ARG TARGETARCH
WORKDIR /build
RUN if [ "$RUST_BUILD_PLATFORM/$TARGETARCH" = linux/amd64/arm64 ]; then \
        apt-get update && apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu libc6-dev-arm64-cross \
        && rm -rf /var/lib/apt/lists/* && rustup target add aarch64-unknown-linux-gnu; \
    fi
COPY server/Cargo.toml server/Cargo.lock ./
COPY server/src/ ./src/
COPY server/migrations/ ./migrations/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=stock-target-$TARGETARCH,target=/build/target \
    if [ "$RUST_BUILD_PLATFORM/$TARGETARCH" = linux/amd64/arm64 ]; then \
        export CARGO_BUILD_TARGET=aarch64-unknown-linux-gnu; \
        export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc; \
    fi; \
    cargo build --release --locked && cp "target/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release/stock-portfolio" /stock-portfolio

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 stock \
    && useradd --uid 10001 --gid 10001 --no-create-home --home-dir /app stock \
    && install -d -o stock -g stock /data
WORKDIR /app
COPY --from=server-build /stock-portfolio /usr/local/bin/stock-portfolio
COPY --from=web-dist / /app/web/
COPY server/Rocket.toml ./Rocket.toml

ENV ROCKET_ADDRESS=0.0.0.0 \
    ROCKET_DATABASE_PATH=/data/portfolio.db \
    ROCKET_STATIC_DIR=/app/web
USER 10001:10001
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/stock-portfolio"]
CMD ["serve"]
