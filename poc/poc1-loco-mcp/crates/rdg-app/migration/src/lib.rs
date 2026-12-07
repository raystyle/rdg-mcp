#![allow(elided_lifetimes_in_paths)]
#![allow(clippy::wildcard_imports)]
pub use sea_orm_migration::prelude::*;
mod m20220101_000001_users;
mod m20260101_000002_entries;
mod m20260101_000003_collect_jobs;
mod m20260101_000004_entries_title;
mod m20260101_000005_entries_meta;
mod m20260101_000006_organize;
mod m20260101_000007_reading;
mod m20260101_000008_annotations;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20220101_000001_users::Migration),
            Box::new(m20260101_000002_entries::Migration),
            Box::new(m20260101_000003_collect_jobs::Migration),
            Box::new(m20260101_000004_entries_title::Migration),
            Box::new(m20260101_000005_entries_meta::Migration),
            Box::new(m20260101_000006_organize::Migration),
            Box::new(m20260101_000007_reading::Migration),
            Box::new(m20260101_000008_annotations::Migration),
            // inject-above (do not remove this comment)
        ]
    }
}
