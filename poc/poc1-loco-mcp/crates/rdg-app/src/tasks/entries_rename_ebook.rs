//! 迁维任务：E:/ebook 存量书（rdg-b2-N.pdf 机器名）→ 真书名元数据
//! 回填。映射源 = 本机 E:/ebook 文件清单（序号对应——批量脚本按
//! small45.txt 顺序传：rdg-b2-<N>.pdf = 清单第 N 项）。
//! 传参：--vars mapping=/path/mapping.json
//! mapping 形：{"rdg-b2-7.pdf": {"title": "...", "creators": "...", "pub_date": "..."}}

use loco_rs::prelude::*;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

pub struct EntriesRenameMap;

#[async_trait]
impl Task for EntriesRenameMap {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "entries:rename-map".to_string(),
            detail: "apply JSON mapping {filename: {title, creators, ...}} to entries rows".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let path = vars.cli_arg("mapping")?.to_string();
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| Error::Message(format!("读 {path}: {e}")))?;
        let map: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|e| Error::Message(format!("解析 mapping: {e}")))?;
        let entries = map
            .as_object()
            .ok_or_else(|| Error::Message("mapping 须 {filename: {...}}".into()))?;
        use sea_orm::ActiveModelTrait;
        let mut n = 0usize;
        for (fname, meta) in entries {
            let Some(row) = crate::models::entries::Entity::find()
                .filter(crate::models::entries::Column::Filename.eq(fname))
                .one(&app_context.db)
                .await
                .map_err(|e| Error::Message(e.to_string()))?
            else {
                println!("跳过（不在库）: {fname}");
                continue;
            };
            crate::models::entries::ActiveModel {
                id: sea_orm::Set(row.id),
                title: sea_orm::Set(meta.get("title").and_then(|v| v.as_str()).map(str::to_string)),
                creators: sea_orm::Set(
                    meta.get("creators").and_then(|v| v.as_str()).map(str::to_string),
                ),
                pub_date: sea_orm::Set(
                    meta.get("pub_date").and_then(|v| v.as_str()).map(str::to_string),
                ),
                publisher: sea_orm::Set(
                    meta.get("publisher").and_then(|v| v.as_str()).map(str::to_string),
                ),
                updated_at: sea_orm::Set(chrono::Utc::now().into()),
                ..Default::default()
            }
            .update(&app_context.db)
            .await
            .map_err(|e| Error::Message(e.to_string()))?;
            let t = meta.get("title").and_then(|v| v.as_str()).unwrap_or("?");
            println!("  ✓ {fname} → {t}");
            n += 1;
        }
        println!("回填完成: {n} 行");
        Ok(())
    }
}
