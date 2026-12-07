use loco_rs::schema::*;
use sea_orm_migration::prelude::*;

/// PoC-25：划词标注（annotations——CFI 锚点 + 颜色 + 选中文本）。
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        create_table(
            m,
            "annotations",
            &[
                ("id", ColType::PkAuto),
                ("entry_id", ColType::Integer),
                // foliate CFI 锚点（同书内唯一定位一段选择）
                ("cfi", ColType::Text),
                // 划选的原文（标注列表/摘录面用）
                ("text", ColType::Text),
                // yellow | green | red
                ("color", ColType::String),
                ("note", ColType::TextNull),
            ],
            &[],
        )
        .await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        drop_table(m, "annotations").await?;
        Ok(())
    }
}
