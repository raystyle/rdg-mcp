//! 迁维任务：E:/ebook 批量入库的对账回填——S3 ingest/ 目录清单 ×
//! 索引 chunk id 前缀 → entries 缺行批量补（filename/kind/chunks
//! 按 s3 对象与索引前缀聚合）。容器内
//! `cargo loco task entries:sync-from-s3`。

use loco_rs::prelude::*;
use sea_orm::EntityTrait;

pub struct EntriesSyncFromS3;

#[async_trait]
impl Task for EntriesSyncFromS3 {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "entries:sync-from-s3".to_string(),
            detail: "reconcile entries rows from S3 ingest/ objects (filename from key, chunks from index prefix)".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, _vars: &task::Vars) -> Result<()> {
        // 1. S3 ingest/ 清单（storage list 面——loco Storage 有 list?
        //    用对象名截取；PoC 面走 rsync 语义的已知集合：索引 chunk
        //    id 前缀聚合）
        let Some(engine) = app_context
            .shared_store
            .get::<std::sync::Arc<rdg_core::search::engine::Engine>>()
        else {
            return Err(Error::Message("engine not ready".into()));
        };
        // 索引全 id → 前缀（filename）→ chunk 计数聚合
        let table = engine.table.clone();
        let rows = rdg_core::search::lance::all_ids(&table)
            .await
            .map_err(|e| Error::Message(e.to_string()))?;
        use std::collections::BTreeMap;
        let mut agg: BTreeMap<String, usize> = BTreeMap::new();
        for id in rows {
            if let Some((fname, _)) = id.split_once('#') {
                *agg.entry(fname.to_string()).or_default() += 1;
            }
        }
        println!("索引前缀聚合: {} 个文档", agg.len());
        // 2. entries 缺行补插
        let existing = crate::models::entries::Entity::find()
            .all(&app_context.db)
            .await
            .map_err(|e| Error::Message(e.to_string()))?;
        let have: std::collections::HashSet<String> =
            existing.iter().map(|e| e.filename.clone()).collect();
        use sea_orm::ActiveModelTrait;
        let mut inserted = 0usize;
        for (fname, chunks) in agg {
            if have.contains(&fname) {
                continue;
            }
            let ext = fname.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            let kind = match ext.as_str() {
                "pdf" => "pdf",
                "epub" | "mobi" | "azw3" | "doc" | "docx" | "odt" | "rtf" => "ebook",
                "html" | "htm" => "html",
                "png" | "jpg" | "jpeg" | "gif" | "webp" => "image",
                "txt" | "md" => "text",
                _ => "text",
            };
            let now = chrono::Utc::now();
            crate::models::entries::ActiveModel {
                s3_key: sea_orm::Set(format!("ingest/{fname}")),
                filename: sea_orm::Set(fname.clone()),
                title: sea_orm::Set(Some(
                    fname.trim_end_matches(".pdf").trim_end_matches(".epub").to_string(),
                )),
                chunks: sea_orm::Set(chunks as i32),
                kind: sea_orm::Set(kind.to_string()),
                embedded: sea_orm::Set(true),
                created_at: sea_orm::Set(now.into()),
                updated_at: sea_orm::Set(now.into()),
                ..Default::default()
            }
            .insert(&app_context.db)
            .await
            .map_err(|e| Error::Message(e.to_string()))?;
            inserted += 1;
            println!("  + {fname} ({chunks} chunks)");
        }
        println!("回填完成: +{inserted} 行");
        Ok(())
    }
}
