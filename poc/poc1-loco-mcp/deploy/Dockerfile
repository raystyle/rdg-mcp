# rdg-mcp 发布镜像（multi-stage：builder 编译 + runtime slim 跑）
# 与 Dockerfile.dev（热加载）并存；生产用本件。
FROM rust:1.94-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build
# 先拷 manifest 走依赖层缓存（改动业务不重编依赖）
COPY Cargo.toml Cargo.lock ./
COPY crates/rdg-types/Cargo.toml crates/rdg-types/Cargo.toml
COPY crates/rdg-core/Cargo.toml crates/rdg-core/Cargo.toml
COPY crates/rdg-app/Cargo.toml crates/rdg-app/Cargo.toml
COPY crates/rdg-app/migration/Cargo.toml crates/rdg-app/migration/Cargo.toml
# 假源占位触发依赖编译（真实源覆盖后只重编本 crate）
RUN mkdir -p crates/rdg-types/src crates/rdg-core/src crates/rdg-app/src/bin \
    crates/rdg-app/migration/src \
    && echo "" > crates/rdg-types/src/lib.rs \
    && echo "" > crates/rdg-core/src/lib.rs \
    && echo "fn main(){}" > crates/rdg-app/src/bin/main.rs \
    && echo "fn main(){}" > crates/rdg-app/src/bin/tool.rs \
    && echo "" > crates/rdg-app/migration/src/lib.rs \
    && cargo build --release -p rdg-app 2>/dev/null || true

# 真实源
COPY crates/ crates/
RUN touch crates/rdg-app/src/bin/main.rs crates/rdg-app/src/bin/tool.rs \
    && cargo build --release -p rdg-app

# ---- runtime ----
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 1001 rdg

COPY --from=builder /build/target/release/rdg-app-cli /app/rdg-app-cli
COPY --from=builder /build/crates/rdg-app/config /app/config

WORKDIR /app
USER rdg

# Loco 找 ./config（CWD 判例）；BINDING/MCP_ALLOWED_HOSTS/API_KEY/
# AWS_* 经 compose environment 注入
EXPOSE 5150
CMD ["./rdg-app-cli", "s"]
