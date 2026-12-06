// 诊断5：写→独立进程读（commit 持久性）
use arrow::array::RecordBatch;
use futures::TryStreamExt as _;
use lancedb::query::{ExecutableQuery as _, QueryBase as _};

#[tokio::main]
async fn main() {
    std::env::set_var("AWS_ACCESS_KEY_ID", "app_rdg_mcp");
    std::env::set_var("AWS_SECRET_ACCESS_KEY", "ca95a2c6359242147f7e7ff362ab1486957748441c20f178");
    std::env::set_var("AWS_ENDPOINT_URL", "http://lan-linux2.ts.d3fend.cn:9000");
    std::env::set_var("AWS_DEFAULT_REGION", "us-east-1");
    let engine = rdg_core::search::engine::open("s3://rdg-mcp-data/index").await.unwrap();
    let stream = engine.table.query().execute().await.unwrap();
    let batches: Vec<RecordBatch> = stream.try_collect().await.unwrap();
    for b in &batches {
        for i in 0..b.num_rows() {
            if let Some(col) = b.column_by_name("id") {
                let arr = col.as_any().downcast_ref::<arrow::array::StringArray>().unwrap();
                eprintln!("[d5] before id = {}", arr.value(i));
            }
        }
    }
    let emb = rdg_core::search::fake_embedding("commit visibility test zebra", 64);
    let w = rdg_core::search::lance::add_rows(&engine.table, vec![("diag5-zebra".into(), emb, "commit visibility test zebra".into())]).await;
    eprintln!("[d5] write = {:?}", w);
    // 独立重开（模拟另一进程/重启）
    let engine2 = rdg_core::search::engine::open("s3://rdg-mcp-data/index").await.unwrap();
    let stream = engine2.table.query().execute().await.unwrap();
    let batches: Vec<RecordBatch> = stream.try_collect().await.unwrap();
    let mut found = false;
    for b in &batches {
        for i in 0..b.num_rows() {
            if let Some(col) = b.column_by_name("id") {
                let arr = col.as_any().downcast_ref::<arrow::array::StringArray>().unwrap();
                eprintln!("[d5] after id = {}", arr.value(i));
                if arr.value(i) == "diag5-zebra" { found = true; }
            }
        }
    }
    eprintln!("[d5] zebra visible = {}", found);
}
