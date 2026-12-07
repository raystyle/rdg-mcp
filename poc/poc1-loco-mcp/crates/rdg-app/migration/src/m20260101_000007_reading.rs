use loco_rs::schema::*;
use sea_orm_migration::prelude::*;

/// PoC-24：阅读器二期——阅读位置记忆（CFI 锚点）。
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        // foliate lastLocation（CFI 或 section 索引）——open 时 goTo 恢复
        add_column(m, "entries", "last_location", ColType::TextNull).await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        drop_table(m, "entries").await?;
        Ok(())
    }
}
