//! rdg-types：三面（MCP / REST / worker）共享的 wire DTO 单源。
//! servo-fetch-types 同型——类型改动只重编此 crate，下游面小。

pub mod mcp {
    //! MCP 工具参数形态（rmcp schemars 消费）。

    /// echo 工具参数（回声冒烟）。
    #[derive(Debug, serde::Deserialize, serde::Serialize)]
    pub struct EchoArgs {
        /// 要原样返回的文本。
        pub text: String,
    }
}

pub mod storage {
    //! 存储探测结果（REST /api/storage 与 MCP 工具共用形态）。

    /// rustfs 桶 roundtrip 结果。
    #[derive(Debug, serde::Deserialize, serde::Serialize)]
    pub struct StorageRoundtrip {
        /// 驱动标识（aws(s3)）。
        pub storage_driver: &'static str,
        /// 桶名。
        pub bucket: &'static str,
        /// 端点。
        pub endpoint: &'static str,
        /// 上传是否成功。
        pub upload_ok: bool,
        /// 回读内容是否匹配。
        pub content_matches: bool,
        /// 删除是否成功。
        pub delete_ok: bool,
        /// 三操作全绿。
        pub roundtrip: bool,
    }
}
