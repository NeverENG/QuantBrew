# SPEC-M33 增量：实盘执行层（qb-exec / ExecutionAdapter）

状态：已裁决（协调者，2026-08-25，基于执行层广调研全案采纳）。
边界修订记录：用户 2026-08-25 裁决修订内核"无实盘下单"原始边界——执行能力
分层落地，回测内核本身仍零改动。

## 1. 架构红线

- 新 crate **qb-exec**，单向依赖 qb-exec→qb-core；qb-engine/qb-core 零改动。
- qb-exec 是 workspace 内**唯一**允许墙钟与真实网络/文件 I/O 副作用的 crate
  （crate 级文档注释声明；其余 crate 确定性纪律照旧）。
- 执行层是 paper 台账 planned_orders 的消费者与回报者（§6.7 既有共识），
  不改造引擎事件源（PRD DataFeed/ExecutionHandler 旧承诺标注为"不走此路，
  由 M33 替代"）。

## 2. 类型契约（全枚举承载语义，禁字符串/裸 bool）

OrderIntent{client_order_id(确定性推导:plan_date-symbol-side-lots-seq,禁UUID/
墙钟), symbol, side, shares, price_type, reference_price, plan_date,
data_fingerprint} —— 不复用 qb_core::Order（其序列化逐字节稳定性是红线，
不得加字段）。
Divergence 枚举：Unfilled/PartialFill/PriceDeviation/QuantityMismatch/
FeeMismatch/**UnexpectedFill（对不上任何计划的券商成交→强制触发 kill switch）**。
BrokerOrderStatus 含 Unknown(原始值) 兜底——xtquant 状态枚举未完整查证
（48/49/51/52/53/55/废单编号列为 M33b 实测项）。

## 3. 对账语义反转【红线】

exec_ledger.jsonl = **事实记录**（append-only），与 paper ledger（重放产物）
语义相反：券商为真相源，检验"实际 vs 计划"的偏离。**显式排除在 --rebase
之外**——真实成交是既成事实，任何重跑逻辑不得重建。另产资金/持仓漂移报告
（券商真实状态 vs 期望状态，超阈值报警，以券商为准）。

## 4. 安全护栏（一等公民，独立门模块，每次提交前重新求值）

GuardrailViolation 枚举：单笔限额/单日累计限额/标的白名单/kill switch
（支持熔断文件路径,免发配置即可叫停）/单日委托笔数/限价偏离参考价带/
计划新鲜度(plan_date==今日)/**L1 每笔人工确认门（硬阻塞非记录）**。
配置 [exec.guardrail] 段。策略与 adapter 均不感知护栏存在。

## 5. Adapter 分层（定位不对称，如实声明）

- paper：既有重放模拟，**不重构去实现本 trait**（无意义返工），文档标注为
  同模式第零参照系。
- **manual（M33a，零新依赖，立即实施）**：submit=生成人可读执行清单；
  fills=读 `quantbrew paper import-fills` 人工回填。L1 全流程：
  paper step 产 planned_orders → exec plan 生成清单 → 人工券商端执行 →
  import-fills 回填 → exec reconcile 对账。
- **qmt_file（M33b，等 Windows 主机+券商 miniQMT）**：采纳文件握手方案——
  Windows 侧几十行 Python 桥（直调 xtquant 官方 API）读 intent 写 fill，
  Rust 侧仅文件轮询，零新 Rust 依赖，规避早期 proxy 供应链风险。
  幂等兜底三层：本地预写日志/提交前 query_stock_orders 弱匹配/order_remark
  携带（回传可靠性为第一实测项）。

## 6. 合规硬前置【不可绕】

- L2+ 自动下单构成"程序化交易"，**先报告后交易**（报券商→券商5交易日内报
  交易所）是上线前硬条件。日频体量远低于高频门槛（300笔/秒或2万笔/日），
  无高频附加义务。
- L1 人工执行"大概率不构成程序化交易"是**推断非官方认定**——M33a 上线前
  向券商合规窗口口头确认并留档。

## 6b. 资金缩放（用户裁决 2026-08-25）

候选模拟盘保持 100w 百分比记分（观察期口径不变）；实盘执行按真实资金缩放：
`exec plan --capital 10000` 取 paper 台账目标权重 × 真实资金 → 整手取整生成
订单清单。缩放不可行项（一手超该仓位预算）**降级披露**（清单里标注"跳过:
整手不可行"+该权重份额留现金），禁静默丢弃；清单尾部输出"计划权重 vs 1w
可实现权重"对照（资金效率损耗透明化）。1w 可执行性实测结论作为各候选
L1 资格的硬依据。

## 7. 命令面与实施

`quantbrew exec plan / submit --adapter <manual|qmt_file> / reconcile` +
`paper import-fills`（§6.7 承诺命令名沿用）。
M33a：qb-exec crate+类型+护栏+manual adapter+四关+护栏枚举全路径测试——
排 M26 阶段3 之后、M32 实现之前（L1 日期 9/17 更近）。
M33b：等用户侧 Windows 主机+券商开通+报备确认；届时协调者同步放开 scripts/
写入边界（桥接脚本落点）。
