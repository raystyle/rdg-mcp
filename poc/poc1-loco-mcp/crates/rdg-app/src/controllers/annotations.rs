//! PoC-25 划词标注 API：CFI 锚点的增删查（entry+cfi 为幂等键）。

use loco_rs::prelude::*;
use axum::extract::Query;
use sea_orm::{ColumnTrait, EntityTrait};
use serde::Deserialize;

/// GET /api/entries/{id}/annotations：标注清单（阅读器 open 时
/// 逐个 addAnnotation 绘制）。
async fn list_annotations(State(ctx): State<AppContext>, Path(id): Path<i32>) -> Result<Response> {
    let rows = crate::models::annotations::Entity::find()
        .filter(crate::models::annotations::Column::EntryId.eq(id))
        .order_by_asc(crate::models::annotations::Column::Id)
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    let list: Vec<serde_json::Value> = rows
        .iter()
        .map(|a| {
            serde_json::json!({
                "id": a.id, "cfi": a.cfi, "text": a.text,
                "color": a.color, "note": a.note,
            })
        })
        .collect();
    format::json(serde_json::json!({ "annotations": list }))
}

#[derive(Deserialize)]
struct AnnotationBody {
    cfi: String,
    #[serde(default)]
    text: String,
    /// yellow | green | red
    #[serde(default = "default_color")]
    color: String,
    #[serde(default)]
    note: Option<String>,
}

fn default_color() -> String {
    "yellow".to_string()
}

/// POST /api/entries/{id}/annotations：upsert（同 entry+cfi 改色，
/// 幂等——重划同段不重复建）。
async fn upsert_annotation(
    State(ctx): State<AppContext>,
    Path(id): Path<i32>,
    Json(b): Json<AnnotationBody>,
) -> Result<Response> {
    use crate::models::annotations::{ActiveModel, Column, Entity};
    if b.cfi.trim().is_empty() {
        return Err(Error::BadRequest("cfi 不能为空".into()));
    }
    let existing = Entity::find()
        .filter(Column::EntryId.eq(id))
        .filter(Column::Cfi.eq(&b.cfi))
        .one(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    match existing {
        Some(m) => {
            let mut am: ActiveModel = m.into();
            am.color = sea_orm::Set(b.color);
            am.note = sea_orm::Set(b.note);
            am.updated_at = sea_orm::Set(chrono::Utc::now().into());
            let m = am
                .update(&ctx.db)
                .await
                .map_err(|e| Error::Message(e.to_string()))?;
            format::json(serde_json::json!({ "id": m.id, "updated": true }))
        }
        None => {
            let m = ActiveModel {
                entry_id: sea_orm::Set(id),
                cfi: sea_orm::Set(b.cfi),
                text: sea_orm::Set(b.text),
                color: sea_orm::Set(b.color),
                note: sea_orm::Set(b.note),
                ..Default::default()
            }
            .insert(&ctx.db)
            .await
            .map_err(|e| Error::Message(e.to_string()))?;
            format::json(serde_json::json!({ "id": m.id }))
        }
    }
}

#[derive(Deserialize)]
struct DeleteQuery {
    cfi: String,
}

/// DELETE /api/entries/{id}/annotations?cfi=…：按 cfi 删。
async fn delete_annotation(
    State(ctx): State<AppContext>,
    Path(id): Path<i32>,
    Query(q): Query<DeleteQuery>,
) -> Result<Response> {
    if q.cfi.is_empty() {
        return Err(Error::BadRequest("cfi 不能为空".into()));
    }
    let n = crate::models::annotations::Entity::delete_many()
        .filter(crate::models::annotations::Column::EntryId.eq(id))
        .filter(crate::models::annotations::Column::Cfi.eq(&q.cfi))
        .exec(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    format::json(serde_json::json!({ "deleted": n.rows_affected }))
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/api/entries/{id}/annotations", get(list_annotations))
        .add("/api/entries/{id}/annotations", post(upsert_annotation))
        .add("/api/entries/{id}/annotations", delete(delete_annotation))
}
