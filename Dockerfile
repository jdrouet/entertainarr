FROM --platform=$BUILDPLATFORM node:22-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

# Cross-compiles on the build host so no step runs under QEMU.
# Keep the image tag in step with rust-toolchain.toml.
FROM --platform=$BUILDPLATFORM rust:1.100.1-slim-trixie AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu libc6-dev-arm64-cross \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY rust-toolchain.toml ./
RUN rustup target add aarch64-unknown-linux-gnu
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CARGO_PROFILE_RELEASE_STRIP=symbols
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
RUN cargo build --release --locked -p entertainarr --target aarch64-unknown-linux-gnu

FROM gcr.io/distroless/cc-debian13:nonroot
WORKDIR /app
COPY --from=build /src/target/aarch64-unknown-linux-gnu/release/entertainarr /app/entertainarr
COPY --from=web /web/dist /app/web/dist
ENV ENTERTAINARR_CONFIG=/config/entertainarr.toml
EXPOSE 8080
ENTRYPOINT ["/app/entertainarr"]
