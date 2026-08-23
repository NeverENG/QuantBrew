# 学习路线：Rust 量化怎么搭

状态：学习路线 v0.1（2026-08-23，调研先行）

目的：不是“从零学 Rust”，而是**看懂自己项目的 Rust，再对照外面怎么做**。
八步走完，既补 Rust 功底，又逐条验证 QuantBrew 的架构选择——哪些做对了、
哪些值得借鉴、哪些明确不借鉴。

---

## 0. 为什么以自己项目为主

QuantBrew 已经是一个 7-crate 的 Rust workspace（qb-core / qb-data / qb-engine /
qb-strategies / qb-report / qb-testkit / qb-cli），而且有明确设计纪律：

- 内核禁止系统时钟（LCG、BTreeMap、逐字节可复现）；
- 规则/费用/策略全部 trait 化、config-driven；
- 黄金测试 + walk-forward + bootstrap + M31 实验台构成证据链。

所以学习路径是：**精读自己的 crate → 对照外部实现 → 小步扩展**，不重造轮子。
每一步都产出一页笔记，沉淀到 docs/，最终由 fable 决定是否进代码。

---

## 1. 外部参照（2026-08 实测）

| 项目 | 语言/形态 | 一句话 | 我们对照什么 |
|---|---|---|---|
| [quantwave](https://github.com/lavs9/quantwave) | Rust + Polars | 221 个原生指标（含 Ehlers DSP 全套、流式/批式位级一致）、内置回测 | 指标体系的组织方式：metadata、参数声明、流式与批式一致性 |
| [openquanter](https://github.com/openquanter/openquanter) | Rust | 组件化量化框架，回测建模保证金与强平，自称确定性、AI-native | 组件切分方式（engine/strategies/data 按 crate 拆）与确定性纪律 |
| [polars_backtest_extension](https://github.com/Yvictor/polars_backtest_extension) | Rust + Arrow | Polars 原生的快速组合回测：T+1 撮合、风控、OHLC 触碰退出 | 撮合/风控/退出语义，验证我们 T+1 与整手实现的取舍 |
| [nautilus_trader](https://github.com/nautechsystems/nautilus_trader) | Rust + Python | 生产级确定性事件驱动交易引擎，Rust core 与 Python 壳分层 | 时钟抽象、事件驱动架构、Rust 核心与外壳的分层 |

书籍（可选，商业出版物，先精读文档/blog 足够）：

- 《Event-Driven Trading Architecture in Rust: Designing Deterministic, Fault-Tolerant Market Systems》（2026-04）——事件驱动 + 确定性 + 容错，与我们的方向重合度最高；
- 《Deterministic Trading Engines in Rust》（2026-01）——偏 HFT 执行（kernel bypass、低延迟），**离我们远，选读**。

---

## 2. 八步路线

### Step 1：qb-core —— 数据模型与规则（约 1 周）

- 精读：价格/bar 类型、`TradingRules`、`CostModel`、黄金测试、确定性纪律注释；
- 对照：openquanter 的保证金/强平建模、nautilus_trader 的 Clock/TimeEvent 设计；
- 验收：能回答三个问题——为什么内核禁止系统时钟？为什么 CostModel 是 trait 而不是 config？T+1/涨跌停/费用建模在哪一层、为什么？

### Step 2：qb-data —— 数据接入与 PIT（约 1 周）

- 精读：CSV 装载、复权三分原则（规则用真实价/指标用总回报/账务用现金流）、公司行为事件、universe 装配；
- 对照：quantwave 的 Polars 数据管道、ArcticDB 版本化 DataFrame（as-of 思路）、QuantScout 的 PIT 导出；
- 验收：画得出 PIT 装配流程，说清幸存者偏差的两道防线（universe_history 入场边界、退市偏差为 0 的诚实边界）。

### Step 3：qb-engine —— 撮合与执行（约 1 周）

- 精读：事件循环、成交语义（T+1、整手、板块涨跌停、开盘价成交）、确定性重放；
- 对照：polars_backtest_extension 的 T+1/风控/触碰退出、nautilus_trader 的 backtest engine、新书的事件驱动章节；
- 验收：能解释“开盘价全额成交”为什么是诚实假设；能说出改成分钟级撮合要动哪几个面（数据粒度、部分成交、队列假设）。

### Step 4：qb-strategies —— 策略家族与因子（约 1 周）

- 精读：`Strategy` trait、7 因子 + 5 策略结构体、walk-forward 网格、embargo；
- 对照：quantwave 221 指标的 metadata/参数设计、vectorbt 的秒级参数扫描思路；
- 验收：能写出“新因子从表达到证据关”的完整工序（实现 → 黄金测试 → walk-forward → bootstrap → M31 注册）。

### Step 5：qb-report —— 证据与账本（约 1 周）

- 精读：bootstrap、White's Reality Check、M31 实验台（registry.jsonl、p_raw/p_global、test_index）、模拟盘 ledger fingerprint；
- 对照：Lean 的报告模块、vectorbt 回测报告、QuantDinger 的复盘闭环；
- 验收：能解释 p_raw 与 p_global 的区别；为什么 ledger 用 fingerprint 校验而不是信任 JSON 本身。

### Step 6：外部精读（选 1–2 个，约 1–2 周）

- 首选 nautilus_trader Rust core（尤其博客 [Clocks and Timers](https://nautilustrader.io/blog/clocks-and-timers/)）；
- 次选 quantwave（指标体系）或 openquanter（组件切分）；
- 产出：一篇对照笔记，逐条写“我们更优 / 可借鉴 / 不借鉴及原因”，落 docs/。

### Step 7：受控加新因子（约 1 周）

- 在现有架构上新增一个因子（不引 ML），完整走一遍：表达 → 黄金测试 → walk-forward → bootstrap → M31 实验台；
- 验收：全流程自动化、注册表留痕、确定性不变。

### Step 8：性能与并行（约 1 周）

- 用 rayon 并行 walk-forward 网格、按日期/标的分片；理解“并行计算”与“逐字节复现”的边界（并行只允许在可归约的分片上做，账本级必须串行）；
- 对照：vectorbt 的 Numba/Cython 向量化、polars_backtest_extension 的 Arrow 向量化；
- 验收：记一份基准（加速比、内存、确定性校验结果），写进 docs。

---

## 3. 节奏约定

- 每周 1–2 步，总周期 6–8 周，与 KairosFlux 调研并行推进；
- 每步只精读与我们有映射的章节，不泛读；
- 每步产出一页笔记（“我读懂了什么 / 我们的选择对不对 / 是否值得借鉴”），追加进本文档或独立成篇；
- 学习笔记 ≠ 实现方案：只有明确“进内核”的结论才写 SPEC 移交 fable。
