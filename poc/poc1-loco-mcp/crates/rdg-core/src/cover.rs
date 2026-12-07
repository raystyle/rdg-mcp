//! PoC-23：封面提取（EPUB 内嵌 cover 图——zip 解包 + OPF 判定）。
//! 判据序（EPUB 3/2 兼容）：manifest `properties="cover-image"` →
//! `<meta name="cover" content="id">` 映射 → 首个 image item 兜底。
//! PDF 首页渲染挂账（渲染器 hayro 兼容后）。

use std::io::Read;

/// 从 EPUB 字节提取封面图。返回 (bytes, content_type)。
pub fn epub_cover(bytes: &[u8]) -> Result<(Vec<u8>, &'static str), String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("epub open: {e}"))?;
    // container.xml → OPF 路径
    let container = read_entry(&mut zip, "META-INF/container.xml")
        .map_err(|e| format!("container read: {e}"))?;
    let opf_path = extract_attr(&container, "rootfile", "full-path")
        .ok_or_else(|| "container.xml 无 OPF 路径".to_string())?;
    let opf = read_entry(&mut zip, &opf_path)
        .map_err(|e| format!("opf read {opf_path}: {e}"))?;
    let base = opf_path.rsplit_once('/').map(|(d, _)| format!("{d}/")).unwrap_or_default();
    // 判据 1：properties="cover-image" 的 item href
    let mut href = opf_item_with_properties(&opf, "cover-image");
    // 判据 2：<meta name="cover" content="id"> → manifest item id 映射
    if href.is_none() {
        if let Some(id) = extract_meta_cover_id(&opf) {
            href = extract_item_href_by_id(&opf, &id);
        }
    }
    // 判据 3：首个 image/* item 兜底（常见 cover 就是第一张图）
    if href.is_none() {
        href = first_image_href(&opf);
    }
    let href = href.ok_or_else(|| "OPF 无 cover 判据命中".to_string())?;
    let path = format!("{base}{href}");
    let ct = match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => "image/jpeg",
    };
    let data = read_entry_bytes(&mut zip, &path)
        .or_else(|_| read_entry_bytes(&mut zip, &href))
        .map_err(|e| format!("cover read {path}: {e}"))?;
    Ok((data, ct))
}

fn read_entry<R: std::io::Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<String, String> {
    let mut buf = Vec::new();
    zip.by_name(name)
        .map_err(|e| format!("{e}"))?
        .read_to_end(&mut buf)
        .map_err(|e| format!("{e}"))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn read_entry_bytes<R: std::io::Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    zip.by_name(name)
        .map_err(|e| format!("{e}"))?
        .read_to_end(&mut buf)
        .map_err(|e| format!("{e}"))?;
    Ok(buf)
}

/// 取标签属性（极简 XML 面——`<rootfile full-path="…">`）。
/// 标签名须整词匹配（`<rootfile` 不吃 `<rootfiles` 前缀撞）。
fn extract_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let needle = format!("<{tag}");
    let mut from = 0usize;
    let tag_pos = loop {
        let pos = lower[from..].find(&needle)? + from;
        // 词边界：标签名后是空白或 >（否则是更长标签名的开头）
        let after = lower[pos + needle.len()..].chars().next()?;
        if after == '>' || after.is_whitespace() {
            break pos;
        }
        from = pos + needle.len();
    };
    let end = lower[tag_pos..].find('>')? + tag_pos;
    let seg = &xml[tag_pos..end];
    let attr = format!("{attr}=");
    let apos = seg.find(&attr)?;
    let rest = &seg[apos + attr.len()..];
    let q = rest.chars().next()?;
    let v = &rest[1..];
    let close = v.find(q)?;
    Some(v[..close].to_string())
}

/// manifest item 里 properties="cover-image" 的 href（属性序不定）。
fn opf_item_with_properties(opf: &str, prop: &str) -> Option<String> {
    for item in opf.split('<').filter(|s| s.starts_with("item ") || s.starts_with("item/")) {
        if item.contains(&format!("properties=\"{prop}\"")) {
            if let Some(href) = extract_attr(&format!("<{item}"), "item", "href") {
                return Some(href);
            }
        }
    }
    None
}

fn extract_meta_cover_id(opf: &str) -> Option<String> {
    for meta in opf.split('<').filter(|s| s.starts_with("meta ") || s.starts_with("meta/")) {
        if meta.contains("name=\"cover\"") {
            return extract_attr(&format!("<{meta}"), "meta", "content");
        }
    }
    None
}

fn extract_item_href_by_id(opf: &str, id: &str) -> Option<String> {
    for item in opf.split('<').filter(|s| s.starts_with("item ") || s.starts_with("item/")) {
        if item.contains(&format!("id=\"{id}\"")) {
            return extract_attr(&format!("<{item}"), "item", "href");
        }
    }
    None
}

fn first_image_href(opf: &str) -> Option<String> {
    for item in opf.split('<').filter(|s| s.starts_with("item ") || s.starts_with("item/")) {
        if item.contains("media-type=\"image/") {
            return extract_attr(&format!("<{item}"), "item", "href");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 门控语料：E:/ebook 真书缺省跳（CI 无盘）。
    #[test]
    fn attr_extract_forms() {
        // 真书形：rootfiles 外层 + 缩进多行（词边界判例回归）
        let xml = r#"<?xml version="1.0"?>
<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
     <rootfile full-path="OEBPS/content.opf" media-type="a"/>
  </rootfiles>
</container>"#;
        assert_eq!(
            extract_attr(xml, "rootfile", "full-path").as_deref(),
            Some("OEBPS/content.opf")
        );
        assert!(extract_attr(xml, "rootfile", "missing").is_none());
    }

    #[test]
    fn opf_cover_criteria() {
        let opf = r#"<manifest>
            <item href="t.html" id="id_1" media-type="application/xhtml+xml"/>
            <item href="cover.jpg" id="cover-image" media-type="image/jpeg" properties="cover-image"/>
        </manifest>"#;
        assert_eq!(
            opf_item_with_properties(opf, "cover-image").as_deref(),
            Some("cover.jpg")
        );
        let opf2 = r#"<metadata><meta name="cover" content="c1"/></metadata>
            <manifest><item id="c1" href="img/c.jpg" media-type="image/jpeg"/></manifest>"#;
        assert_eq!(extract_meta_cover_id(opf2).as_deref(), Some("c1"));
        assert_eq!(
            extract_item_href_by_id(opf2, "c1").as_deref(),
            Some("img/c.jpg")
        );
    }

    #[test]
    fn epub_cover_from_corpus() {
        let sample = "E:/ebook/misc/16800422.epub";
        let Ok(bytes) = std::fs::read(sample) else {
            return; // 语料缺失即跳（门控）
        };
        let (data, ct) = epub_cover(&bytes).expect("真书 EPUB 应有封面");
        assert_eq!(ct, "image/jpeg");
        assert!(data.len() > 1000);
    }
}
