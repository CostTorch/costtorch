# Both release binaries are compiled on the CPU that will run them.
FROM --platform=$BUILDPLATFORM docker.io/library/rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS builder
ARG BUILDARCH
ARG TARGETARCH
RUN test "$BUILDARCH" = "$TARGETARCH" && test "$(rustc --version | cut -d' ' -f2)" = "1.100.0"
ENV CARGO_BUILD_JOBS=2

WORKDIR /build

# Install Zig for the builder architecture and add the musl target.
# SHA-256 values from https://ziglang.org/download/index.json (0.14.0).
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl xz-utils \
 && rm -rf /var/lib/apt/lists/* \
 && case "$(uname -m)" in \
      x86_64) ZIG_ARCH=x86_64; ZIG_SHA256=473ec26806133cf4d1918caf1a410f8403a13d979726a9045b421b685031a982 ;; \
      aarch64|arm64) ZIG_ARCH=aarch64; ZIG_SHA256=ab64e3ea277f6fc5f3d723dcd95d9ce1ab282c8ed0f431b4de880d30df891e4f ;; \
      *) echo "unsupported arch: $(uname -m)" >&2; exit 1 ;; \
    esac \
 && curl --proto '=https' -fsSL "https://ziglang.org/download/0.14.0/zig-linux-${ZIG_ARCH}-0.14.0.tar.xz" -o /tmp/zig.tar.xz \
 && echo "${ZIG_SHA256}  /tmp/zig.tar.xz" | sha256sum -c - \
 && tar -xf /tmp/zig.tar.xz -C /opt \
 && ln -s "/opt/zig-linux-${ZIG_ARCH}-0.14.0/zig" /usr/local/bin/zig \
 && rm /tmp/zig.tar.xz \
 && cargo install --locked cargo-zigbuild --version 0.24.1 \
 && rustup target add $(uname -m)-unknown-linux-musl

# Build placeholder crates to cache dependencies by manifest and lock file.
COPY Cargo.toml Cargo.lock ./
COPY vendor/costtorch-generator/ vendor/costtorch-generator/
COPY crates/costtorch-core/Cargo.toml crates/costtorch-core/Cargo.toml
COPY crates/costtorch-focus-spec/Cargo.toml crates/costtorch-focus-spec/Cargo.toml
COPY crates/costtorch-ingest/Cargo.toml crates/costtorch-ingest/Cargo.toml
COPY crates/costtorch-query/Cargo.toml crates/costtorch-query/Cargo.toml
COPY crates/costtorch-api/Cargo.toml crates/costtorch-api/Cargo.toml
COPY crates/costtorch-cli/Cargo.toml crates/costtorch-cli/Cargo.toml
COPY crates/costtorch-test-utils/Cargo.toml crates/costtorch-test-utils/Cargo.toml
COPY tools/costtorch-generate/Cargo.toml tools/costtorch-generate/Cargo.toml
RUN mkdir -p crates/costtorch-core/src && echo "" > crates/costtorch-core/src/lib.rs \
 && mkdir -p crates/costtorch-focus-spec/src && echo "" > crates/costtorch-focus-spec/src/lib.rs \
 && mkdir -p crates/costtorch-ingest/src && echo "" > crates/costtorch-ingest/src/lib.rs \
 && mkdir -p crates/costtorch-query/src && echo "" > crates/costtorch-query/src/lib.rs \
 && mkdir -p crates/costtorch-api/src && echo "" > crates/costtorch-api/src/lib.rs \
 && mkdir -p crates/costtorch-cli/src && echo "fn main() {}" > crates/costtorch-cli/src/main.rs \
 && mkdir -p crates/costtorch-test-utils/src && echo "" > crates/costtorch-test-utils/src/lib.rs \
 && mkdir -p tools/costtorch-generate/src \
 && echo "fn main() {}" > tools/costtorch-generate/src/main.rs \
 && cargo zigbuild --locked --release --target $(uname -m)-unknown-linux-musl -p costtorch-cli -p costtorch-generate \
 && cargo clean --locked --release --target $(uname -m)-unknown-linux-musl --workspace \
 && rm -r crates/costtorch-core crates/costtorch-focus-spec crates/costtorch-ingest \
          crates/costtorch-query crates/costtorch-test-utils tools/costtorch-generate

# Keep the same package selection for feature unification. Only API and CLI
# are still placeholders; remove their outputs and sources regardless of mtime.
COPY specifications/ specifications/
COPY crates/costtorch-core/ crates/costtorch-core/
COPY crates/costtorch-focus-spec/ crates/costtorch-focus-spec/
COPY crates/costtorch-ingest/ crates/costtorch-ingest/
COPY crates/costtorch-query/ crates/costtorch-query/
COPY crates/costtorch-test-utils/ crates/costtorch-test-utils/
COPY tools/costtorch-generate/ tools/costtorch-generate/
RUN cargo zigbuild --locked --release --target $(uname -m)-unknown-linux-musl -p costtorch-cli -p costtorch-generate \
 && cargo clean --locked --release --target $(uname -m)-unknown-linux-musl -p costtorch-api -p costtorch-cli \
 && rm -r crates/costtorch-api crates/costtorch-cli

# Only this build embeds the migrations, CI-verified UI and deployment revision.
COPY crates/costtorch-api/ crates/costtorch-api/
COPY crates/costtorch-cli/ crates/costtorch-cli/
COPY migrations/ migrations/
COPY ui/ ui/
ARG COSTTORCH_GIT_SHA=unknown
ENV COSTTORCH_GIT_SHA=${COSTTORCH_GIT_SHA}
RUN cargo zigbuild --locked --release --target $(uname -m)-unknown-linux-musl -p costtorch-cli -p costtorch-generate \
 && mkdir -p /out \
 && cp target/$(uname -m)-unknown-linux-musl/release/costtorch /out/costtorch \
 && cp target/$(uname -m)-unknown-linux-musl/release/costtorch-generate /out/costtorch-generate

FROM docker.io/library/debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=builder /out/ /usr/local/bin/
LABEL org.opencontainers.image.licenses="Apache-2.0"
LABEL org.opencontainers.image.source="https://github.com/CostTorch/costtorch"
COPY LICENSE THIRD_PARTY.md /usr/share/doc/costtorch/
COPY specifications/focus/1.3/LICENSE.md specifications/focus/1.3/README.md /usr/share/doc/costtorch/focus/
COPY --chmod=755 deploy/k8s/publish-demo-daily.sh /usr/local/bin/costtorch-publish-demo-daily

ENV COSTTORCH_BIND="0.0.0.0:8080"

EXPOSE 8080

# Run as the unprivileged nobody user without adding a RUN step to the target-arch stage.
USER 65534:65534

ENTRYPOINT ["costtorch"]
