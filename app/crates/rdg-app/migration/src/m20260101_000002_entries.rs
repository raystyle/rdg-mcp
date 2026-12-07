use loco_rs::schema::*;
use sea_orm_migration::prelude::*;

/// PoC-11：entries 入库元数据表（s3_key 唯一——批量去重的真源）。
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        create_table(
            m,
            "entries",
            &[
                ("id", ColType::PkAuto),
                ("s3_key", ColType::StringUniq),
                ("filename", ColType::String),
                // chunk 计数与首块时间（增量 upsert 判据）
                ("chunks", ColType::Integer),
                // text|pdf|image|html|unsupported（提取面归类）
                ("kind", ColType::String),
                ("embedded", ColType::Boolean),
                // created_at/updated_at 由 loco create_table 自动追加
            ],
            &[],
        )
        .await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        drop_table(m, "entries").await?;
        Ok(())
    }
}
