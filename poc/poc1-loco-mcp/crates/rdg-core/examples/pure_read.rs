// 决定性：纯读探针（无写入）——prod-final 在另一进程写入后是否可见
#[tokio::main]
async fn main() {
    std::env::set_var("AWS_ACCESS_KEY_ID", "app_rdg_mcp");
    std::env::set_var("AWS_SECRET_ACCESS_KEY", "ca95a2c6359242147f7e7ff362ab1486957748441c20f178");
    std::env::set_var("AWS_ENDPOINT_URL", "http://lan-linux2.ts.d3fend.cn:9000");
    std::env::set_var("AWS_DEFAULT_REGION", "us-east-1");
    let engine = rdg_core::search::engine::open("s3://rdg-mcp-data/index").await.unwrap();
    let n = rdg_core::search::lance::count(&engine.table).await;
    eprintln!("[pure] count = {:?}", n);
    let k = rdg_core::search::lance::search_keyword(&engine.table, "golden", 3).await;
    eprintln!("[pure] keyword golden = {:?}", k.map(|h| h.len()));
}
