#!/bin/bash
# PoC-7 检索延迟探针（容器所在机本地跑，绕开跨网）
# 用法：bash lance-search-probe.sh "查询词"
set -e
QUERY="${1:-golden zebra}"
echo "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"probe\",\"version\":\"1\"}}}" > /tmp/probe-init.json
printf '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_content","arguments":{"query":"%s","top_k":3}}}' "$QUERY" > /tmp/probe-q.json

SID=$(curl -s -i -m 10 -X POST http://127.0.0.1:8791/mcp \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  --data-binary @/tmp/probe-init.json 2>/dev/null | grep -i mcp-session-id | tr -d '\r' | awk '{print $2}')
echo "SID=$SID"

START=$(date +%s.%N)
curl -s -m 300 -X POST http://127.0.0.1:8791/mcp \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -H "Mcp-Session-Id: $SID" \
  --data-binary @/tmp/probe-q.json > /tmp/probe-out.txt 2>&1
END=$(date +%s.%N)
echo "latency: $(echo "$END - $START" | bc)s"
grep -o '"count": [0-9]*' /tmp/probe-out.txt | head -1
grep -o '"id": "[^"]*"' /tmp/probe-out.txt | head -3
