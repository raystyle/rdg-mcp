// 诊断4：raw 扫表 + LIKE
use arrow::array::RecordBatch;
use futures::TryStreamExt as _;
use lancedb::query::{ExecutableQuery as _, QueryBase as _};

#[tokio::main]
async fn main() {
    std::env::set_var("AWS_ACCESS_KEY_ID", "app_rdg_mcp");
    std::env::set_var("AWS_SECRET_ACCESS_KEY", "ca95a2c6359242147f7e7ff362ab1486957748441c20f178");
    std::env::set_var("AWS_ENDPOINT_URL", "http://lan-linux2.ts.d3fend.cn:9000");
    std::env::set_var("AWS_DEFAULT_REGION", "us-east-1");
    let engine = rdg_core::search::engine::open("s3://rdg-mcp-data/index")
        .await
        .unwrap();
    let stream = engine.table.query().execute().await.unwrap();
    let batches: Vec<RecordBatch> = stream.try_collect().await.unwrap();
    eprintln!("[d4] batches = {}", batches.len());
    for b in &batches {
        eprintln!("[d4] rows = {}", b.num_rows());
        for i in 0..b.num_rows() {
            if let Some(col) = b.column_by_name("id") {
                let arr = col
                    .as_any()
                    .downcast_ref::<arrow::array::StringArray>()
                    .unwrap();
                eprintln!("[d4] id = {}", arr.value(i));
            }
        }
    }
    let stream = engine
        .table
        .query()
        .only_if("text LIKE '%golden%'")
        .execute()
        .await
        .unwrap();
    let batches: Vec<RecordBatch> = stream.try_collect().await.unwrap();
    let total: usize = batches
        .iter()
        .map(|b: &RecordBatch| b.num_rows())
        .sum();
    eprintln!("[d4] LIKE golden rows = {}", total);
}
