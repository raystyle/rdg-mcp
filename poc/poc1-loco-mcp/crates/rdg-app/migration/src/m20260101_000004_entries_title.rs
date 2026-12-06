use loco_rs::schema::*;
use sea_orm_migration::prelude::*;

/// PoC-19：entries 加 title 列（真书名——封面与阅读器显示用）。
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        add_column(m, "entries", "title", ColType::StringNull).await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        // SQLite 无 drop column 简形（loco 无 helper）——down 重建表
        drop_table(m, "entries").await?;
        Ok(())
    }
}
