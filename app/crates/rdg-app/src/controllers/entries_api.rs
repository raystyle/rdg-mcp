//! PoC-26 P2 列表编辑面 API：元数据行内编辑（PATCH entries）+
//! 批量操作（删/打标/归类——organize 管线与 lance 前缀删的 HTTP 面）。

use loco_rs::prelude::*;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct EntryPatch {
    #[serde(default)]
    pub title: Option<String>,
    /// Zotero 形 creators JSON 数组串（前端行内编辑后序列化）。
    #[serde(default)]
    pub creators: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub doi: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// 空串 → None 语义（行内编辑清空单元格 = 清字段）。
fn opt_trim(v: &Option<String>) -> Option<Option<String>> {
    v.as_ref().map(|s| {
        let t = s.trim();
        (t.is_empty()).then(|| None).unwrap_or_else(|| Some(t.to_string()))
    })
}

/// PATCH /api/entries/{id}：行内编辑元数据。
async fn patch_entry(
    State(ctx): State<AppContext>,
    Path(id): Path<i32>,
    Json(b): Json<EntryPatch>,
) -> Result<Response> {
    use crate::models::entries::{ActiveModel, Entity};
    let existing = <Entity as EntityTrait>::find_by_id(id)
        .one(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?
        .ok_or_else(|| Error::NotFound)?;
    let mut am: ActiveModel = existing.into();
    macro_rules! set_field {
        ($field:ident, $raw:expr) => {
            if let Some(v) = opt_trim(&$raw) {
                am.$field = sea_orm::Set(v);
            }
        };
    }
    set_field!(title, b.title);
    set_field!(creators, b.creators);
    set_field!(pub_date, b.pub_date);
    set_field!(publisher, b.publisher);
    set_field!(doi, b.doi);
    set_field!(url, b.url);
    am.updated_at = sea_orm::Set(chrono::Utc::now().into());
    am.update(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    format::json(serde_json::json!({ "ok": true }))
}

#[derive(Deserialize)]
pub struct BatchBody {
    pub ids: Vec<i32>,
    /// 缺省 false：批量打标/归类；true：批量删除。
    #[serde(default)]
    pub delete: bool,
    #[serde(default)]
    pub add_tags: Vec<String>,
    #[serde(default)]
    pub remove_tags: Vec<String>,
    #[serde(default)]
    pub add_collections: Vec<i32>,
    #[serde(default)]
    pub remove_collections: Vec<i32>,
}

/// POST /api/entries/batch：批量组织（打标/归类循环 organize 管线）或
/// 批量删除（lance 前缀删 + entries/关系/标注行清理；S3 留档不动）。
async fn batch_entries(
    State(ctx): State<AppContext>,
    Json(b): Json<BatchBody>,
) -> Result<Response> {
    if b.ids.is_empty() {
        return Err(Error::BadRequest("ids 不能为空".into()));
    }
    if b.delete {
        let engine = ctx
            .shared_store
            .get::<std::sync::Arc<rdg_core::search::engine::Engine>>()
            .ok_or_else(|| Error::Message("search engine not initialized".into()))?;
        let mut deleted_chunks = 0usize;
        let mut deleted_rows = 0usize;
        let mut failures = Vec::new();
        for id in &b.ids {
            let Some(entry) = crate::models::entries::Entity::find_by_id(*id)
                .one(&ctx.db)
                .await
                .map_err(|e| Error::Message(e.to_string()))?
            else {
                continue; // 幂等：缺席跳过（孤儿清理语义同 MCP delete_document）
            };
            match rdg_core::search::lance::delete_by_id_prefix(&engine.table, &entry.filename)
                .await
            {
                Ok(n) => deleted_chunks += n,
                Err(e) => {
                    failures.push(format!("{}: {e}", entry.filename));
                    continue;
                }
            }
            // 关系/标注/entries 行清理（migration 无 FK 约束——手动删）
            let dels = [
                crate::models::item_collections::Entity::delete_many()
                    .filter(crate::models::item_collections::Column::EntryId.eq(*id))
                    .exec(&ctx.db)
                    .await,
                crate::models::item_tags::Entity::delete_many()
                    .filter(crate::models::item_tags::Column::EntryId.eq(*id))
                    .exec(&ctx.db)
                    .await,
                crate::models::annotations::Entity::delete_many()
                    .filter(crate::models::annotations::Column::EntryId.eq(*id))
                    .exec(&ctx.db)
                    .await,
                crate::models::entries::Entity::delete_many()
                    .filter(crate::models::entries::Column::Id.eq(*id))
                    .exec(&ctx.db)
                    .await,
            ];
            for res in dels {
                match res {
                    Ok(r) => deleted_rows += r.rows_affected as usize,
                    Err(e) => failures.push(format!("entry {id} 清理: {e}")),
                }
            }
        }
        return format::json(serde_json::json!({
            "deleted_chunks": deleted_chunks,
            "deleted_rows": deleted_rows,
            "failures": failures,
        }));
    }
    // 批量组织：循环既有 organize 管线
    let mut done = 0;
    let mut failures = Vec::new();
    for id in &b.ids {
        let body = crate::controllers::organize::OrganizeItemBody {
            add_collections: b.add_collections.clone(),
            remove_collections: b.remove_collections.clone(),
            add_tags: b.add_tags.clone(),
            remove_tags: b.remove_tags.clone(),
            origin: "manual".to_string(),
        };
        match crate::controllers::organize::organize_item(&ctx, *id, &body).await {
            Ok(()) => done += 1,
            Err(e) => failures.push(format!("entry {id}: {e}")),
        }
    }
    format::json(serde_json::json!({
        "done": done,
        "failures": failures,
    }))
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/api/entries/{id}", patch(patch_entry))
        .add("/api/entries/batch", post(batch_entries))
}
