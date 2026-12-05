//! rdg-core：框架无关的业务核心。不依赖 Loco/Axum——Loco 类型只在
//! app 壳边界转译。PoC-4（检索内核物化：zvec/lancedb + 嵌入）将
//! 落位本 crate，届时这里长出 Storage trait / SearchCore trait。

pub mod storage {
    //! 存储操作逻辑（由 app 壳传入具体 SDK 实现 trait 对象）。

    /// 存储操作抽象：upload/download/delete 三操作。
    /// Loco Storage（或未来直连 aws-sdk-s3）在 app 壳实现此 trait。
    pub trait StorageOps {
        /// 上传字节到键。
        fn upload(
            &self,
            key: &str,
            body: &[u8],
        ) -> impl std::future::Future<Output = Result<(), String>> + Send;
        /// 下载键内容。
        fn download(
            &self,
            key: &str,
        ) -> impl std::future::Future<Output = Result<Vec<u8>, String>> + Send;
        /// 删除键。
        fn delete(&self, key: &str) -> impl std::future::Future<Output = Result<(), String>> + Send;
    }

    /// rustfs 桶 roundtrip 验证：上传探测件 → 回读比对 → 删除。
    /// 返回结构化结果（rdg-types::storage::StorageRoundtrip 形态的
    /// serde_json::Value，避免 core 依赖具体 DTO 版本演进）。
    pub async fn roundtrip<S: StorageOps>(
        ops: &S,
        bucket: &'static str,
        endpoint: &'static str,
    ) -> serde_json::Value {
        let key = format!("poc/probe-{}.txt", chrono_probe_timestamp());
        let body = b"rdg-mcp storage roundtrip";
        let upload_ok = ops.upload(&key, body).await.is_ok();
        let downloaded: Option<Vec<u8>> = if upload_ok {
            ops.download(&key).await.ok()
        } else {
            None
        };
        let content_matches = downloaded.is_some_and(|bytes| bytes.as_slice() == body);
        let delete_ok = ops.delete(&key).await.is_ok();
        serde_json::json!({
            "storage_driver": "aws(s3)",
            "bucket": bucket,
            "endpoint": endpoint,
            "upload_ok": upload_ok,
            "content_matches": content_matches,
            "delete_ok": delete_ok,
            "roundtrip": upload_ok && content_matches && delete_ok,
        })
    }

    fn chrono_probe_timestamp() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::storage::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// 内存假存储：验证 roundtrip 纯逻辑（无网络无 SDK）。
    struct MemStore {
        map: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl StorageOps for MemStore {
        async fn upload(&self, key: &str, body: &[u8]) -> Result<(), String> {
            self.map
                .lock()
                .map_err(|e| e.to_string())?
                .insert(key.to_string(), body.to_vec());
            Ok(())
        }
        async fn download(&self, key: &str) -> Result<Vec<u8>, String> {
            self.map
                .lock()
                .map_err(|e| e.to_string())?
                .get(key)
                .cloned()
                .ok_or_else(|| "not found".to_string())
        }
        async fn delete(&self, key: &str) -> Result<(), String> {
            self.map
                .lock()
                .map_err(|e| e.to_string())?
                .remove(key);
            Ok(())
        }
    }

    #[tokio::test]
    async fn roundtrip_all_green_on_mem_store() {
        let store = MemStore {
            map: Mutex::new(HashMap::new()),
        };
        let out = roundtrip(&store, "test-bucket", "mem://").await;
        assert_eq!(out["roundtrip"], serde_json::json!(true));
        assert_eq!(out["bucket"], "test-bucket");
    }
}
