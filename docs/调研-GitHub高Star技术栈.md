# 调研：GitHub 高 Star 技术栈

状态：研究结论 v0.1（2026-08-23，数据来自 GitHub API 实测）

本文调研与量化/数据/AI 相关的 34 个头部开源仓库，分析它们的技术栈共性，
并逐条映射到 QuantBrew / QuantScout / BanDB。

---

## 1. 实测数据总览（2026-08-23，star 为 GitHub API 实时值）

### 量化 / 交易平台

| 仓库 | star | 语言 | 活跃 | 一句话定位 |
|---|---:|---|---|---|
| freqtrade/freqtrade | 53.5k | Python | 活跃 | 开源加密交易机器人（回测+实盘+策略插件） |
| microsoft/qlib | 47.8k | Python | 活跃 | AI 量化研究平台（PIT DB、Alpha158、workflow、RD-Agent） |
| vnpy/vnpy | 44.7k | Python | 活跃 | 中国开源量化平台（事件驱动、gateway 适配器、CTA） |
| ccxt/ccxt | 43.7k | Python | 活跃 | 100+ 交易所统一 API（适配器模式典范） |
| nautilus_trader | 27.3k | Rust+Python | 活跃 | Rust 原生确定性事件驱动交易引擎 |
| mementum/backtrader | 22.9k | Python | 停滞(2024) | 经典事件驱动回测库（已 EOL） |
| QuantConnect/Lean | 21.3k | C# | 活跃 | 五模块算法框架（Universe/Alpha/Portfolio/Risk/Execution） |
| quantopian/zipline | 20.1k | Python | 停滞(2024) | Quantopian 遗产，学术常用 |
| polakowo/vectorbt | 8.8k | Python | 活跃 | 向量化回测，Numba/Cython，秒级参数扫描 |
| wilsonfreitas/awesome-quant | 29.1k | HTML | 活跃 | 量化资源索引 |

### 数据 / 存储引擎

| 仓库 | star | 语言 | 活跃 | 一句话定位 |
|---|---:|---|---|---|
| redis/redis | 76.1k | C | 活跃 | 内存 KV，实时数据 |
| etcd-io/etcd | 52.2k | Go | 活跃 | 分布式强一致 KV（Raft 参考实现） |
| ClickHouse/ClickHouse | 49.4k | C++ | 活跃 | 实时分析型列式数仓 |
| duckdb/duckdb | 40.5k | C++ | 活跃 | 嵌入式分析 SQL |
| apache/kafka | 33.6k | Java | 活跃 | 分布式事件流平台 |
| facebook/rocksdb | 32.0k | C++ | 活跃 | 嵌入式持久化 LSM KV |
| apache/arrow | 17.0k | C++ | 活跃 | 通用列式格式 + 多语言工具箱 |
| tikv/tikv | 16.8k | Rust | 活跃 | 分布式事务 KV |
| apple/foundationdb | 16.6k | C++ | 活跃 | 分布式事务 KV + 确定性模拟测试 |
| apache/datafusion | 9.2k | Rust | 活跃 | 嵌入式 SQL 查询引擎 |
| man-group/ArcticDB | 2.5k | C++ | 活跃 | 版本化 DataFrame 库（时点查询） |

### AI / Agent 栈

| 仓库 | star | 语言 | 活跃 | 一句话定位 |
|---|---:|---|---|---|
| ollama/ollama | 179.2k | Go | 活跃 | 本地 LLM 运行 |
| langchain-ai/langchain | 144.8k | Python | 活跃 | Agent 工程平台 |
| mem0ai/mem0 | 63.8k | Python | 活跃 | 通用 Agent 记忆层 |
| microsoft/autogen | 60.6k | Python | 较活跃 | Agent 编程框架 |
| crewAIInc/crewAI | 57.5k | Python | 活跃 | 角色化多 Agent 编排 |
| run-llama/llama_index | 51.8k | Python | 活跃 | 文档/知识 Agent 平台 |
| langchain-ai/langgraph | 40.2k | Python | 活跃 | 有状态、可持久化 Agent 编排 |
| milvus-io/milvus | 45.7k | Go | 活跃 | 云原生向量数据库 |
| qdrant/qdrant | 34.1k | Rust | 活跃 | 高性能向量检索 |
| chroma-core/chroma | 29.1k | Rust | 活跃 | AI 搜索基础设施 |
| modelcontextprotocol/mcp | 9.0k | TS | 活跃 | MCP 协议规范 |

### Rust 基础设施

| 仓库 | star | 语言 | 一句话定位 |
|---|---:|---|---|
| pola-rs/polars | 39.4k | Rust | DataFrame 查询引擎 |
| tokio-rs/tokio | 33.0k | Rust | 异步运行时 |

## 2. 技术栈共性（七条）

### 2.1 内核编译语言 + 研究脚本语言（双层结构）

- Python 主导研究/策略面（qlib、vnpy、freqtrade、langchain、mem0）；
- C++/Rust/C#/Go 主导性能内核（DuckDB、RocksDB、ClickHouse、nautilus、Lean、
  qdrant、tokio、polars）。

**对应我们**：QuantBrew=Rust 内核，QuantScout=Python 采集，BanDB=Go 引擎，
研究层=Python——双层结构一致。

### 2.2 事件驱动 vs 向量化按场景二分

- 事件驱动：nautilus、vnpy、Lean、backtrader——成交真实性、实盘同构；
- 向量化：vectorbt、polars——参数扫描、信号研究快。

**对应我们**：QuantBrew 是事件驱动（正确），研究层未来可用向量化做探索。

### 2.3 适配器/统一接口是生态护城河

- ccxt：100+ 交易所统一 API；
- vnpy：gateway 适配器；
- nautilus：venue adapters；
- MCP：AI 工具统一协议。

**对应我们**：QuantScout 的多数据源、BanDB 的 BANLV/SDK、未来 miniQMT 适配器，
都应该走“统一接口 + 插件实现”。

### 2.4 确定性/可重放是高级系统标志

- FoundationDB：确定性模拟测试（可插拔时钟/随机源）；
- nautilus：确定性事件驱动、research-to-live parity；
- Kafka：log 重放 + 状态重建。

**对应我们**：QuantBrew 逐字节确定性 + BanDB 重放指纹——方向正确且已实现一半。

### 2.5 嵌入式是趋势

- DuckDB（嵌入式分析）、RocksDB（嵌入式 KV）、DataFusion（嵌入式 SQL）、
  ArcticDB（嵌入式 DataFrame）。

**对应我们**：BanDB 作为“嵌入式引擎 + 本地服务”双形态，符合趋势；
未来若需查询引擎，可嵌 DataFusion 而不是外挂 ClickHouse。

### 2.6 契约/schema/版本化是工程化前提

- MCP 有规范与测试向量；Kafka 有 schema registry；qlib 有 PIT DB；
- 高 star 项目几乎都有：版本化协议/契约 + 兼容性测试。

**对应我们**：BANLV 规范 + 跨语言测试向量已是正确姿势；下一步是 schema
registry 数据化（M1）。

### 2.7 文档/示例/benchmark 决定 star

- awesome-quant 是索引型；freqtrade/qlib 的 README 都有快速开始 + 示例；
- 高 star 项目共性：可复现示例、基准、教程。

**对应我们**：已有文档文化和 configs 示例；开源前补 CI 徽章、双语 README、
benchmark 表（A8 验收已列）。

## 3. 逐项目对我们的启示

| 项目 | 学什么 | 不学什么 |
|---|---|---|
| qlib | PIT DB 思路、Alpha158 候选池、RD-Agent 受控自动化 | 其“全平台”重量；PIT 只覆盖季度基本面 |
| nautilus_trader | Node/适配器/确定性/回测实盘同构 | 全盘替换我们内核（无 A股规则级支持） |
| vnpy | Gateway 分层、MainEngine 收口 | 纯 Python 性能路径 |
| ccxt | 统一适配器 + 插件注册 | 交易所数量本身 |
| Lean | 五模块分离 | C# 生态绑定 |
| vectorbt | 向量化初筛 | 小市值成交乐观 |
| DuckDB/DataFusion | 嵌入式列式查询（未来 BanDB 内部能力） | 外挂数仓依赖 |
| RocksDB | LSM 细节（compaction/bloom/WAL）——我们已是正确子集 | 引入 C++ 依赖 |
| ArcticDB | 版本不可变 + as_of + snapshot | 链式版本索引（旧版本读取慢） |
| FoundationDB | 确定性模拟、可插拔时钟 | 分布式事务复杂度 |
| Kafka | log + 幂等消费 = effectively-once | 集群运维 |
| mem0/Zep | 记忆分类、时间事实 | 托管记忆服务 |
| langgraph | 状态机 + checkpoint + HITL 心智 | 通用编排框架 |
| MCP | 协议规范 + 测试向量 + 工具边界 | 照搬其功能集 |

## 4. 结论

1. **我们的技术选型与高 star 项目一致**：Rust 内核 + Go 引擎 + Python 研究层 +
   自研协议 + 嵌入式存储；
2. **我们的差异化在领域纪律**：A股规则内核 + PIT + 反过拟合证据 + 重放审计，
   没有高 star 项目四者合一；
3. **开源潜力**：高 star 项目的共性（文档、示例、契约、benchmark）我们已有大半；
   缺的是公开生态动作（LICENSE、CI、双语 README、benchmark 表）；
4. **未来借鉴顺序**：M1 schema registry（Kafka/MCP 模式）→ M2 重放服务
   （FoundationDB/Kafka 模式）→ M4 记忆/护栏（mem0/langgraph/MCP 模式）。
