FROM --platform=$BUILDPLATFORM mirror.gcr.io/library/node:22-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

# Builds natively for amd64 and cross-compiles for arm64, so no step runs under QEMU.
# TARGETARCH picks the Rust target.
# Keep the image tag in step with rust-toolchain.toml.
FROM --platform=$BUILDPLATFORM mirror.gcr.io/library/rust:1.100.1-slim-trixie AS build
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
ARG TARGETARCH
RUN case "$TARGETARCH" in \
      amd64) t=x86_64-unknown-linux-gnu ;; \
      arm64) t=aarch64-unknown-linux-gnu ;; \
      *) echo "unsupported TARGETARCH: $TARGETARCH" >&2; exit 1 ;; \
    esac \
    && cargo build --release --locked -p entertainarr --target "$t" \
    && cp "target/$t/release/entertainarr" /entertainarr

FROM gcr.io/distroless/cc-debian13:nonroot
WORKDIR /app
COPY --from=build /entertainarr /app/entertainarr
COPY --from=web /web/dist /app/web/dist
ENV ENTERTAINARR_CONFIG=/config/entertainarr.toml
EXPOSE 8080
ENTRYPOINT ["/app/entertainarr"]
