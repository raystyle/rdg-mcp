# syntax=docker/dockerfile:1
# rdg-mcp 发布镜像（cargo-chef 三段式 + BuildKit cache mounts——
# research-rust-docker-build-speed 行动清单落地）
# 与 Dockerfile.dev（热加载）并存；生产用本件。
# 判例：ort（fastembed）预编译 ONNX Runtime 二进制在 Ubuntu 24.04
# runner 构建（glibc 2.39/C++23），须 glibc 2.38+——bookworm 是 2.36，
# 链接报 __isoc23_strtol undefined；基镜像升 trixie（glibc 2.41）。
FROM rust:1.94-trixie AS chef
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev curl unzip \
    && rm -rf /var/lib/apt/lists/* \
    # 判例：Debian 12 apt 的 protoc 3.21 编 lance 报 empty.proto not
    # found——钉官方静态 v27 二进制
    && curl -sL https://github.com/protocolbuffers/protobuf/releases/download/v27.3/protoc-27.3-linux-x86_64.zip -o /tmp/protoc.zip \
    && cd /tmp && unzip -q protoc.zip \
    && cp -r /tmp/include/* /usr/local/include/ \
    && mv /tmp/bin/protoc /usr/local/bin/protoc \
    && protoc --version
RUN cargo install cargo-chef --locked
WORKDIR /build

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /build/recipe.json recipe.json
# 依赖编译层：只依赖 recipe.json（workspace manifest 骨架 + lock），
# 业务代码改动不触发本层重编；cache mounts 跨构建共享 target/registry
RUN --mount=type=cache,target=/build/target \
    --mount=type=cache,target=/usr/local/cargo/registry \
    cargo chef cook --release --recipe-path recipe.json
COPY . .
# 业务层：cache mount 不进镜像，产物显式 cp 出（/out 先建）
RUN --mount=type=cache,target=/build/target \
    --mount=type=cache,target=/usr/local/cargo/registry \
    mkdir -p /out \
    && cargo build --release -p rdg-app \
    && cp target/release/rdg-app-cli /out/rdg-app-cli

# ---- runtime ----
FROM debian:trixie-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 1001 rdg

COPY --from=builder /out/rdg-app-cli /app/rdg-app-cli
COPY --from=builder /build/crates/rdg-app/config /app/config

WORKDIR /app
USER root
RUN mkdir -p /app/data && chown -R rdg:rdg /app/data
USER rdg

# Loco 找 ./config（CWD 判例）；BINDING/MCP_ALLOWED_HOSTS/LANCEDB_URI/
# AWS_* 经 compose environment 注入
EXPOSE 5150
CMD ["./rdg-app-cli", "s"]
