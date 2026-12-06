//! 直链下载（PoC-5）：reqwest 拉字节，限大小限超时，出 content-type。
//! FluxDown 血统的简化直线路（无分段无重试队列——worker 面兜底）。

use std::time::Duration;

/// 下载结果。
pub struct Fetched {
    /// 最终 URL（重定向后）。
    pub final_url: String,
    /// 内容类型（响应头）。
    pub content_type: String,
    /// 字节本体。
    pub bytes: Vec<u8>,
}

/// 下载上限（env 可调；缺省 500MB——与上传面同形）。
pub fn max_bytes() -> usize {
    std::env::var("RDG_MAX_UPLOAD_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(|mb: usize| mb * 1024 * 1024)
        .unwrap_or(500 * 1024 * 1024)
}

/// 下载一个直链（http/https）。SSRF 面：PoC 阶段不拦私网（容器内
/// 单用途），生产前必须补 RFC 6890 私网段拦截（servo-fetch 判例）。
pub async fn fetch_url(url: &str) -> Result<Fetched, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent(concat!("rdg-mcp/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("client build: {e}"))?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("request {url}: {e}"))?;
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let final_url = resp.url().to_string();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("body {url}: {e}"))?;
    if bytes.len() > max_bytes() {
        return Err(format!(
            "too large: {} bytes > {} limit",
            bytes.len(),
            max_bytes()
        ));
    }
    Ok(Fetched {
        final_url,
        content_type,
        bytes: bytes.to_vec(),
    })
}
