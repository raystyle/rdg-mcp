//! Z-Library EAPI 协议原生实现（PoC-12b）。
//!
//! 协议面（先例：heartleo/zlib internal/zlib——Go 判例直译）：
//! - EAPI = 移动端 API：POST form / GET query + JSON 信封
//!   `{"success":0|1,"error":"..."}`
//! - 认证：remix_userid / remix_userkey（login 端点产出）——
//!   Cookie 与 remix-userid/remix-userkey 头双通道
//! - 下载两跳：`/eapi/book/{id}/{hash}/file` → downloadLink（CDN
//!   直链）→ GET 直链拿书字节
//!
//! 协议判例（实证）：
//! - `source: android` 头必须（search 无它 → Access denied）
//! - 会话过期信封：HTTP 400 + `{"success":0,"error":"Invalid
//!   credentials"|"Please login"}`——与其他失败分类报
//! - 反爬页 status 200 + text/html（DiamWall）——落盘前拒
//! - Chrome UA 伪装正常客户端
//!
//! 会话持久化：RDG_ZLIB_SESSION 文件（默认
//! `<data>/zlib-session.json`，600）——login 产出运行态会话，
//! 重启免重登。
//!
//! login 配置面（用户裁定）：RDG_ZLIB_EMAIL / RDG_ZLIB_PASSWORD
//! env 注入（compose env_file——与 AWS_* 同纪律）。客户端构造：
//! 会话文件在 → 直用；缺席且 env 凭据在 → 自动 login 落文件；
//! 都无 → 未登录态（工具如实报）。
//! 域面：RDG_ZLIB_DOMAIN（缺省 z-lib.gd）。

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 书目条目（search / book 响应的 EAPI 原始形——`any` 字段容忍
/// 服务端数字/字符串双形，eapi_string 归一）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZBook {
    pub id: String,
    pub hash: String,
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub year: i64,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub extension: String,
    #[serde(default)]
    pub filesize: i64,
    #[serde(default)]
    pub cover: String,
}

/// EAPI 原始条目（宽容面）。
#[derive(Debug, Deserialize)]
struct RawBook {
    #[serde(default)]
    id: serde_json::Value,
    #[serde(default)]
    hash: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    year: serde_json::Value,
    #[serde(default)]
    language: String,
    #[serde(default)]
    extension: String,
    #[serde(default)]
    filesize: serde_json::Value,
    #[serde(default)]
    cover: String,
}

/// JSON 值 → 字符串（EAPI 数字/字符串双形归一）。
fn eapi_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn eapi_i64(v: &serde_json::Value) -> i64 {
    eapi_string(v).parse().unwrap_or(0)
}

impl From<RawBook> for ZBook {
    fn from(r: RawBook) -> Self {
        ZBook {
            id: eapi_string(&r.id),
            hash: r.hash,
            title: r.title,
            author: r.author,
            year: eapi_i64(&r.year),
            language: r.language,
            extension: r.extension,
            filesize: eapi_i64(&r.filesize),
            cover: r.cover,
        }
    }
}

/// 检索结果。
#[derive(Debug, Serialize, Deserialize)]
pub struct SearchResult {
    pub books: Vec<ZBook>,
    pub page: u32,
    pub total_pages: u32,
}

/// 会话（login 产出；持久化形）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub remix_userid: String,
    pub remix_userkey: String,
    pub domain: String,
}

/// 会话过期（与网络/拒绝分类）。
#[derive(Debug)]
pub enum ZlibError {
    SessionExpired,
    NotLoggedIn,
    Rejected(String),
    BotProtection(String),
    Network(String),
}

impl std::fmt::Display for ZlibError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ZlibError::SessionExpired => write!(f, "会话过期（重新 login）"),
            ZlibError::NotLoggedIn => write!(f, "未登录"),
            ZlibError::Rejected(e) => write!(f, "服务端拒绝: {e}"),
            ZlibError::BotProtection(u) => write!(f, "反爬页: {u}"),
            ZlibError::Network(e) => write!(f, "网络: {e}"),
        }
    }
}

impl std::error::Error for ZlibError {}

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// EAPI 客户端（会话可注入；login 后持久化）。
pub struct EapiClient {
    http: reqwest::Client,
    domain: String,
    session: Option<Session>,
}

impl EapiClient {
    /// 域取 env（缺省官方 z-lib.gd——官方后缀清单见 zlib 判例，
    /// 镜像面走 env 注入）。
    pub fn new() -> Self {
        let domain = std::env::var("RDG_ZLIB_DOMAIN")
            .unwrap_or_else(|_| "https://z-lib.gd".to_string())
            .trim_end_matches('/')
            .to_string();
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(180))
                .user_agent(USER_AGENT)
                .build()
                .expect("reqwest client"),
            domain,
            session: None,
        }
    }

    pub fn with_session(mut self, s: Session) -> Self {
        self.domain = s.domain.clone();
        self.session = Some(s);
        self
    }

    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    /// 就绪客户端（env 驱动，进程级单例面）：
    /// 1. 会话文件在 → 直用（重启免重登）
    /// 2. 缺席且 RDG_ZLIB_EMAIL/PASSWORD 在 → 自动 login 落文件
    /// 3. 都无 → 未登录（调用方如实报）
    pub async fn ready() -> Result<Self, ZlibError> {
        let mut client = Self::new();
        if let Some(s) = Self::restore() {
            client = client.with_session(s);
            return Ok(client);
        }
        let email = std::env::var("RDG_ZLIB_EMAIL").unwrap_or_default();
        let password = std::env::var("RDG_ZLIB_PASSWORD").unwrap_or_default();
        if !email.trim().is_empty() && !password.is_empty() {
            client.login(&email, &password).await?;
        }
        Ok(client)
    }

    /// 会话文件（缺省 data 目录下；600）。
    fn session_path() -> Result<std::path::PathBuf, ZlibError> {
        if let Ok(p) = std::env::var("RDG_ZLIB_SESSION") {
            return Ok(p.into());
        }
        let dir = std::env::var("RDG_DATA_DIR").unwrap_or_else(|_| "./data".to_string());
        let p = std::path::PathBuf::from(dir).join("zlib-session.json");
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        Ok(p)
    }

    /// 登录并持久化会话（凭据只进文件不进日志）。
    pub async fn login(&mut self, email: &str, password: &str) -> Result<(), ZlibError> {
        let form: Vec<(String, String)> = vec![
            ("email".into(), email.into()),
            ("password".into(), password.into()),
        ];
        let body = self
            .eapi_request("/eapi/user/login", Some(&form), None)
            .await?;
        let doc: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| ZlibError::Rejected(format!("login JSON: {e}")))?;
        if doc["success"].as_i64() != Some(1) {
            let err = doc["error"].as_str().unwrap_or("login was rejected");
            return Err(ZlibError::Rejected(err.to_string()));
        }
        let userid = eapi_string(&doc["user"]["id"]);
        let userkey = doc["user"]["remix_userkey"]
            .as_str()
            .or(doc["user"]["remix_user_key"].as_str())
            .unwrap_or("")
            .to_string();
        if userid.is_empty() || userkey.is_empty() {
            return Err(ZlibError::Rejected(
                "EAPI response did not contain remix credentials".into(),
            ));
        }
        let s = Session {
            remix_userid: userid,
            remix_userkey: userkey,
            domain: self.domain.clone(),
        };
        let path = Self::session_path()?;
        let json = serde_json::to_string_pretty(&s)
            .map_err(|e| ZlibError::Network(e.to_string()))?;
        std::fs::write(&path, json).map_err(|e| ZlibError::Network(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        self.session = Some(s);
        Ok(())
    }

    /// 从持久化文件恢复会话（缺席 None）。
    pub fn restore() -> Option<Session> {
        let path = Self::session_path().ok()?;
        let json = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&json).ok()
    }

    /// 书目检索（page 从 1；count 1-50；ext 过滤可多值）。
    pub async fn search(
        &self,
        query: &str,
        page: u32,
        count: u32,
        exts: &[&str],
    ) -> Result<SearchResult, ZlibError> {
        if self.session.is_none() {
            return Err(ZlibError::NotLoggedIn);
        }
        let mut form: Vec<(String, String)> = vec![
            ("message".into(), query.into()),
            ("page".into(), page.to_string()),
            ("limit".into(), count.clamp(1, 50).to_string()),
        ];
        for e in exts {
            form.push(("extensions[]".into(), e.to_lowercase()));
        }
        let body = self
            .eapi_request("/eapi/book/search", Some(&form), None)
            .await?;
        let doc: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| ZlibError::Rejected(format!("search JSON: {e}")))?;
        if doc["success"].as_i64() != Some(1) {
            let err = doc["error"].as_str().unwrap_or("search was rejected");
            return Err(ZlibError::Rejected(err.to_string()));
        }
        let books: Vec<ZBook> = doc["books"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|b| serde_json::from_value::<RawBook>(b.clone()).ok())
                    .map(ZBook::from)
                    .collect()
            })
            .unwrap_or_default();
        let page = doc["pagination"]["current"].as_u64().unwrap_or(page as u64) as u32;
        let total_pages =
            doc["pagination"]["total_pages"].as_u64().unwrap_or(0) as u32;
        Ok(SearchResult {
            books,
            page: page.max(1),
            total_pages,
        })
    }

    /// 下载书目字节（两跳：file 端点解析 → CDN 直链 GET）。
    /// 返回 (filename, content_type, bytes)。PDF 立即可检索；
    /// epub 走 zip 面挂账。
    pub async fn download(&self, id: &str, hash: &str) -> Result<(String, String, Vec<u8>), ZlibError> {
        if self.session.is_none() {
            return Err(ZlibError::NotLoggedIn);
        }
        let path = format!("/eapi/book/{id}/{hash}/file");
        let body = self.eapi_request(&path, None, None).await?;
        let doc: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| ZlibError::Rejected(format!("file JSON: {e}")))?;
        if doc["success"].as_i64() != Some(1) {
            let err = doc["error"].as_str().unwrap_or("file request was rejected");
            return Err(ZlibError::Rejected(err.to_string()));
        }
        let link = ["file", "downloadLink"]
            .iter()
            .find_map(|k| doc[k]["downloadLink"].as_str())
            .or(doc["downloadLink"].as_str())
            .or(doc["url"].as_str())
            .or(doc["link"].as_str())
            .unwrap_or("");
        if link.is_empty() {
            return Err(ZlibError::Rejected("EAPI returned no file link".into()));
        }
        let url = if link.starts_with("http") {
            link.to_string()
        } else {
            format!("{}{}", self.domain, link)
        };
        // CDN 跳：GET 直链（长超时无总限——下载大件分钟级合法）
        let resp = self
            .http
            .get(&url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| ZlibError::Network(e.to_string()))?;
        let status = resp.status();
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
            .map_err(|e| ZlibError::Network(e.to_string()))?;
        if !status.is_success() {
            return Err(ZlibError::Rejected(format!("HTTP {status}")));
        }
        // 判例：反爬页 status 200 + text/html——落盘前必拒
        let is_html = content_type.contains("text/html")
            || content_type.contains("application/xhtml+xml");
        if is_html {
            return Err(ZlibError::BotProtection(final_url));
        }
        if bytes.len() > crate::fetch::max_bytes() {
            return Err(ZlibError::Rejected(format!(
                "book too large >{}MB",
                crate::fetch::max_bytes() / (1024 * 1024)
            )));
        }
        let filename = format!("{id}.{}", ext_from_type(&content_type));
        Ok((filename, content_type, bytes.to_vec()))
    }

    /// EAPI 请求核（协议判例全在这）：
    /// - POST form + `source: android` 头（search 无它必拒）
    /// - 认证双通道：Cookie + remix-userid/remix-userkey 头
    /// - 会话过期信封分类（Invalid credentials / Please login）
    async fn eapi_request(
        &self,
        path: &str,
        form: Option<&[(String, String)]>,
        query: Option<&[(String, String)]>,
    ) -> Result<Vec<u8>, ZlibError> {
        let url = format!("{}{}", self.domain, path);
        let mut req = if let Some(form) = form {
            self.http.post(&url).form(form)
        } else {
            self.http.get(&url)
        };
        if let Some(q) = query {
            req = req.query(q);
        }
        req = req.header("source", "android").header("Accept", "application/json");
        if let Some(s) = &self.session {
            req = req
                .header("remix-userid", &s.remix_userid)
                .header("remix-userkey", &s.remix_userkey)
                .header("Cookie", format!(
                    "remix_userid={}; remix_userkey={}",
                    s.remix_userid, s.remix_userkey
                ));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ZlibError::Network(e.to_string()))?;
        let status = resp.status();
        let body: Vec<u8> = resp
            .bytes()
            .await
            .map_err(|e| ZlibError::Network(e.to_string()))?
            .to_vec();
        // 会话过期信封（非 login 端点 + 已带会话）
        if !path.ends_with("/login") && self.session.is_some() {
            if let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&body) {
                let success = doc["success"].as_i64();
                let error = doc["error"].as_str().unwrap_or("").trim().to_lowercase();
                if success == Some(0)
                    && (error == "invalid credentials" || error == "please login")
                {
                    return Err(ZlibError::SessionExpired);
                }
            }
        }
        if !status.is_success() {
            // 非 2xx 但带 JSON 信封 → 服务端语义错（"daily limit"）
            if serde_json::from_slice::<serde_json::Value>(&body).is_ok() {
                return Ok(body);
            }
            return Err(ZlibError::Rejected(format!("HTTP {status}")));
        }
        Ok(body)
    }
}

fn ext_from_type(content_type: &str) -> &'static str {
    if content_type.contains("pdf") {
        "pdf"
    } else if content_type.contains("epub") {
        "epub"
    } else if content_type.contains("mobipocket") {
        "mobi"
    } else {
        "bin"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_book_dual_shape() {
        let raw: RawBook = serde_json::from_str(
            r#"{"id":123,"hash":"abc","title":"Dune","year":1965,"filesize":1048576}"#,
        )
        .unwrap();
        let b: ZBook = raw.into();
        assert_eq!(b.id, "123");
        assert_eq!(b.year, 1965);
        assert_eq!(b.filesize, 1048576);
    }

    #[test]
    fn raw_book_string_shape() {
        let raw: RawBook = serde_json::from_str(
            r#"{"id":"456","hash":"x","title":"T","filesize":"2048"}"#,
        )
        .unwrap();
        let b: ZBook = raw.into();
        assert_eq!(b.id, "456");
        assert_eq!(b.filesize, 2048);
    }

    #[test]
    fn session_json_roundtrip() {
        let s = Session {
            remix_userid: "42".into(),
            remix_userkey: "k".into(),
            domain: "https://z-lib.gd".into(),
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(back.remix_userid, "42");
    }
}
