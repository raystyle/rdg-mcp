#!/bin/bash
# PoC-8 批量入库：E:/ebook 小 PDF 上传 → OCR/提取 → 索引
# 用法：bash batch-upload.sh <文件清单>（每行一个路径）
LIST="${1:-/tmp/batch5.txt}"
HOST="${HOST:-http://lan-linux.ts.d3fend.cn:8791}"
ok=0; fail=0; n=0
while IFS= read -r f; do
  [ -z "$f" ] && continue
  n=$((n+1))
  name=$(basename "$f")
  echo "[$n] $name"
  if curl -s -m 600 -X POST "$HOST/api/upload" -F "file=@$f" > /tmp/bu.json 2>&1; then
    if grep -q '"uploaded"' /tmp/bu.json; then
      ok=$((ok+1)); echo "    ok: $(head -c 150 /tmp/bu.json)"
    else
      fail=$((fail+1)); echo "    fail: $(head -c 150 /tmp/bu.json)"
    fi
  else
    fail=$((fail+1)); echo "    http fail"
  fi
done < "$LIST"
echo "=== ok=$ok fail=$fail ==="
