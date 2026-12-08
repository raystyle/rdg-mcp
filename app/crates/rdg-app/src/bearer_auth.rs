//! 段2（owner 2026-12-08 裁）：rdg-mcp 源头原生 bearer 认证。
//!
//! 口径：`RDG_API_KEY` 非空时，`/mcp`（MCP 全族）与 `/api/*` 要求
//! `Authorization: Bearer <RDG_API_KEY>`，不符回 401（JSON 错误体，不泄露细节）；
//! **值为空 / 未设时完全透传**——保证旧部署与 dev 形行为不变。
//!
//! 免认证面（不覆盖）：
//! - Loco 健康面 `/_health`、`/_ping`（容器/编排探活用）
//! - Loco JWT 面 `/api/auth/**`（自有 login/verify 认证，避免双重认证打架）
//!
//! 只吃请求头，不读 query/cookie，不写日志——密钥值零回显。

use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

/// 密钥环境变量名（照 owner 指定口径，不改名）。
pub const ENV_KEY: &str = "RDG_API_KEY";

/// 中间件状态：`None` = 未配密钥（透传），`Some(k)` = 已配（强制 bearer）。
pub type AuthKey = Option<String>;

/// 环境变量值 → 状态。空串/纯空白视同未设（=不加认证，兼容旧部署）。
pub fn key_from_env(raw: Option<String>) -> AuthKey {
    raw.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// 路径按段切分（`/api/auth/x` → ["api","auth","x"]）——按段判定，
/// 避免 `starts_with` 把 `/api/authn` 之类近似名也当成 auth 面放掉。
fn segments(path: &str) -> Vec<&str> {
    path.trim_start_matches('/').split('/').collect()
}

/// 免认证面：Loco 健康面 + Loco JWT 面。
pub fn is_exempt(path: &str) -> bool {
    matches!(
        segments(path).as_slice(),
        ["_health", ..] | ["_ping", ..] | ["api", "auth", ..]
    )
}

/// 需要 bearer 的面：`/mcp` 与 `/api/*`（扣除免认证面）。
pub fn requires_bearer(path: &str) -> bool {
    if is_exempt(path) {
        return false;
    }
    matches!(segments(path).as_slice(), ["mcp", ..] | ["api", ..])
}

/// 从 `Authorization` 头取 token（scheme 大小写不敏感；缺头/非 bearer/空值 → None）。
pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = raw.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    (!token.is_empty()).then_some(token)
}

/// 常量时间比较，避免逐字节早退泄露前缀长度。
pub fn token_matches(presented: &str, expected: &str) -> bool {
    let (a, b) = (presented.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 单请求裁决（纯函数，单测直接覆盖矩阵）。
pub enum Verdict {
    Pass,
    Unauthorized,
}

pub fn decide(path: &str, key: Option<&str>, headers: &HeaderMap) -> Verdict {
    if !requires_bearer(path) {
        return Verdict::Pass;
    }
    // 未配密钥 = 不加认证（兼容旧部署 / dev）
    let Some(expected) = key else {
        return Verdict::Pass;
    };
    match bearer_token(headers) {
        Some(presented) if token_matches(presented, expected) => Verdict::Pass,
        _ => Verdict::Unauthorized,
    }
}

/// 401 响应：JSON 错误体 + WWW-Authenticate，不含任何密钥/内部细节。
pub fn unauthorized() -> Response {
    let body = serde_json::json!({
        "error": "unauthorized",
        "message": "missing or invalid bearer token",
    });
    (
        StatusCode::UNAUTHORIZED,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::WWW_AUTHENTICATE, "Bearer realm=\"rdg-mcp\""),
        ],
        body.to_string(),
    )
        .into_response()
}

/// axum 中间件本体（`after_routes` 里 `router.layer` 挂上）。
pub async fn guard(State(key): State<AuthKey>, req: Request, next: Next) -> Response {
    match decide(req.uri().path(), key.as_deref(), req.headers()) {
        Verdict::Pass => next.run(req).await,
        Verdict::Unauthorized => unauthorized(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, routing::get, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const KEY: &str = "test-key-5f2c";

    fn auth_header(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, v.parse().unwrap());
        h
    }

    /// 与 app.rs 装配同形的最小 Router：路由全放行，认证靠 layer。
    fn app(key: AuthKey) -> Router {
        Router::new()
            .route("/mcp", get(|| async { "mcp" }))
            .route("/api/shelf", get(|| async { "shelf" }))
            .route("/api/auth/login", get(|| async { "login" }))
            .route("/_health", get(|| async { "ok" }))
            .route("/_ping", get(|| async { "pong" }))
            .layer(axum::middleware::from_fn_with_state(key, guard))
    }

    async fn hit(key: AuthKey, path: &str, headers: HeaderMap) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().uri(path).body(Body::empty()).unwrap();
        *req.headers_mut() = headers;
        let resp = app(key).oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).to_string())
    }

    // --- 无密钥 = 行为保持现状（兼容旧部署 / dev）---------------------

    #[tokio::test]
    async fn no_key_allows_api_without_auth() {
        let (st, _, _) = hit(None, "/api/shelf", HeaderMap::new()).await;
        assert_eq!(st, StatusCode::OK);
    }

    #[tokio::test]
    async fn no_key_allows_mcp_without_auth() {
        let (st, _, _) = hit(None, "/mcp", HeaderMap::new()).await;
        assert_eq!(st, StatusCode::OK);
    }

    // --- 有密钥：缺头 / 错 key → 401 ---------------------------------

    #[tokio::test]
    async fn key_set_missing_header_401_on_api() {
        let (st, headers, body) = hit(Some(KEY.into()), "/api/shelf", HeaderMap::new()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert!(headers.contains_key(header::WWW_AUTHENTICATE));
        let v: serde_json::Value = serde_json::from_str(&body).expect("401 body 必须是 JSON");
        assert_eq!(v["error"], "unauthorized");
        assert!(!body.contains(KEY), "401 体不得回显密钥");
    }

    #[tokio::test]
    async fn key_set_missing_header_401_on_mcp() {
        let (st, _, _) = hit(Some(KEY.into()), "/mcp", HeaderMap::new()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn key_set_wrong_token_401() {
        let (st, _, _) = hit(Some(KEY.into()), "/api/shelf", auth_header("Bearer nope")).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn key_set_non_bearer_scheme_401() {
        let (st, _, _) = hit(
            Some(KEY.into()),
            "/api/shelf",
            auth_header(&format!("Basic {KEY}")),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    // --- 有密钥：正确 bearer → 200 -----------------------------------

    #[tokio::test]
    async fn key_set_correct_token_200_on_api() {
        let (st, _, _) = hit(
            Some(KEY.into()),
            "/api/shelf",
            auth_header(&format!("Bearer {KEY}")),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    #[tokio::test]
    async fn key_set_correct_token_200_on_mcp() {
        let (st, _, _) = hit(
            Some(KEY.into()),
            "/mcp",
            auth_header(&format!("Bearer {KEY}")),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    #[tokio::test]
    async fn bearer_scheme_is_case_insensitive() {
        let (st, _, _) = hit(
            Some(KEY.into()),
            "/api/shelf",
            auth_header(&format!("bearer {KEY}")),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // --- 免认证面 ---------------------------------------------------

    #[tokio::test]
    async fn health_face_exempt_with_key_set() {
        for p in ["/_health", "/_ping"] {
            let (st, _, _) = hit(Some(KEY.into()), p, HeaderMap::new()).await;
            assert_eq!(st, StatusCode::OK, "{p} 应放行");
        }
    }

    #[tokio::test]
    async fn loco_jwt_face_not_covered() {
        // /api/auth/* 自有 Loco JWT 认证，不得被 bearer 覆盖（避免双重认证）
        let (st, _, _) = hit(Some(KEY.into()), "/api/auth/login", HeaderMap::new()).await;
        assert_eq!(st, StatusCode::OK);
    }

    // --- 路径矩阵（纯函数） -----------------------------------------

    #[test]
    fn path_matrix() {
        for p in [
            "/mcp",
            "/mcp/",
            "/mcp/message",
            "/api/shelf",
            "/api/",
            "/api/search",
        ] {
            assert!(requires_bearer(p), "{p} 应要求 bearer");
        }
        for p in [
            "/",
            "/_health",
            "/_ping",
            "/api/auth",
            "/api/auth/login",
            "/api/auth/verify/abc",
            "/assets/app-123.js",
            "/foliate/view.js",
        ] {
            assert!(!requires_bearer(p), "{p} 不应要求 bearer");
        }
        // 近名不算 auth 面（避免前缀匹配放太多）
        assert!(requires_bearer("/api/authn"));
    }

    // --- env 解析 + 常量时间比较 ------------------------------------

    #[test]
    fn env_value_normalization() {
        assert_eq!(key_from_env(None), None);
        assert_eq!(key_from_env(Some(String::new())), None);
        assert_eq!(key_from_env(Some("   ".into())), None);
        assert_eq!(key_from_env(Some(" k \n".into())), Some("k".to_string()));
    }

    #[test]
    fn token_compare() {
        assert!(token_matches("abc", "abc"));
        assert!(!token_matches("abc", "abd"));
        assert!(!token_matches("abc", "abcd"));
        assert!(!token_matches("", "abc"));
    }

    #[test]
    fn decide_matrix() {
        let none = HeaderMap::new();
        assert!(matches!(decide("/api/shelf", None, &none), Verdict::Pass));
        assert!(matches!(
            decide("/api/shelf", Some(KEY), &none),
            Verdict::Unauthorized
        ));
        assert!(matches!(
            decide(
                "/api/shelf",
                Some(KEY),
                &auth_header(&format!("Bearer {KEY}"))
            ),
            Verdict::Pass
        ));
        assert!(matches!(
            decide("/_health", Some(KEY), &none),
            Verdict::Pass
        ));
    }
}
