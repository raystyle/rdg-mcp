# rdg-mcp PoC-12b：Z-Library 协议原生吸收（EAPI）

> 用户裁定：「要吸收 Z-Library 协议」——不走 CLI 桥接，Rust 内原生
> 实现（先例源：heartleo/zlib internal/zlib，Go）。
>
> 协议面（EAPI = 移动端 API，全部 POST form / GET query + JSON）：
>
>
> | 端点 | 方法 | 用途 |
> | --- | --- | --- |
> | `/eapi/user/login` | POST | 邮箱密码 → remix_userid/remix_userkey |
> | `/eapi/book/search` | POST | message/page/limit/extensions[]/languages[]/order |
> | `/eapi/book/{id}/{hash}` | GET | 书目详情 |
> | `/eapi/book/{id}/{hash}/file` | GET | → downloadLink（CDN 直链） |
> | `/eapi/user/profile` | GET | 配额 |
>
> 关键协议判例（zlib 源码实证）：
>
> - **`source: android` 头必须**——search 无它拒绝（Access denied）
> - 认证双通道：remix_userid/remix_userkey 走 Cookie **和**
>   remix-userid/remix-userkey 头（头是 EAPI 侧的显式通道）
> - `{"success":0,"error":"Invalid credentials"|"Please login"}` =
>   会话过期（HTTP 400 带信封）——与其他失败要分类
> - 下载两跳：file 端点解析出 CDN 直链 → GET 直链拿书字节；
>   text/html 响应 = 反爬页（BotProtection）如实报错不落盘
> - 域面：官方后缀清单（1lib.sk/z-lib.gd/zlib.bz 等 14 个）+
>   env 注入自有镜像；缺省 z-lib.gd
> - 非浏览器 UA（Chrome UA）伪装正常客户端
>
> login 配置面（用户裁定）：RDG_ZLIB_EMAIL / RDG_ZLIB_PASSWORD
> env 注入（compose env_file——与 AWS_* 同纪律）；登录产出会话
> 持久化文件（600，重启免重登；env 变更即换账号语义）。

成功标准（验收）：

1. rdg-core `zlib` 模块：EapiClient（login/search/book/file/download）
   - 会话持久化（RDG_ZLIB_SESSION 文件，600）
2. MCP `zlib_search` / `zlib_ingest`（id:hash → 下载 → ingest 管线
   → S3 留档 + e5 索引；PDF 面即通，epub 提取挂账）
3. 真账号端到端：RDG_ZLIB_EMAIL/PASSWORD env 注入 → 自动登录
   → search 命中 → download → 检索命中
4. 既有测试全绿 + 协议单测（信封解析/引用形/域校验——无网可测）

## 边界

- epub/mobi 提取面不做（挂账——pdf 即刻可检索）
- 域名探测（doctor）不做：env 直接配可用域（探测是运维面）
- 限速/重试：reqwest 简单重试（ZLIB_DOWNLOAD_RETRIES 语义后置）

## 坑预置（zlib 源码判例直译）

- 会话过期信封（Invalid credentials）≠ 网络错——分类报错
- 反爬页 status 200 + text/html——落盘前必查 content-type
- search 无 source 头必拒——所有 EAPI 请求统一带
