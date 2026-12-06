# rdg-mcp PoC-10：CPU 真嵌入换装（fastembed + multilingual-e5-small）

> 触发：PoC-8 遗留「CPU 真嵌入」——fake_embedding（哈希 64 维）下
> vector 检索等于摆设，hybrid 实际只有 keyword 一路有效。语料含中文
> （理论修养/ 4 本），模型须多语。
>
> 选型（先例研究定）：
>
> - **fastembed-rs 7.8**（anush008，1k stars，Apache-2.0，ONNX Runtime
>   CPU 推理，模型 HF 自动下载缓存）——库优先于自研，单依赖拿全
>   「模型管理 + tokenize + 推理」
> - 模型 **MultilingualE5Small**（intfloat/multilingual-e5-small，
>   384 维，~470MB 内存档）——多语 CJK、CPU 吞吐友好、dim 384 与
>   fake 64 同为 FixedSizeList 改 schema 可行
> - 特性面 `onnx + ort-download-binaries + hf-hub-native-tls + online`
>   （无 candle/metal/cuda——CPU-only 判例）
>
> 架构：`rdg-core/src/search/embedder.rs` —— `Embedder` enum 两实现：
> `Fake`（缺省回退，零依赖路径保 CI）与 `E5`（fastembed，懒加载单例
> 同 OCR 引擎判例）。DIM 从 64 → 384 = **schema 破坏性变更**——旧索引
> 弃，重建（8,840 chunks 重入库后真嵌入）。

成功标准（验收）：

1. rdg-core embedder 模块：`embed(text) -> Vec<f32>`（E5）+
   环境变量 `RDG_EMBEDDER`（fake|e5，缺省 fake）
2. e5 下：ingest_text → search_content vector 模式语义命中
   （「缓冲区溢出」命中 buffer overflow 章节而非仅字面匹配）
3. fake 下：既有 39 测试全绿（CI 无模型不炸）
4. 生产容器换装部署：RDG_EMBEDDER=e5 + 模型缓存 volume 持久化
5. 批量重入库后 hybrid 两路真融合（keyword+vector 双命中排序变化）

## 边界

- 不做批量嵌入吞吐优化（首版逐 chunk；吞吐实测后按需 batch）
- 不做 Embedder 热切换（进程级 env 定档）
- 旧 64 维索引直接弃（不迁移——语料在 S3 可重灌）

## 坑预置（先例研究）

- E5 模型要 `query:`/`passage:` 前缀（instruction-aware）——漏了
  召回率掉一截（intfloat 官方 README 判例）
- ort download-binaries 与 cargo-chef：模型 HF 缓存 ~/.cache/huggingface
  运行时下载非构建期——容器需 volume 或预下载
- ONNX tokenizer 线程数默认全核——容器内配 intra_threads 控制
