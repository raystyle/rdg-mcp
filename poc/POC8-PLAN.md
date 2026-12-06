# rdg-mcp PoC-8：OCR 能力接入（扫描件 PDF + 图片文件）

> 现状：extract_text 对无文本层 PDF 返回 None（OCR 面留空），
> 图片文件（png/jpg 等）完全不支持。用户问「OCR 能力呢」——补上。
>
> 方案：ppocr-rs（reader_rs 同款内核，纯 Rust CPU，PP-OCRv6 tiny
> 首用下载约 6.2MB，三级回退模型源）+ hayro 页面渲染（2x 白底）。

成功标准（验收）：

1. rdg-core ocr 模块：ocr_bytes(pdf_or_image) → Vec<String>
   （ppocr-rs + hayro，模型缓存自管）
2. extract_text 集成：PDF 无文本层 → OCR 兜底；图片文件 → OCR 直读
   （失败如实 None，不硬失败）
3. MCP search 检索到 OCR 出的文本（端到端）
4. 生产容器重构建（含 ppocr 依赖链）+ 冒烟

## 边界

- tiny 档起步（质量档后置）
- Office 家族（docx 等）仍不带 OCR（有文本层）
