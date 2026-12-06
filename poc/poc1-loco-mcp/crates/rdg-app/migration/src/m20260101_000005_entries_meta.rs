use loco_rs::schema::*;
use sea_orm_migration::prelude::*;

/// PoC-19：entries 元数据字段子集（Zotero 先例裁定的核心面）：
/// title 已加（000004）；本迁移补 creators（JSON 数组）、date、
/// publisher、url、doi、abstract。
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        add_column(m, "entries", "creators", ColType::TextNull).await?;
        add_column(m, "entries", "pub_date", ColType::StringNull).await?;
        add_column(m, "entries", "publisher", ColType::StringNull).await?;
        add_column(m, "entries", "url", ColType::StringNull).await?;
        add_column(m, "entries", "doi", ColType::StringNull).await?;
        add_column(m, "entries", "abstract", ColType::TextNull).await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        drop_table(m, "entries").await?;
        Ok(())
    }
}
