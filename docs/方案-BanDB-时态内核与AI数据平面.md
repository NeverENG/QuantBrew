# 方案：BanDB —— 时态内核与 AI 数据平面

状态：**方案稿 v0.1（2026-08-23）**

本文档把 BanDB 的优化路线落成可执行方案。定位沿用已确认的方向：**AI 原生时序数据引擎**——
时序给重量，确定性给独特性，AI 给方向。QuantBrew/QuantScout 是它的确定性计算模块与数据采集模块，
时点宇宙是它在量化领域的第一个杀手场景。

---

## 1. 目标与定位

### 1.1 一句话定位

> BanDB 是一个 AI 原生时序数据引擎：所有数据版本化、可按时点查询、状态可由账本重放自校验；
> Agent 只能读可验证真相、只能写待裁决提议；时序是内核，确定性是独特性，AI 是方向。

### 1.2 与三个系统的分工（不越界）

| 系统 | 角色 | 拥有什么 | 不做什么 |
|---|---|---|---|
| QuantBrew | 确定性计算内核 | 策略、回测、walk-forward、证据关、模拟盘计算 | 不持有数据状态、不直接对接 agent |
| QuantScout | PIT 数据采集适配器 | 外部数据源 → 符合 BanDB 契约的数据 | 不再当存储，不自己解释 schema |
| BanDB | 数据 + 记忆 + 控制面 | 数据集、审计、重放、Job、提议、证据链 | 不做完整 TSDB，不替代 ClickHouse 分析，不做实盘撮合 |

### 1.3 “优秀”的验收定义

每一层做完，用三问验收：

1. 同一份数据是不是只有一个真相源，其余都是可重建的导出物？
2. 任何状态能不能从账本重放出来、指纹一致？
3. Agent 能不能提议但不能乱改状态？

三个都答“是”，才算这一层打磨完。

---

## 2. 现状盘点（2026-08-23 实查）

### 2.1 BanDB 已有地基（比预期多）

| 能力 | 现状 | 位置 |
|---|---|---|
| BANLV v1 生产协议 | 已立宪：帧格式、状态码、dropped reason 扩展、11 条跨语言向量 | `docs/BANLV-协议规范.md`、`docs/banlv/vectors.json` |
| BANLV v2 | codec（14 字节定长头 + magic/ver + opcode/type/corr_id）、HELLO 协商、ack 三档、FLUSH/STAT/BYE、RouterV2 已实现；**生产入口 cmd/ban-server 尚未注册 RouterV2** | `bannet/codec`、`bannet/negotiate`、`service/router_v2.go`、`docs/rfc/BANLV-2.md` |
| 时态内核 M0 | `internal/temporal` 纯语义已实现并测试：版本键、Latest/AsOf、确定性 Fingerprint；**未接线到 router/storage** | `internal/temporal/temporal.go`、`docs/rfc/时态内核-M0-版本化与as-of.md` |
| 存储 | WAL + LSM（双内存表、SSTable、compaction、retention、bloom、block cache）；**当前语义是“同 key 覆盖”** | `storage/` |
| schema 注册表 | 按 key 前缀分派 Validator；quote 校验（必填/price>0/OHLC/±21% prev_close） | `service/ingesthook/schema/` |
| 投递 | ClickHouseSink 真实实现 + governance PriorityRouter（主 CH + File 兜底、熔断恢复），默认 `file` | `service/delivery/`、`docs/clickhouse-schema.md` |
| 协议对照 | BANLV 比 gRPC 约快 26%（规范记录）；gRPC 定位为基准对照 | `docs/BANLV-协议规范.md` §5 |

### 2.2 QuantScout 现状

| 工件 | 文件名规则 | 关键字段 / 语义 |
|---|---|---|
| universe | `data/universe/{date}.csv` | code,name,market,board,listing_date；北交所 listing_date 结构性缺失 |
| universe_history | `data/universe_history/{date}.csv` + `.meta.json` | 月首近似 + 诚实边界；只消除入场前视偏差，退市偏差为 0 |
| snapshot | `data/snapshots/{date}.csv` | code,market,name,open,close,high,low,volume_hand,amount_yuan,turnover_pct,mktcap_circ_yi,mktcap_total_yi,quote_timestamp；**open 是 2026-08-19 新增，旧归档缺列** |
| fundamentals | `data/fundamentals/{report_date}/{fetch_date}.csv` | report_date / notice_date / update_date / qdate / data_type + 财务字段；PIT 靠 notice_date 逐日装配 |
| screens | `data/screens/{date}.json` | date、universe_date_used、history_dates、factors_used、funnel、candidates |
| recommendations / review | `data/recommendations|review/{date}.json` | 推荐与 T+N 复盘 |
| BanDB 导出 | `scout/export_bandb.py` | key=`quote:{date}:{code}`；v1 逐行 PUT；按 code 升序规避 dropBackward；**本地预测器是 v1.1 前的历史遗留** |

### 2.3 QuantBrew 现状

| 工件 | 位置 | 关键字段 / 语义 |
|---|---|---|
| 历史行情 | `data/ashare/{code}_daily.csv` | date,open,high,low,close,volume,amount,adj_close；目前 222 只 |
| 公司行为 | `data/ashare/{code}_events.csv` | ex_date,cash_per_share,share_ratio；复权三分原则（规则用真实价、指标用自建总回报、账务用现金流） |
| 配置 | `configs/*.toml` | files / universe 双模式（M26 已裁决，分阶段实施） |
| 模拟盘台账 | `paper_ledger*/ledger.jsonl` | date,equity,cash,positions,fills_today,planned_orders,corporate_events_today,risk_events_today,data_fingerprint,benchmark_equity |
| 实验台 | `crates/qb-cli/src/experiment.rs`（在途） | M31 已实现：指纹 = 规范化(规格 + 数据集指纹)、registry.jsonl append-only、p_raw/p_global、test_index、cached/force-rerun |
| 自动化 | `scripts/paper_daily.sh` 等 | daily_update → paper step → 通知；退出码 0/1/2 语义已定 |

### 2.4 必须解决的隐式约定风险

1. **三个事实源**：CSV 归档、BanDB 镜像、ClickHouse 各自存在，无唯一真相源；
2. **schema 演化靠文件名 + 注释**：snapshot 的 `open` 缺列靠“跳过”兼容，无 schema 版本；
3. **PIT 语义各系统各自实现**：`NOTICE_DATE`、`quote_timestamp` 反解、universe_history 诚实边界、as-of 切片，没有统一时点原语；
4. **幂等靠脚本逻辑 + 文件名**：只有 paper ledger 有 fingerprint，M31 注册表尚未接入系统数据流；
5. **数据生命周期割裂**：screen 的 `history_dates`、fundamentals 的 `report_date`、回测输入文件互无显式引用；
6. **跨系统契约靠路径 + 注释**：`{code}_daily.csv`、`YYYY-MM-DD.csv`、`BANDB_CLIENT_PATH` 相对路径；
7. **协议升级未同步主链路**：QuantScout 仍走 v1 + 本地预测器，而 BANLV v1.1 已能回传 reason，v2 已实现但未接生产入口。

---

## 3. 目标架构

```
┌──────────────────────────────────────────────────────────┐
│ AI 数据平面：Context API / Proposal API / 证据图谱 / 状态机 │
├──────────────────────────────────────────────────────────┤
│ 对象与任务控制面：Dataset/Job/Experiment/Strategy 对象      │
│  + 本地 reconcile 循环（类 CRD，不用 k8s）                  │
├──────────────────────────────────────────────────────────┤
│ 确定性重放层：账本重放 + 指纹对账 + 审计查询                 │
├──────────────────────────────────────────────────────────┤
│ 时态内核：版本化写入（写不覆盖）/ as-of / 双时态 / schema 版本 │
├──────────────────────────────────────────────────────────┤
│ 存储与传输：WAL + LSM + BANLV v2 + 多语言 SDK               │
└──────────────────────────────────────────────────────────┘
```

### 3.1 时态内核语义

- 逻辑键不变：`quote:2026-08-17:600000`；
- 每次写入产生不可变版本：`quote:2026-08-17:600000:v0000000000000003`；
- `:current` 指针存 `(seq, payload_hash)`，快速 GET 与对账用；
- `as_of(t)` 返回“写入时间 ≤ t”的版本中 seq 最大的一条，绝不返回未来写入；
- `Fingerprint(entries)` 对 `(LogicalKey, Seq, Payload)` 做确定性 sha256，排序无关、长度前缀防歧义；
- 双时态演进：M0 先做“写入时间 as-of”；“有效时间”（财报期间、快照交易日）由业务 key 表达；
  M2+ 再做有效时间 × 写入时间的统一 bitemporal 查询，避免一步到位。

### 3.2 对象模型（相当于自有 CRD）

| kind | 作用 | 示例 |
|---|---|---|
| `DataSource` | 声明数据源 | 腾讯快照、baostock、QMT |
| `Dataset` | 版本化数据集 | snapshots@2026-08-22 v3 |
| `IngestJob` | 采集/入库任务 | daily_snapshot |
| `FactorJob` | 因子计算 + 证据关 | amihud_gate_v2 |
| `Experiment` | M31 假设实验 | momentum_250_top5 |
| `Strategy` | 策略库存档 + 升降级状态 | candidate1 |
| `PaperAccount` | 模拟盘 + 对账状态 | paper_10 |
| `FactorSimilarity` | 因子收益相关性边 | corr>0.7 → suspect_duplicate |
| `Proposal` | Agent 提议（只能写这个） | 新因子/新假设 |

---

## 4. 里程碑（按依赖顺序）

### M0：BANLV v2 生产接线 + 时态内核接线

目标：让“写不覆盖 + as-of + 指纹”成为协议与存储的一等能力，而不是 `internal/temporal` 里的纯语义孤岛。

任务：

1. `cmd/ban-server` 注册 `RouterV2`（现在只有测试接线）；
2. v2 opcode 扩展：`PUT_VERSIONED` / `GET_AS_OF` / `LIST_VERSIONS` / `REPLAY_FINGERPRINT`
   （opcode 编号以 `codec.OpcodePut=0x01` 现有枚举为基准顺延；响应体沿用 v2 结构化 `[statusCode][reason][payload]`）；
3. storage 增加版本化写路径：写版本键 → 写 `:current` 指针（崩溃安全顺序不变），
   `PUT_VERSIONED` 不覆盖旧版本；`GET` 读指针，`GET_AS_OF` 走版本扫描；
4. **兼容决策**：v1 `PUT` 保留“覆盖”语义（老客户端零破坏）；版本化只属于 v2 新 opcode，
   不静默改变既有行为；
5. Python 客户端实现 v2 版本化写入 + as-of 读；跨语言向量 `vectors-v2.json` 扩展新 opcode；
6. QuantScout 导出迁移到 v2：`PUT_VERSIONED` + 服务端真实 reason 替代本地预测器。

验收：

- `go test ./...` 全绿，v1 既有测试零回归；
- 同一逻辑键写 3 个版本，`GET` 返回最新、`GET_AS_OF` 只返回当时可见版本；
- 5241 行真实快照两次导出：版本数正确、`as_of` 结果与首次导出一致；
- 重启后重放版本集合，`Fingerprint` 与 `:current` 一致；
- Python 与 Go 对同一组向量编解码逐字节一致。

### M1：schema registry 数据化 + 契约层

目标：schema 从“Go 代码里注册 + 注释里解释”变成机器可读、版本化、跨仓共享的契约。

任务：

1. 契约文件：`contracts/*.schema.json`（字段/单位/必填/校验规则/幂等键/PIT 语义/生产者/消费者/schema version）；
2. 服务端启动时加载契约并强制校验；类型号（v2 `type` u16）与契约一一映射；
3. 修复 `dropBackward` 根因：单调性检查按 type 分派，不再用“最后一个冒号前后”的 key 启发式；
4. QuantBrew/QuantScout 共同引用同一份契约 registry，覆盖
   universe / snapshot / fundamentals / screen / recommend / review / daily / events / report / ledger / experiment；
5. 旧归档缺列（如 08-17/08-18 无 `open`）改为**显式降级记录**，而不是静默跳过。

验收：

- schema v1→v2 演进有版本号可追溯；
- 缺列/单位错误在写入前被结构化拒绝，reason 可机读；
- QuantScout 导出不再依赖本地预测器，服务端 reason 与实测 19 条拒绝 100% 对齐。

### M2：确定性重放与对账

目标：让“状态 = 账本的函数”变成可调用的服务，而不是测试里的一个函数。

任务：

1. `REPLAY_FINGERPRINT`：按数据集/时间范围扫描版本集合 → 重放最新状态 → 指纹与 `:current` 比对；
2. 审计查询：`LIST_WRITES`（谁在何时写了什么、来源、指纹、schema 版本）；
3. 接入 paper ledger 对账：QuantBrew 的 `data_fingerprint` 与 BanDB 数据集指纹交叉验证；
4. ClickHouse sink 作为导出物闭环：`export_to_clickhouse` Job 从 BanDB 数据集导出，CSV 只做导出格式
   （**可选，个人阶段延后**：单机规模用 BanDB 查询 + Parquet 导出即可，出现分钟级/tick 级数据或多人并发查询再启用）。

验收：

- 注入单字节漂移 → 指纹不一致报警（黄金测试）；
- 重启后重放结果与崩溃前一致；
- 模拟盘对账从“文件指纹”升级为“BanDB 指纹 + 台账双重验证”。

### M3：对象模型与声明式 Job 控制面

目标：daily 流水线从 shell 串联升级为“声明式任务 + 本地 reconcile 循环”。

保留 K8s Job 的心智模型，但不用 K8s：Job 对象直接长在 BanDB 键空间里，天然可审计、可重放。

```
job:spec:{name}            期望状态（声明式 spec，apply 写入）
job:status:{name}          观测状态（phase/last_run/retry/verdict）
job:events:{name}:v{seq}   事件账本（每次执行一条，走时态内核版本语义）
```

spec 用 JSON 定义（Go 标准库即可解析，不引入 TOML/YAML 解析依赖）；调度、依赖解析、
重试退避按“干净优先”原则决定手写或上库——核心语义手写，复杂解析用成熟库。

任务：

1. 对象注册表（kind/spec/status/phase/last_verdict），TOML 声明；
2. 单进程 reconcile loop：调度、依赖、重试、幂等、告警；
3. 首批 Job：`scout_daily`、`paper_daily`、`evaluate_and_notify`、`export_to_clickhouse`；
4. M31 注册表迁入 BanDB 对象索引（文件仍是 git 审计源，双写过渡）；
5. 策略生命周期状态机：Hypothesis → Gate → Candidate → Paper → Live/Retired。

验收：

- 同一 Job 重跑一万次，结果与账本一致；
- 失败自动重试、重试仍失败告警；
- 不引入 k8s/Ray；分布式信号出现前不做分布式调度。

### M4：AI 数据平面

目标：让“Agent 只读真相、只写提议、引擎裁决”成为正式接口。

任务：

1. `Context API`：为研究员 agent 组装确定性上下文包（数据集版本、测过哪些因子、最近判决、策略状态、风控红线）；
2. `Proposal API`：agent 只能提交假设/因子/实验提议，引擎负责指纹、相似度、证据关、入账；
3. `FactorSimilarity`：因子收益相关性矩阵，>0.7 自动打 `suspect_duplicate` 并拒绝进证据关；
4. 证据图谱查询：`factor → experiment → strategy → paper → review` 一次走完；
5. Agent 产出（推荐/复盘）落成 `Proposal` 对象，由确定性管道裁决。

验收：

- 越权写数据被结构化拒绝（黄金测试）；
- 相似因子（相关性 >0.7）无法进入证据关；
- agent 能回答“amihud 测过几次、判决是什么、进了哪个策略、模拟盘如何”。

---

## 5. 关键决策与边界

| 决策 | 结论 | 理由 |
|---|---|---|
| v1 PUT 语义 | 保持覆盖，版本化只属于 v2 新 opcode | 老客户端零破坏；语义变化必须显式 |
| 双时态 | M0 先写时 as-of，有效时间走业务 key；M2+ 再做 bitemporal | 避免一步到位，先立住 PIT 红线 |
| ClickHouse | 永远是下游分析引擎，不做真相源 | 真相源只能有一个（BanDB 账本） |
| 数仓部署 | 个人阶段不部署 ClickHouse；`deploy_all.sh` 的 ClickHouse 安装改为可选，M2 的 `export_to_clickhouse` Job 降级为可选 | 单机个人规模 BanDB + Parquet 导出足够，避免运维负担 |
| k8s/Ray | 不引入；reconcile 单进程先做 | 负载规模远未到分布式；心智模型保留 |
| gRPC | 维持基准对照定位 | BANLV 是生产主协议 |
| 系统时钟 | 确定性路径不依赖 `now()`；实验时间用 `as_of` 表达 | M31 已定，BanDB 审计沿用 |
| 本地预测器 | 删除，改用服务端真实 reason | v1.1 已解决，预测器是历史遗留 |
| 依赖策略 | 核心语义（时态/状态机/对象模型）手写保持纯粹；外围复杂件（cron 解析、序列化、HTTP 等）可用成熟库 | 干净优先，不为“零依赖”重复造复杂轮子 |
| 付费数据 | 暂不采购；先用免费源（baostock/akshare/腾讯归档）跑通闭环 | 先验证系统，再决定是否投入 Tushare 等数据源 |

---

## 6. 数据契约清单（第一版范围）

| 工件 | schema 版本 | PIT 语义 | 幂等键 | 生产者 → 消费者 |
|---|---|---|---|---|
| universe | v1 | 当日名单 | `date` | QuantScout → BanDB/Brew |
| universe_history | v1 | 月首近似 + 诚实边界 | `date` | QuantScout → Brew |
| snapshot | v2（open 引入） | 交易日 + quote_timestamp | `date+code` | QuantScout → BanDB/Brew |
| fundamentals | v1 | notice_date 逐日装配 | `report_date+fetch_date+code` | QuantScout → 研究层 |
| screens | v1 | 引用 universe_date + history_dates | `date` | QuantScout → 通知/agent |
| recommendations | v1 | 引用 screen date | `date` | QuantScout → Brew/agent |
| review | v1 | T+N 复盘 | `date` | QuantScout → agent |
| daily bars | v1 | 原始价 + adj_close + events | `symbol+date` | Brew 读取 |
| report.json | v1 | as_of 截止 | `config+as_of+dataset_fingerprint` | Brew → 研究层 |
| paper ledger | v1 | 逐日快照 + fingerprint | `date` | Brew → BanDB 对账 |
| experiment registry | v1 | as_of 截止 + test_index | `fingerprint` | Brew(M31) → BanDB 索引 |

---

## 7. 落地顺序与第一步

建议顺序：**M0 → M1 → M2 → M3 → M4**，每一里程碑独立验收，不铺平台。

第一步（可立即开工）：M0 的第 1–4 项——把 `internal/temporal` 接进 storage 与 RouterV2，
`cmd/ban-server` 注册 v2，并用 5241 行真实快照做 as-of/重放验收。

> 原则：先让“时态内核”成为可摸到的真实能力，再谈对象模型与 AI 平面。
