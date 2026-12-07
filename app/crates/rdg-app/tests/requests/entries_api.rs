use loco_rs::testing::prelude::*;
use rdg_app::app::App;
use serial_test::serial;

use sea_orm::{ActiveModelTrait, EntityTrait};

/// 行内编辑 + 批量组织/删除（PoC-26 P2 列表编辑面）。
/// 不走 insta 快照——断言行为字段（快照对 Model 漂移敏感）。
async fn seed_entry(ctx: &loco_rs::app::AppContext, filename: &str) -> rdg_app::models::entries::Model {
    let am = rdg_app::models::entries::ActiveModel {
        s3_key: sea_orm::Set(format!("ingest/{filename}")),
        filename: sea_orm::Set(filename.to_string()),
        chunks: sea_orm::Set(3),
        kind: sea_orm::Set("text".to_string()),
        embedded: sea_orm::Set(true),
        ..Default::default()
    };
    am.insert(&ctx.db).await.unwrap()
}

#[tokio::test]
#[serial]
async fn patch_entry_edits_metadata() {
    request::<App, _, _>(|request, ctx| async move {
        let e = seed_entry(&ctx, "poc26-edit.md").await;

        let res = request
            .patch(&format!("/api/entries/{}", e.id))
            .json(&serde_json::json!({
                "title": "新标题",
                "creators": "[{\"name\":\"Alice\"},{\"name\":\"Bob\"}]",
                "pub_date": "2026",
            }))
            .await;
        assert_eq!(res.status_code(), 200, "PATCH 应成功");

        let updated = rdg_app::models::entries::Entity::find_by_id(e.id)
            .one(&ctx.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.title.as_deref(), Some("新标题"));
        assert!(updated.creators.as_deref().unwrap().contains("Alice"));
        assert_eq!(updated.pub_date.as_deref(), Some("2026"));

        // 空串清字段
        request
            .patch(&format!("/api/entries/{}", e.id))
            .json(&serde_json::json!({ "pub_date": "" }))
            .await;
        let updated = rdg_app::models::entries::Entity::find_by_id(e.id)
            .one(&ctx.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.pub_date, None, "空串应清字段");
    })
    .await;
}

#[tokio::test]
#[serial]
async fn patch_entry_missing_404() {
    request::<App, _, _>(|request, _ctx| async move {
        let res = request.patch("/api/entries/999999").json(&serde_json::json!({ "title": "x" })).await;
        assert_eq!(res.status_code(), 404, "缺席 entry 应 404");
    })
    .await;
}

#[tokio::test]
#[serial]
async fn batch_organize_and_delete() {
    request::<App, _, _>(|request, ctx| async move {
        let e1 = seed_entry(&ctx, "poc26-b1.md").await;
        let e2 = seed_entry(&ctx, "poc26-b2.md").await;

        // 批量打标
        let res = request
            .post("/api/entries/batch")
            .json(&serde_json::json!({
                "ids": [e1.id, e2.id],
                "add_tags": ["poc26-batch"],
            }))
            .await;
        assert_eq!(res.status_code(), 200);
        let body: serde_json::Value = serde_json::from_str(&res.text()).unwrap();
        assert_eq!(body["done"], 2, "两个 entry 都应打标成功");

        // 批量删除：引擎两态（测试环境无 S3 凭据 → 未初始化 → 500 如实报；
        // 有引擎 → 200 且行删净）。判例：Error::Message 映射 500。
        let res = request
            .post("/api/entries/batch")
            .json(&serde_json::json!({ "ids": [e1.id, e2.id], "delete": true }))
            .await;
        assert!(
            res.status_code() == 200 || res.status_code() == 500,
            "批量删应 200（引擎在）或 500（引擎缺席如实报），实际 {}",
            res.status_code()
        );
        if res.status_code() == 200 {
            for id in [e1.id, e2.id] {
                assert!(
                    rdg_app::models::entries::Entity::find_by_id(id)
                        .one(&ctx.db)
                        .await
                        .unwrap()
                        .is_none(),
                    "批量删后 entry {id} 应已删净"
                );
            }
        }
    })
    .await;
}
