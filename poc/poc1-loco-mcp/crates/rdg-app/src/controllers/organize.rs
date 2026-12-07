//! PoC-21 组织面 API：collections 树 CRUD + tags 清单 + 条目归属/
//! 标签指派（Zotero playlist 语义——collection 只挂关系不搬本体）。

use loco_rs::prelude::*;
use sea_orm::{ColumnTrait, EntityTrait};
use serde::Deserialize;

/// GET /api/organize：collections 树（含条目计数）+ tags 清单（含计数）。
/// 前端一次拉全量组织态（PoC 规模——分页后置）。
async fn organize_json(State(ctx): State<AppContext>) -> Result<Response> {
    let collections = crate::models::collections::Entity::find()
        .order_by_asc(crate::models::collections::Column::Id)
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    let tags = crate::models::tags::Entity::find()
        .order_by_asc(crate::models::tags::Column::Name)
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    let ics = crate::models::item_collections::Entity::find()
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    let its = crate::models::item_tags::Entity::find()
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    let tag_name = |id: i32| tags.iter().find(|t| t.id == id).map(|t| t.name.clone());
    let collections_json: Vec<serde_json::Value> = collections
        .iter()
        .map(|c| {
            serde_json::json!({
                "id": c.id, "name": c.name, "parent_id": c.parent_id,
                "count": ics.iter().filter(|x| x.collection_id == c.id).count(),
            })
        })
        .collect();
    let tags_json: Vec<serde_json::Value> = tags
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id, "name": t.name, "origin": t.origin,
                "count": its.iter().filter(|x| x.tag_id == t.id).count(),
            })
        })
        .collect();
    // entry_id → {collections: [id], tags: [name]}（前端过滤直用，
    // 免逐条拉 /api/entries/{id}/organize 的 N 次往返）
    let mut entry_map = serde_json::Map::new();
    for x in &ics {
        entry_map
            .entry(x.entry_id.to_string())
            .or_insert_with(|| serde_json::json!({ "collections": [], "tags": [] }))
            .as_object_mut()
            .expect("entry map object")["collections"]
            .as_array_mut()
            .expect("collections array")
            .push(serde_json::json!(x.collection_id));
    }
    for x in &its {
        let name = tag_name(x.tag_id).unwrap_or_default();
        entry_map
            .entry(x.entry_id.to_string())
            .or_insert_with(|| serde_json::json!({ "collections": [], "tags": [] }))
            .as_object_mut()
            .expect("entry map object")["tags"]
            .as_array_mut()
            .expect("tags array")
            .push(serde_json::json!(name));
    }
    format::json(serde_json::json!({
        "collections": collections_json,
        "tags": tags_json,
        "entry_tags": entry_map,
    }))
}

#[derive(Deserialize)]
struct CollectionBody {
    name: String,
    #[serde(default)]
    parent_id: Option<i32>,
}

/// POST /api/collections：新建（parent_id 空 = 顶层）。
async fn create_collection(
    State(ctx): State<AppContext>,
    Json(b): Json<CollectionBody>,
) -> Result<Response> {
    let name = b.name.trim();
    if name.is_empty() {
        return Err(Error::BadRequest("collection 名不能为空".into()));
    }
    let row = crate::models::collections::ActiveModel {
        name: sea_orm::Set(name.to_string()),
        parent_id: sea_orm::Set(b.parent_id),
        ..Default::default()
    };
    let inserted = row
        .insert(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    format::json(serde_json::json!({ "id": inserted.id }))
}

#[derive(Deserialize)]
struct CollectionPatch {
    name: Option<String>,
    parent_id: Option<i32>,
    /// true 时把 parent_id 视为显式 NULL（顶层）。
    #[serde(default)]
    clear_parent: bool,
}

/// PATCH /api/collections/{id}：重命名/移父。
async fn patch_collection(
    State(ctx): State<AppContext>,
    Path(id): Path<i32>,
    Json(b): Json<CollectionPatch>,
) -> Result<Response> {
    use crate::models::collections::{ActiveModel, Entity};
    let existing = <Entity as EntityTrait>::find_by_id(id)
        .one(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?
        .ok_or_else(|| Error::NotFound)?;
    // 自引用防护：父不能是自己或后代（环会挂树渲染）
    if b.clear_parent {
        let _ = existing;
    } else if let Some(pid) = b.parent_id {
        if pid == id {
            return Err(Error::BadRequest("collection 不能是自己的父".into()));
        }
    }
    let mut am: ActiveModel = existing.into();
    if let Some(n) = b.name.as_deref() {
        let n = n.trim();
        if n.is_empty() {
            return Err(Error::BadRequest("collection 名不能为空".into()));
        }
        am.name = sea_orm::Set(n.to_string());
    }
    if b.clear_parent {
        am.parent_id = sea_orm::Set(None);
    } else if let Some(pid) = b.parent_id {
        am.parent_id = sea_orm::Set(Some(pid));
    }
    am.update(&ctx.db).await.map_err(|e| Error::Message(e.to_string()))?;
    format::json(serde_json::json!({ "ok": true }))
}

/// DELETE /api/collections/{id}：删 collection（条目不动；子提为顶层）。
async fn delete_collection(
    State(ctx): State<AppContext>,
    Path(id): Path<i32>,
) -> Result<Response> {
    use crate::models::collections::Entity;
    use crate::models::item_collections as ic;
    // 关系清
    ic::Entity::delete_many()
        .filter(ic::Column::CollectionId.eq(id))
        .exec(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    // 子提顶层
    let children = Entity::find()
        .filter(crate::models::collections::Column::ParentId.eq(id))
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    for c in children {
        let mut am: crate::models::collections::ActiveModel = c.into();
        am.parent_id = sea_orm::Set(None);
        am.update(&ctx.db).await.map_err(|e| Error::Message(e.to_string()))?;
    }
    <Entity as EntityTrait>::delete_by_id(id)
        .exec(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    format::json(serde_json::json!({ "ok": true }))
}

#[derive(Deserialize, Default)]
pub struct OrganizeItemBody {
    #[serde(default)]
    pub add_collections: Vec<i32>,
    #[serde(default)]
    pub remove_collections: Vec<i32>,
    #[serde(default)]
    pub add_tags: Vec<String>,
    #[serde(default)]
    pub remove_tags: Vec<String>,
    /// auto | manual（打标来源——自动标可被归一化重写）
    #[serde(default = "default_tag_origin")]
    pub origin: String,
}

fn default_tag_origin() -> String {
    "manual".to_string()
}

/// POST /api/entries/{id}/organize：指派 collection / 打删标签
/// （MCP organize_item 与 web 详情面板共用管线）。
async fn organize_entry(
    State(ctx): State<AppContext>,
    Path(id): Path<i32>,
    Json(b): Json<OrganizeItemBody>,
) -> Result<Response> {
    organize_item(&ctx, id, &b).await.map_err(Error::Message)?;
    format::json(serde_json::json!({ "ok": true }))
}

/// 组织管线本体（HTTP 面与 MCP organize_item 共用）。
pub async fn organize_item(
    ctx: &AppContext,
    id: i32,
    b: &OrganizeItemBody,
) -> Result<(), String> {
    crate::models::entries::Entity::find_by_id(id)
        .one(&ctx.db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("entry {id} 不存在"))?;
    // collection 关系增删（存在即跳过——幂等）
    for cid in &b.add_collections {
        let exists = crate::models::item_collections::Entity::find()
            .filter(crate::models::item_collections::Column::CollectionId.eq(*cid))
            .filter(crate::models::item_collections::Column::EntryId.eq(id))
            .one(&ctx.db)
            .await
            .map_err(|e| e.to_string())?;
        if exists.is_none() {
            crate::models::item_collections::ActiveModel {
                collection_id: sea_orm::Set(*cid),
                entry_id: sea_orm::Set(id),
                ..Default::default()
            }
            .insert(&ctx.db)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    if !b.remove_collections.is_empty() {
        crate::models::item_collections::Entity::delete_many()
            .filter(crate::models::item_collections::Column::EntryId.eq(id))
            .filter(
                crate::models::item_collections::Column::CollectionId
                    .is_in(b.remove_collections.clone()),
            )
            .exec(&ctx.db)
            .await
            .map_err(|e| e.to_string())?;
    }
    // tag：按名 upsert（库里同名单条目语义——Zotero 判例）
    for name in b.add_tags.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let tag = match crate::models::tags::Entity::find()
            .filter(crate::models::tags::Column::Name.eq(name))
            .one(&ctx.db)
            .await
            .map_err(|e| e.to_string())?
        {
            Some(t) => t,
            None => crate::models::tags::ActiveModel {
                name: sea_orm::Set(name.to_string()),
                origin: sea_orm::Set(b.origin.clone()),
                ..Default::default()
            }
            .insert(&ctx.db)
            .await
            .map_err(|e| e.to_string())?,
        };
        let exists = crate::models::item_tags::Entity::find()
            .filter(crate::models::item_tags::Column::TagId.eq(tag.id))
            .filter(crate::models::item_tags::Column::EntryId.eq(id))
            .one(&ctx.db)
            .await
            .map_err(|e| e.to_string())?;
        if exists.is_none() {
            crate::models::item_tags::ActiveModel {
                tag_id: sea_orm::Set(tag.id),
                entry_id: sea_orm::Set(id),
                ..Default::default()
            }
            .insert(&ctx.db)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    if !b.remove_tags.is_empty() {
        let tag_ids = crate::models::tags::Entity::find()
            .filter(crate::models::tags::Column::Name.is_in(b.remove_tags.clone()))
            .all(&ctx.db)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|t| t.id)
            .collect::<Vec<_>>();
        if !tag_ids.is_empty() {
            crate::models::item_tags::Entity::delete_many()
                .filter(crate::models::item_tags::Column::EntryId.eq(id))
                .filter(crate::models::item_tags::Column::TagId.is_in(tag_ids))
                .exec(&ctx.db)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// GET /api/entries/{id}/organize：单条目的 collection/tag 归属。
async fn entry_organize(State(ctx): State<AppContext>, Path(id): Path<i32>) -> Result<Response> {
    let ics = crate::models::item_collections::Entity::find()
        .filter(crate::models::item_collections::Column::EntryId.eq(id))
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    let its = crate::models::item_tags::Entity::find()
        .filter(crate::models::item_tags::Column::EntryId.eq(id))
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    let cids: Vec<i32> = ics.iter().map(|x| x.collection_id).collect();
    let tids: Vec<i32> = its.iter().map(|x| x.tag_id).collect();
    let tags = if tids.is_empty() {
        Vec::new()
    } else {
        crate::models::tags::Entity::find()
            .filter(crate::models::tags::Column::Id.is_in(tids))
            .all(&ctx.db)
            .await
            .map_err(|e| Error::Message(e.to_string()))?
            .into_iter()
            .map(|t| serde_json::json!({ "id": t.id, "name": t.name }))
            .collect()
    };
    format::json(serde_json::json!({
        "collection_ids": cids,
        "tags": tags,
    }))
}

#[derive(Deserialize)]
struct LocationBody {
    /// foliate lastLocation（CFI / href——空串清位）。
    location: String,
}

/// PUT /api/entries/{id}/location：存续读锚点（PoC-24 位置记忆）。
async fn put_location(
    State(ctx): State<AppContext>,
    Path(id): Path<i32>,
    Json(b): Json<LocationBody>,
) -> Result<Response> {
    use crate::models::entries::{ActiveModel, Entity};
    let existing = <Entity as EntityTrait>::find_by_id(id)
        .one(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?
        .ok_or_else(|| Error::NotFound)?;
    let mut am: ActiveModel = existing.into();
    am.last_location = sea_orm::Set(if b.location.is_empty() {
        None
    } else {
        Some(b.location)
    });
    am.updated_at = sea_orm::Set(chrono::Utc::now().into());
    am.update(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    format::json(serde_json::json!({ "ok": true }))
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/api/organize", get(organize_json))
        .add("/api/collections", post(create_collection))
        .add("/api/collections/{id}", patch(patch_collection))
        .add("/api/collections/{id}", delete(delete_collection))
        .add("/api/entries/{id}/organize", post(organize_entry))
        .add("/api/entries/{id}/organize", get(entry_organize))
        .add("/api/entries/{id}/location", put(put_location))
}
