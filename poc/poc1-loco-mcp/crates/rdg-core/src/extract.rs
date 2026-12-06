//! 文本提取（PoC-5/6 + PoC-8 OCR + PoC-16 anydoc 家族）：
//! 纯文本直读 + HTML 去标签 + PDF 文本层（pdf-inspector 双引擎）+
//! 图片 OCR（ppocr-rs）+ Office/ebook 家族（anydoc——reader_rs
//! 血统判例：epub/docx/odt/rtf→GFM markdown）。
//! 扫描 PDF 整页渲染待 hayro 兼容（bytemuck 判例）。

/// 按扩展名/content-type 提取纯文本。不支持的类型返回 None
/// （调用方如实记 skipped，不硬失败）。
pub fn extract_text(filename: &str, content_type: &str, bytes: &[u8]) -> Option<String> {
    let ext = filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let is_html = content_type.contains("text/html") || ext == "html" || ext == "htm";
    let is_text = content_type.contains("text/plain")
        || ext == "txt"
        || ext == "md"
        || ext == "markdown"
        || content_type.is_empty();
    // 魔数探测优先于扩展名：arxiv 直链无扩展名但字节是 PDF
    // （%PDF 头）；anydoc 家族同理走 from_bytes 魔数。
    let is_pdf =
        content_type.contains("application/pdf") || ext == "pdf" || bytes.starts_with(b"%PDF");
    if is_pdf {
        return extract_pdf(bytes);
    }
    // anydoc 家族（PoC-16）：epub/mobi/azw3/doc/docx/odt/rtf/…
    // 先按扩展名，再按 content-type 兜（zlib 下载的 epub 走这里）
    if anydoc::Format::from_extension(&ext).is_some() {
        return extract_anydoc(bytes, &ext);
    }
    let ebook_ct = matches!(
        content_type,
        "application/epub+zip"
            | "application/x-mobipocket-ebook"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.oasis.opendocument.text"
            | "application/rtf"
    );
    if ebook_ct {
        if let Some(format) = anydoc::Format::from_bytes(bytes) {
            return anydoc::to_markdown_bytes(bytes, format)
                .ok()
                .map(|text| squeeze_blank_lines(&text))
                .filter(|t| !t.is_empty());
        }
    }
    // 图片面：OCR 直读（PoC-8；引擎不可用/识别空 → None 如实 skip）
    let is_image = matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "tiff" | "tif"
    ) || content_type.starts_with("image/");
    if is_image {
        return crate::ocr::ocr_image_bytes(bytes).map(|lines| lines.join("
"));
    }
    let text = std::str::from_utf8(bytes).ok()?;
    if is_html {
        Some(strip_html(text))
    } else if is_text {
        Some(text.to_string())
    } else {
        None
    }
}

/// PDF 文本层提取：pdf-inspector 布局管线优先（多栏阅读序、needs_ocr
/// 检出——reader_rs 主引擎），pdf-extract 兜底（内存路径，无临时文件）。
/// 判例：pdf-inspector Ok 但文本空（解析退化/真扫描件）一律回落
/// pdf-extract——两路都空才 None（OCR 渲染位待 hayro 兼容）。
fn extract_pdf(bytes: &[u8]) -> Option<String> {
    let tmp_path = std::env::temp_dir().join(format!(
        "rdg-pdf-{}.pdf",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    if let Some(tmp) = tmp_path.to_str() {
        if std::fs::write(tmp, bytes).is_ok() {
            let inspected = pdf_inspector::extract_pages_markdown(std::path::Path::new(tmp), None);
            let _ = std::fs::remove_file(tmp);
            if let Ok(result) = inspected {
                let text: String = result
                    .pages
                    .into_iter()
                    .map(|p| p.markdown)
                    .collect::<Vec<_>>()
                    .join("\n");
                let squeezed = squeeze_blank_lines(&text);
                if !squeezed.is_empty() {
                    return Some(squeezed);
                }
            }
        }
    }
    pdf_extract_fallback(bytes)
}

/// 压空行与分页符（多页 join 后清理）。
fn squeeze_blank_lines(text: &str) -> String {
    let cleaned = text.replace('\u{c}', "\n").replace("\r\n", "\n");
    let mut out = String::with_capacity(cleaned.len());
    let mut blank_run = 0;
    for line in cleaned.lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out.trim().to_string()
}

/// anydoc 家族提取（PoC-16）：epub/docx/odt/rtf/… → GFM markdown。
/// reader_rs 同款引擎（P0009 血统）；失败如实 None。
fn extract_anydoc(bytes: &[u8], ext: &str) -> Option<String> {
    let format = anydoc::Format::from_extension(ext)?;
    let markdown = anydoc::to_markdown_bytes(bytes, format).ok()?;
    let squeezed = squeeze_blank_lines(&markdown);
    if squeezed.is_empty() {
        None
    } else {
        Some(squeezed)
    }
}

/// pdf-extract 兜底（内存路径）。
fn pdf_extract_fallback(bytes: &[u8]) -> Option<String> {
    let raw = pdf_extract::extract_text_from_mem(bytes).ok()?;
    let squeezed = squeeze_blank_lines(&raw);
    if squeezed.is_empty() {
        None
    } else {
        Some(squeezed)
    }
}

/// 极简 HTML→文本：去 script/style 块再剥标签。Readability 级
/// 正文提取（reader/servo-fetch 血统）后续接，此处只求「能进索引」。
fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    // 去 script/style 内容块
    loop {
        let lower = rest.to_ascii_lowercase();
        let cut = ["<script", "<style"]
            .iter()
            .filter_map(|tag| lower.find(tag))
            .min();
        let Some(start) = cut else { break };
        // 取 start 之后**最近的**闭合标签（任一种）——or_else 先 script
        // 会把 style 块砍到文档尾的 script 闭合，吞掉中间正文
        let close = [
            lower[start..].find("</script>").map(|i| i + start),
            lower[start..].find("</style>").map(|i| i + start),
        ]
        .into_iter()
        .flatten()
        .min();
        match close {
            Some(end) if end > start => {
                let end_tag_len = if lower[end..].starts_with("</script>") { 9 } else { 8 };
                out.push_str(&rest[..start]);
                rest = &rest[end + end_tag_len..];
            }
            _ => {
                out.push_str(&rest[..start]);
                rest = &rest[start..];
                break;
            }
        }
    }
    out.push_str(rest);
    // 剥剩余标签
    let mut text = String::with_capacity(out.len() / 2);
    let mut in_tag = false;
    for c in out.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    // 压空白
    let mut squeezed = String::with_capacity(text.len());
    let mut last_ws = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !last_ws {
                squeezed.push(' ');
            }
            last_ws = true;
        } else {
            squeezed.push(c);
            last_ws = false;
        }
    }
    squeezed.trim().to_string()
}

/// 分块（PoC-5 简化）：按字符预算切，块内带回吸换行（know-mcp 思想
/// 的最简版；token 预算自适应分块后续）。
pub fn chunk_text(text: &str, chunk_chars: usize) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if current.len() + line.len() + 1 > chunk_chars && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        chunks.push(current);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_text_strips_and_squeezes() {
        let html = "<html><head><style>.x{}</style></head><body><h1>Title</h1><script>evil()</script><p>Hello  world</p></body></html>";
        let text = extract_text("a.html", "text/html", html.as_bytes()).unwrap();
        assert!(text.contains("Title"));
        assert!(text.contains("Hello world"));
        assert!(!text.contains("evil"));
        assert!(!text.contains("<"));
    }

    #[test]
    fn plain_text_passthrough() {
        let out = extract_text("a.txt", "text/plain", b"hello line").unwrap();
        assert_eq!(out, "hello line");
    }

    /// 真语料 gated：E:/ebook 有真 PDF 才跑（CI 无盘跳过——
    /// materials.rs 门控语料判例同形）
    #[test]
    fn pdf_with_text_layer_extracts() {
        let sample = "E:/ebook/native-dev/python docker handbook.pdf";
        let Ok(bytes) = std::fs::read(sample) else {
            return; // 语料缺失即跳过（门控）
        };
        let out = extract_text("a.pdf", "application/pdf", &bytes);
        assert!(out.is_some(), "真书 PDF 应有文本层");
        assert!(out.unwrap().to_lowercase().contains("rust"));
    }

    #[test]
    fn empty_pdf_returns_none() {
        // 空/坏 PDF：pdf-extract 报错或提取为空 → None（OCR 面接管）
        assert!(extract_text("bad.pdf", "application/pdf", b"not a pdf").is_none());
    }

    #[test]
    fn chunking_respects_budget() {
        let text = (0..50).map(|i| format!("line-{i}")).collect::<Vec<_>>().join("\n");
        let chunks = chunk_text(&text, 100);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.len() <= 120));
    }

    #[test]
    fn empty_text_no_chunks() {
        assert!(chunk_text("", 100).is_empty());
        assert!(chunk_text("   \n  ", 100).is_empty());
    }
}
