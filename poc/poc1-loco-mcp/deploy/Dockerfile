# rdg-mcp 发布镜像（multi-stage：builder 编译 + runtime slim 跑）
# 与 Dockerfile.dev（热加载）并存；生产用本件。
FROM rust:1.94-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev curl unzip \
    && rm -rf /var/lib/apt/lists/* \
    && curl -sL https://github.com/protocolbuffers/protobuf/releases/download/v27.3/protoc-27.3-linux-x86_64.zip -o /tmp/protoc.zip \
    && cd /tmp && unzip -q protoc.zip \
    && mv /tmp/bin/protoc /usr/local/bin/protoc \
    && protoc --version

WORKDIR /build
# 先拷 manifest 走依赖缓存层（cargo fetch 只下载不编译——占位 rlib
# 的 mtime 复用坑：COPY 保时间戳，空 core rlib 被真源层复用）
COPY Cargo.toml Cargo.lock ./
COPY crates/rdg-types/Cargo.toml crates/rdg-types/Cargo.toml
COPY crates/rdg-core/Cargo.toml crates/rdg-core/Cargo.toml
COPY crates/rdg-app/Cargo.toml crates/rdg-app/Cargo.toml
COPY crates/rdg-app/migration/Cargo.toml crates/rdg-app/migration/Cargo.toml
# 判例：占位源 + cargo build 出的 rlib 会被真源层复用——缓存层只做
# cargo fetch（下载 registry 缓存），编译一把过在真源层。
RUN mkdir -p crates/rdg-types/src crates/rdg-core/src crates/rdg-app/src/bin \
    crates/rdg-app/migration/src \
    && echo "" > crates/rdg-types/src/lib.rs \
    && echo "" > crates/rdg-core/src/lib.rs \
    && echo "fn main(){}" > crates/rdg-app/src/bin/main.rs \
    && echo "fn main(){}" > crates/rdg-app/src/bin/tool.rs \
    && echo "" > crates/rdg-app/migration/src/lib.rs \
    && cargo fetch --release 2>/dev/null || true

# 真实源（fetch 层已热 registry；本层全量编译）
COPY crates/ crates/
RUN cargo build --release -p rdg-app

# ---- runtime ----
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 1001 rdg

COPY --from=builder /build/target/release/rdg-app-cli /app/rdg-app-cli
COPY --from=builder /build/crates/rdg-app/config /app/config

WORKDIR /app
USER root
RUN mkdir -p /app/data && chown -R rdg:rdg /app/data
USER rdg

# Loco 找 ./config（CWD 判例）；BINDING/MCP_ALLOWED_HOSTS/LANCEDB_URI/
# AWS_* 经 compose environment 注入
EXPOSE 5150
CMD ["./rdg-app-cli", "s"]
