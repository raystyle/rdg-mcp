//! 迁维任务：打印 lancedb 引擎状态（count + 前几行 id）——容器内
//! 直接诊断 S3 连通与数据可见性（不经 HTTP/MCP 面）。

use loco_rs::prelude::*;

pub struct LanceStatus;

#[async_trait]
impl Task for LanceStatus {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "lance:status".to_string(),
            detail: "lancedb engine status from S3".to_string(),
        }
    }

    async fn run(&self, _app_context: &AppContext, _vars: &task::Vars) -> Result<()> {
        let uri = rdg_core::search::engine::default_uri();
        println!("uri: {uri}");
        match rdg_core::search::engine::open(&uri).await {
            Ok(engine) => {
                let n = rdg_core::search::lance::count(&engine.table)
                    .await
                    .unwrap_or(0);
                println!("count: {n}");
                let hits = rdg_core::search::lance::search_keyword(&engine.table, "golden", 3).await;
                println!("keyword golden: {:?}", hits.map(|h| h.len()));
                let hits2 = rdg_core::search::lance::search_vector(
                    &engine.table,
                    &rdg_core::search::fake_embedding("golden retriever", 64),
                    3,
                )
                .await;
                println!("vector: {:?}", hits2.map(|h| h.len()));
            }
            Err(err) => {
                eprintln!("engine open FAILED: {err}");
            }
        }
        Ok(())
    }
}
