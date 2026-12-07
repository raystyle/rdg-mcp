use loco_rs::schema::*;
use sea_orm_migration::prelude::*;

/// PoC-21：组织面（Zotero collections/tags 先例形）：
/// - collections：层级树（parent_id 自引用），item 属多个（playlist 语义）
/// - item_collections：多对多
/// - tags：扁平标签（自动/手工分离——Zotero 判例）
/// - item_tags：多对多
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        create_table(
            m,
            "collections",
            &[
                ("id", ColType::PkAuto),
                ("name", ColType::String),
                // 父 collection id（NULL=顶层）
                ("parent_id", ColType::IntegerNull),
            ],
            &[],
        )
        .await?;
        create_table(
            m,
            "item_collections",
            &[
                ("id", ColType::PkAuto),
                ("collection_id", ColType::Integer),
                ("entry_id", ColType::Integer),
            ],
            &[],
        )
        .await?;
        create_table(
            m,
            "tags",
            &[
                ("id", ColType::PkAuto),
                ("name", ColType::String),
                // auto（采集/归一化自动打）| manual（用户手打）
                ("origin", ColType::String),
            ],
            &[],
        )
        .await?;
        create_table(
            m,
            "item_tags",
            &[
                ("id", ColType::PkAuto),
                ("tag_id", ColType::Integer),
                ("entry_id", ColType::Integer),
            ],
            &[],
        )
        .await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        drop_table(m, "item_tags").await?;
        drop_table(m, "tags").await?;
        drop_table(m, "item_collections").await?;
        drop_table(m, "collections").await?;
        Ok(())
    }
}
