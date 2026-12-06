#!/bin/bash
# PoC-10 批量入库：E:/ebook 全量 59 PDF（含 >20MB 大件）
# 去重：keyword 探测书名 → 命中即跳过（索引无 s3_key 唯一约束，
# 重复上传会翻倍索引——churn 判例）
# 用法：bash batch-upload2.sh <文件清单>
LIST="${1:-/tmp/batch-all.txt}"
HOST="${HOST:-http://lan-linux.ts.d3fend.cn:8791}"
SID_FILE="${SID_FILE:-/tmp/sid.txt}"

probe_ingested() { # probe_ingested <书名探测词> → 命中数（>0 = 已在）
  local q="$1"
  local resp
  resp=$(curl -s -m 60 -X POST "$HOST/mcp" \
    -H "Content-Type: application/json" \
    -H "Accept: application/json, text/event-stream" \
    -H "mcp-session-id: $(cat "$SID_FILE")" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"search_content\",\"arguments\":{\"query\":\"$q\",\"mode\":\"keyword\",\"top_k\":1}}}")
  echo "$resp" | grep -o '"count": [0-9]*' | head -1 | grep -o '[0-9]*'
}

ok=0; skip=0; fail=0; n=0
while IFS= read -r f; do
  [ -z "$f" ] && continue
  n=$((n+1))
  name=$(basename "$f")
  # 探测词：书名去括号后前 6 词（避开 Z-Library 等噪声）
  probe=$(basename "$f" .pdf | sed 's/(.*//; s/\[.*//' | tr -s ' ' | cut -d' ' -f1-6)
  cnt=$(probe_ingested "$probe")
  if [ "$cnt" != "" ] && [ "$cnt" != "0" ] && [ -n "${cnt// /}" ]; then
    skip=$((skip+1)); echo "[$n] SKIP(已入库): $name"
    continue
  fi
  safe="/tmp/rdg-b2-$n.pdf"
  cp "$f" "$safe" 2>/dev/null || { fail=$((fail+1)); echo "[$n] cp fail: $name"; continue; }
  echo "[$n] UPLOAD: $name ($(du -m "$safe" | cut -f1)MB)"
  if curl -s -m 1800 -X POST "$HOST/api/upload" -F "file=@$safe" > /tmp/bu2.json 2>&1; then
    if grep -q '"uploaded"' /tmp/bu2.json; then
      ok=$((ok+1)); echo "    ok: $(head -c 120 /tmp/bu2.json)"
    else
      fail=$((fail+1)); echo "    fail: $(head -c 200 /tmp/bu2.json)"
    fi
  else
    fail=$((fail+1)); echo "    http fail"
  fi
  rm -f "$safe"
done < "$LIST"
echo "=== ok=$ok skip=$skip fail=$fail total=$n ==="
