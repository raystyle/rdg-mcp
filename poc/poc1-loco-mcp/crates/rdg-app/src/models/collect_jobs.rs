//! PoC-13：collect_jobs 采集任务状态（后台任务式采集器的状态面）。

use loco_rs::prelude::*;
use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "collect_jobs")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i32,
    /// arxiv | llms_txt | github
    pub source: String,
    /// 种子（id 列表 / llms.txt URL / repo URL）
    pub seed: String,
    /// pending | running | done | failed
    pub status: String,
    pub progress: i32,
    pub total: i32,
    pub error: Option<String>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
