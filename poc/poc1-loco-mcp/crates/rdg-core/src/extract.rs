//! 文本提取（PoC-5 起步面）：纯文本直读 + HTML 去标签。
//! PDF/Office 家族（anydoc/pdf-inspector 血统）下一轮接入。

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
    let text = std::str::from_utf8(bytes).ok()?;
    if is_html {
        Some(strip_html(text))
    } else if is_text {
        Some(text.to_string())
    } else {
        None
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

    #[test]
    fn unsupported_returns_none() {
        assert!(extract_text("a.pdf", "application/pdf", b"%PDF").is_none());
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
