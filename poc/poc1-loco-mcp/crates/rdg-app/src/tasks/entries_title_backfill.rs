//! 迁维任务：为 entries 缺 title 的行回填（从 lance 索引书名或
//! filename 去扩展名）。容器内 `cargo loco task entries:title-backfill`。

use loco_rs::prelude::*;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

pub struct EntriesTitleBackfill;

#[async_trait]
impl Task for EntriesTitleBackfill {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "entries:title-backfill".to_string(),
            detail: "backfill entries.title from filename (strip extension)".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, _vars: &task::Vars) -> Result<()> {
        let rows = crate::models::entries::Entity::find()
            .filter(crate::models::entries::Column::Title.is_null())
            .all(&app_context.db)
            .await
            .map_err(|e| Error::Message(e.to_string()))?;
        println!("待回填: {} 行", rows.len());
        use sea_orm::ActiveModelTrait;
        for r in rows {
            let title = r
                .filename
                .trim_end_matches(".pdf")
                .trim_end_matches(".epub")
                .trim_end_matches(".mobi")
                .trim_end_matches(".azw3")
                .trim_end_matches(".txt")
                .trim_end_matches(".md")
                .trim_end_matches(".html")
                .to_string();
            println!("  {} → {title}", r.filename);
            crate::models::entries::ActiveModel {
                id: sea_orm::Set(r.id),
                title: sea_orm::Set(Some(title)),
                updated_at: sea_orm::Set(chrono::Utc::now().into()),
                ..Default::default()
            }
            .update(&app_context.db)
            .await
            .map_err(|e| Error::Message(e.to_string()))?;
        }
        println!("回填完成");
        Ok(())
    }
}
