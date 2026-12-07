//! PoC-11：entries 入库元数据（s3_key 唯一——批量去重的真源；
//! 本轮重复入库双份语料的根因修复）。

use loco_rs::prelude::*;
use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "entries")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i32,
    #[sea_orm(unique)]
    pub s3_key: String,
    pub filename: String,
    /// 显示书名（缺省回落 filename 去扩展名）。
    pub title: Option<String>,
    /// Zotero 形 creators JSON 数组：[{"name":"Steve Klabnik"}]。
    pub creators: Option<String>,
    pub pub_date: Option<String>,
    pub publisher: Option<String>,
    pub url: Option<String>,
    pub doi: Option<String>,
    #[serde(rename = "abstract")]
    pub abstract_: Option<String>,
    pub chunks: i32,
    pub kind: String,
    pub embedded: bool,
    /// 阅读位置（PoC-24：foliate lastLocation CFI——续读锚点）。
    pub last_location: Option<String>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Model {
    /// 按 s3_key 查（去重探测用）。
    pub async fn find_by_key(db: &DatabaseConnection, key: &str) -> Result<Option<Self>> {
        Ok(Entity::find()
            .filter(Column::S3Key.eq(key))
            .one(db)
            .await?)
    }
}
