use loco_rs::schema::*;
use sea_orm_migration::prelude::*;

/// PoC-13：collect_jobs 采集任务状态表（后台任务式采集器）。
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        create_table(
            m,
            "collect_jobs",
            &[
                ("id", ColType::PkAuto),
                // arxiv | llms_txt | github
                ("source", ColType::String),
                // 种子：arxiv id 列表 / llms.txt URL / repo URL
                ("seed", ColType::Text),
                // pending | running | done | failed
                ("status", ColType::String),
                // 已入库 URL 数 / 计划总数（进度面）
                ("progress", ColType::Integer),
                ("total", ColType::Integer),
                ("error", ColType::TextNull),
                // created_at/updated_at 由 loco create_table 自动追加
            ],
            &[],
        )
        .await?;
        Ok(())
    }

    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> {
        drop_table(m, "collect_jobs").await?;
        Ok(())
    }
}
