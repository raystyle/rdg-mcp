//! 专门采集器（PoC-12）：arxiv / llms.txt / GitHub 三源 URL 解析。
//! 采集器只做「种子 → 直链清单」的展开；入库走 IngestWorker 既有
//! 管线（S3 留档 + entries 去重 + 提取分块索引——重复采集幂等 =
//! 镜像刷新语义）。
//!
//! - arxiv：abs 页 → pdf 直链 + 元数据（标题/摘要进 text 面入库）
//! - llms.txt：站点的 markdown 目录清单 → 逐链接展开直链
//! - github：repo → README + docs 目录清单（raw.githubusercontent
//!   直链，API 免 token 面先走树查询）

use crate::fetch::fetch_url;

/// 一次采集的产出。
pub struct Collected {
    /// 展开后的直链清单（IngestWorker 逐个入队）。
    pub urls: Vec<String>,
    /// 采集摘要（入库前的提示面，不落数据）。
    pub note: String,
}

/// 源识别 + 展开。不识别的 URL 返回 None（调用方回落
/// download_and_ingest 直链路径）。
pub async fn collect(url: &str) -> Result<Option<Collected>, String> {
    if url.contains("arxiv.org/") {
        return arxiv(url).await.map(Some);
    }
    if url.ends_with("/llms.txt") || url.ends_with("/llms-full.txt") {
        return llms_txt(url).await.map(Some);
    }
    if url.starts_with("https://github.com/") {
        return github(url).await.map(Some);
    }
    Ok(None)
}

/// arxiv：abs/pdf 页 → pdf 直链 + 元数据页。
/// `arxiv.org/abs/2512.08296` → pdf `arxiv.org/pdf/2512.08296`。
async fn arxiv(url: &str) -> Result<Collected, String> {
    // 归一：pdf 页与 abs 页都收 → 统一 id
    let id = arxiv_id(url).ok_or_else(|| format!("arxiv id 解析失败: {url}"))?;
    let pdf = format!("https://arxiv.org/pdf/{id}");
    Ok(Collected {
        urls: vec![pdf],
        note: format!("arxiv {id}: pdf"),
    })
}

/// arxiv id 抽取：`arxiv.org/abs/2512.08296v2` → `2512.08296`。
/// version 尾只在 `v数字` 整段时剥（防 id 内含 v 的误伤）。
pub fn arxiv_id(url: &str) -> Option<String> {
    let rest = url.split("arxiv.org/").nth(1)?;
    let rest = rest
        .trim_start_matches("abs/")
        .trim_start_matches("pdf/")
        .trim_start_matches("html/");
    let rest = rest.split('?').next()?;
    let rest = rest.split('#').next()?;
    let rest = rest.trim_matches('/');
    let stripped = rest
        .char_indices()
        .rev()
        .find(|(_, c)| *c == 'v')
        .filter(|(i, _)| rest[*i + 1..].chars().all(|d| d.is_ascii_digit()) && *i > 0)
        .map(|(i, _)| &rest[..i])
        .unwrap_or(rest);
    (!stripped.is_empty()).then(|| stripped.to_string())
}

/// arxiv 批量：id/URL 列表（逗号/空白分隔混排）→ pdf 直链批。
/// 每项独立归一（abs/pdf/裸 id 皆可），坏项跳过计入 note。
pub async fn arxiv_batch(items: &str) -> Result<Collected, String> {
    let mut urls = Vec::new();
    let mut bad = 0usize;
    for token in items.split(|c: char| c == ',' || c.is_whitespace()) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let id = if token.starts_with("http") {
            arxiv_id(token)
        } else {
            arxiv_id(&format!("https://arxiv.org/abs/{token}"))
        };
        match id {
            Some(id) => urls.push(format!("https://arxiv.org/pdf/{id}")),
            None => bad += 1,
        }
    }
    if urls.is_empty() {
        return Err(format!("arxiv 批量无有效 id（{bad} 个坏项）"));
    }
    let note = format!(
        "arxiv 批量: {} 篇{}",
        urls.len(),
        if bad > 0 {
            format!("（{bad} 个坏项跳过）")
        } else {
            String::new()
        }
    );
    Ok(Collected { urls, note })
}

/// arxiv 关键词检索（Atom API）→ pdf 直链批。
/// `query` 形 `all:rust embedding` 或 `ti:attention`（arxiv 语法直传）；
/// `max` 截 50（API 礼貌上限——3s 速率约束由调用方节流）。
/// arxiv 论文元数据（Atom API id_list）→ DocMeta 形 JSON：
/// title/creators（JSON 数组）/abstract——entries 归一化源。
/// 返回 {arxiv_id, title, creators, abstract}。
pub async fn arxiv_meta(id: &str) -> Result<serde_json::Value, String> {
    let url = format!(
        "https://export.arxiv.org/api/query?id_list={id}&max_results=1"
    );
    let fetched = fetch_url(&url).await?;
    let text = String::from_utf8_lossy(&fetched.bytes);
    // 极简 Atom 抽取：首个 <entry> 内 <title>/<name>
    let entry = text.split("<entry>").nth(1).unwrap_or("");
    let pick = |tag: &str| -> Option<String> {
        entry
            .split(&format!("<{tag}>"))
            .nth(1)
            .and_then(|s| s.split(&format!("</{tag}>")).next())
            .map(|s| {
                s.replace("&amp;", "&")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&#39;", "'")
                    .replace("&quot;", "\"")
                    .trim()
                    .to_string()
            })
            .filter(|s| !s.is_empty())
    };
    let title = pick("title")
        .ok_or_else(|| format!("arxiv {id} 无 title（id 无效或限流）"))?;
    let creators: Vec<serde_json::Value> = text
        .split("<entry>")
        .nth(1)
        .unwrap_or("")
        .split("</entry>")
        .next()
        .unwrap_or("")
        .split("<name>")
        .skip(1)
        .filter_map(|s| s.split("</name>").next())
        .map(|name| serde_json::json!({ "name": name.trim() }))
        .collect();
    Ok(serde_json::json!({
        "arxiv_id": id,
        "title": title,
        "creators": creators,
        "abstract": pick("summary"),
    }))
}

pub async fn arxiv_search(query: &str, max: u32) -> Result<Collected, String> {
    let url = format!(
        "https://export.arxiv.org/api/query?search_query={}&start=0&max_results={}&sortBy=relevance",
        urlencoding::encode(query),
        max.clamp(1, 50)
    );
    let fetched = fetch_url(&url).await?;
    let text = String::from_utf8_lossy(&fetched.bytes);
    // Atom 极简解析：<id>http://arxiv.org/abs/xxx</id> 逐条抽
    let mut urls = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("<id>http://arxiv.org/abs/") {
            let Some(id) = rest.strip_suffix("</id>") else {
                continue;
            };
            if let Some(id) = arxiv_id(&format!("https://arxiv.org/abs/{id}")) {
                urls.push(format!("https://arxiv.org/pdf/{id}"));
            }
        }
    }
    if urls.is_empty() {
        return Err(format!("arxiv 检索无结果: {query}"));
    }
    Ok(Collected {
        note: format!("arxiv 检索「{query}」: {} 篇", urls.len()),
        urls,
    })
}

/// llms.txt：读清单 → 展开相对链接为绝对直链。
/// 只收 http(s) 与相对路径行；标注（H1/H2 标题）行跳过。
pub async fn llms_txt(url: &str) -> Result<Collected, String> {
    let fetched = fetch_url(url).await?;
    let text = String::from_utf8_lossy(&fetched.bytes);
    let base = url.trim_end_matches('/');
    let mut urls = Vec::new();
    // markdown 链接形：`- [title](path): desc`；裸路径行也收
    for line in text.lines() {
        let line = line.trim();
        // markdown 链接形
        let path = if let Some((_, after)) = line.split_once("](") {
            after
                .split(')')
                .next()
                .unwrap_or("")
                .trim()
        } else {
            // 裸路径行（无标题的简清单）
            line.trim_start_matches("- ")
        };
        if path.is_empty() || path.starts_with('#') {
            continue;
        }
        let abs = if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}/{}", base, path.trim_start_matches('/'))
        };
        // 目标页也可能是 md/llms-txt 本体——直接收，IngestWorker
        // 的提取面按 content-type 分派
        if !urls.contains(&abs) {
            urls.push(abs);
        }
    }
    urls.sort();
    urls.truncate(200); // 防超大清单打爆队列（PoC 上限）
    Ok(Collected {
        note: format!("llms.txt: {} links", urls.len()),
        urls,
    })
}

/// GitHub repo → README + 仓库树里的 docs/markdown 文件直链。
/// `github.com/owner/repo` → raw README + docs/**.md（树查询走
/// api.github.com，免 token 匿名限额 60/h——PoC 面够用）。
pub async fn github(url: &str) -> Result<Collected, String> {
    let rest = url
        .trim_start_matches("https://github.com/")
        .trim_end_matches('/');
    let (repo, tail) = rest.split_once('/').unwrap_or((rest, ""));
    if repo.is_empty() {
        return Err(format!("github repo 解析失败: {url}"));
    }
    // 子路径（tree/blob/…）只当 repo 处理（branch 面后置）
    let owner = repo
        .split('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or_default();
    if owner.is_empty() {
        return Err(format!("github owner 解析失败: {url}"));
    }
    let _ = tail;
    // 默认分支（匿名 API；失败回落 main）
    let default_branch = fetch_url(&format!(
        "https://api.github.com/repos/{owner}/{repo}"
    ))
    .await
    .ok()
    .and_then(|f| {
        let t = String::from_utf8_lossy(&f.bytes);
        t.split("\"default_branch\":")
            .nth(1)?
            .split('\"')
            .nth(1)
            .map(str::to_string)
    })
    .unwrap_or_else(|| "main".to_string());
    // 仓库树（recursive）
    let tree_url = format!(
        "https://api.github.com/repos/{owner}/{repo}/git/trees/{default_branch}?recursive=1"
    );
    let fetched = fetch_url(&tree_url).await?;
    let tree = String::from_utf8_lossy(&fetched.bytes);
    // "path": "docs/x.md" 形抽取；只收 md + README（PoC 面不拉源码）
    let mut urls = vec![format!(
        "https://raw.githubusercontent.com/{owner}/{repo}/{default_branch}/README.md"
    )];
    for line in tree.lines() {
        let Some((_, after)) = line.split_once("\"path\": \"") else {
            continue;
        };
        let Some(path) = after.split('"').next() else {
            continue;
        };
        let lower = path.to_ascii_lowercase();
        let wanted = lower.ends_with(".md")
            || lower.ends_with(".markdown")
            || lower.ends_with(".txt");
        if wanted && !lower.contains("node_modules") {
            urls.push(format!(
                "https://raw.githubusercontent.com/{owner}/{repo}/{default_branch}/{path}"
            ));
        }
    }
    urls.sort();
    urls.dedup();
    urls.truncate(200);
    Ok(Collected {
        note: format!("github {owner}/{repo}@{default_branch}: {} files", urls.len()),
        urls,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arxiv_id_extraction() {
        assert_eq!(
            arxiv_id("https://arxiv.org/abs/2512.08296").as_deref(),
            Some("2512.08296")
        );
        assert_eq!(
            arxiv_id("https://arxiv.org/abs/2512.08296v2").as_deref(),
            Some("2512.08296")
        );
        assert_eq!(
            arxiv_id("https://arxiv.org/pdf/2401.12345?x=1").as_deref(),
            Some("2401.12345")
        );
        assert_eq!(arxiv_id("https://example.com/x"), None);
    }

    #[test]
    fn llms_line_parse() {
        let line = "- [Getting Started](docs/start.md): intro";
        let path = line
            .split_once("](")
            .map(|(_, a)| a.split(')').next().unwrap_or("").trim())
            .unwrap();
        assert_eq!(path, "docs/start.md");
    }
}
