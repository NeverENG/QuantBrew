# 调研：Bitemporal 数据建模 —— 有效时间 × 写入时间

状态：研究结论 v0.1（2026-08-23，供 fable 与实现者阅读）

本文回答一个问题：**“时点宇宙”在数据层应该是什么语义？** 结论先行：
它是 bitemporal（双时态）查询——每个事实同时带“有效时间”（valid time）与
“写入时间”（transaction time），BanDB 的 M0 已经做了写入时间轴的一半，
M2+ 需要补有效时间轴与组合查询。

---

## 1. 两个时间轴的定义

| 时间轴 | 含义 | 回答的问题 |
|---|---|---|
| 有效时间（valid time） | 事实在真实世界成立的期间 | “2026-08-17 这天的收盘价是多少” |
| 写入时间（transaction time） | 事实进入系统、被系统知道的时刻 | “2026-08-22 收盘后，系统当时知道什么” |

两者必须分开，因为：

- 财报的**报告期**（valid）≠ **公告日**（transaction）；
- 财报后来被**重述**，旧版本不能覆盖，只能追加新版本（新 transaction time）；
- 回测的“当时能看到什么”由 transaction time 决定，不是 valid time。

这就是 PIT（Point-in-Time）的本质：**bitemporal 模型 + 不覆盖写入**。

## 2. 市场做法对照

| 系统/标准 | 做法 | 值得吸收的点 |
|---|---|---|
| SQL:2011 | 应用时间段表（valid time）、系统版本表（transaction time）、两者合并为 bitemporal 表 | 标准术语：`PERIOD FOR SYSTEM_TIME` + `WITH SYSTEM VERSIONING`；两种时间轴是正交的 |
| kdb+ | `asof`/`aj`：按“最近一条不晚于 t”做时间连接 | as-of 查询原语：不是等值 join，是“最接近的过去” |
| ArcticDB | 每次写入生成不可变版本，`as_of` 读旧版；snapshot 固定一批版本 | 版本不可变 + as_of 参数；大量版本时旧版本读取变慢（链式索引） |
| XTDB | 原生 bitemporal：同时存 transaction time 与 valid time 历史；文件/页级存 temporal 元数据裁剪 | 查询性能靠“每文件/每页 min/max 时间范围”跳过无关数据 |
| Qlib PIT DB | 为季度/年度基本面因子设计的 PIT 存储，按公告日装配 | 明确局限：只覆盖低频基本面，不是通用时态库 |
| 事件溯源 | append-only 事件日志 + projector 投影出可查询的时态表 | 事件日志是审计真相源；查询需要投影层，不能直接扫日志 |

## 3. 映射到我们的领域

| 数据 | 有效时间（valid） | 写入时间（transaction） |
|---|---|---|
| 行情快照 | 交易日 | 归档 fetch 时刻（由生产者显式携带） |
| 财报 | 报告期 | `notice_date`（公告日） |
| 公司行为（分红送转） | `ex_date` | 公告确认日 |
| 宇宙成员（universe） | 生效日 | 归档日 |
| 筛选/推荐 | 交易日 | `produced_at` |
| 模拟盘台账 | 交易日 | paper step 的显式 as_of（不依赖系统时钟） |
| 实验判决 | 测试区间 | 判决写入时刻（M31 指纹时间） |

## 4. 我们 M0 的现状与缺口

现状（`internal/temporal`）：

- 每个版本带 `WriteNanos`（transaction time 轴）；
- `AsOf(versions, tx)` = 写入时间 ≤ tx 的版本中 seq 最大者；
- 版本键 = `logical:v{seq}`，`logical` 里可以含 valid date
  （如 `quote:2026-08-17:600000`）。

缺口：

- **有效时间没有统一查询语义**：valid date 藏在 logical key 里，靠业务约定；
- **没有“有效时间 × 写入时间”的组合查询**：例如“2026-08-22 收盘后，
  按当时已披露财报，平安银行的 ROE 是多少”；
- **修正/重述语义未显式化**：重述 = 新版本 + 新 write_nanos，这个规则要写进
  契约，而不是靠写入方自觉。

## 5. BanDB M2+ 设计建议

### 5.1 键布局（保持 M0 兼容）

```
逻辑键（业务不变）       schema:entity:valid_date
版本存储键               schema:entity:valid_date:v{seq}
当前指针键               schema:entity:valid_date:current
```

valid date 放在逻辑键里（M0 已兼容），transaction time 用 `write_nanos`/`seq`
表达——两个时间轴分别落在键和版本上，正交。

### 5.2 查询原语（建议）

| 原语 | 语义 | 阶段 |
|---|---|---|
| `GET_LATEST` | 最新版本 | M0 |
| `GET_AS_OF(tx)` | 写入时间 ≤ tx 的最新版本 | M0 |
| `GET_VALID_AS_OF(valid_date, tx)` | valid date 命中，且写入时间 ≤ tx 的最新版本 | M2+ |
| `SCAN_VALID_RANGE(start, end, tx)` | 有效期内全部实体的“当时版本” | M2+ |
| `LIST_VERSIONS(entity)` | 全部版本（审计） | M0 |

### 5.3 修正/重述语义（必须写进契约）

- 任何修正 = 追加新版本（新 `write_nanos`），**禁止覆盖**；
- `as_of(tx)` 永远返回“当时系统知道的那一版”；
- 重述前的旧版本保留，供审计与“当时视角”回测；
- 需要 `force` 覆盖的地方必须留痕（参考 M31 `--force-rerun`）。

### 5.4 性能

- 单机个人规模：按 valid date 做 key 范围扫描即可；
- 未来数据量上来，借鉴 XTDB：在文件/页级存 temporal 元数据
  （min/max valid/system time），查询时跳过无关数据；
- 不做完整 SQL 时态引擎，只实现需要的查询原语。

### 5.5 明确不做

- 不做通用 bitemporal SQL；
- 不把交易日历塞进存储内核（日历属于业务契约）；
- 服务端不产生 transaction time（由生产者显式携带，确定性红线）。

## 6. 开放问题（留给 fable 与实现者）

1. 非交易日是否算 valid time 的空洞（`2026-08-22` 是周六，快照不存在，
   `GET_VALID_AS_OF` 应该返回上一交易日还是 not found）；
2. 版本保留策略：superseded 版本何时可回收（审计要求 vs 存储成本）；
3. schema registry 的版本与数据版本如何联动（schema v2 出现后，旧数据
   是否仍可 as-of 查询）；
4. `GET_VALID_AS_OF` 的返回形状：单版本 vs 版本链（含重述历史）；
5. 与 QuantScout `NOTICE_DATE`、QuantBrew `as_of` 切片如何统一为一个
   跨系统查询契约。

## 7. 结论

- M0 的 transaction-time as-of 方向正确，是 bitemporal 的一半；
- M2+ 需要补：valid time 查询原语、修正不覆盖语义、契约化时间轴；
- 这套语义是“时点宇宙”成为可查询能力的关键，也是 BanDB 与
  QuantScout/QuantBrew 的统一时间契约。
