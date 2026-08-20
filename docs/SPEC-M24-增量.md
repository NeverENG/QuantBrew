# SPEC-M24 增量：止损/止盈退出插槽（ExitOverlay）

状态：已裁决（协调者，2026-08-20，基于设计评估报告采纳"引擎插槽+每日重发"方案）。
用户方向：需要及时止损。约束：日线粒度不变（分钟级已裁决不做）。

## 1. 触发价与执行价【前视禁令】

- 触发判定：T 日 `Bar.low`（缺省，贴近盘中止损单语义）或 `Bar.close`（可配置的
  保守选项）跌破止损线；判定时点=收盘后，与策略 on_session_close 同一信息集。
- 执行：**T+1 日开盘价**，复用既有 signals_to_orders/fill_price/滑点管线，
  不新增价格来源。
- **明确禁止**："T 日触发 + T 日成交"的任何变体（含用 low 触发再按 close 成交
  的隐蔽版）——均为前视偏差，回测系统性虚高。

## 2. 价格口径与除权陷阱

- 判定统一用原始价（close/low/avg_cost），禁止用 adj_close（止损是账务概念）。
- 现金分红不调整 avg_cost（引擎现状），除权日原始价制度性跳空会使锚定 avg_cost
  的固定止损产生虚假触发。**必须**处理：追踪止盈天然免疫（锚点同步下移）；
  固定百分比止损在公司行为发生当日跳过评估（实现取此法）或调整锚点。
  除权日回归测试必须覆盖。

## 3. 架构位置

`qb-engine` 新增 `ExitOverlay`（exit.rs 或并入 risk.rs），与 RiskOverlay 同构：
- 状态：entry_price / highest_price / entry_day / cooldown 四个 BTreeMap<Symbol,_>。
- 接线：Engine::run 中 RiskOverlay::apply **之后**、signals_to_orders **之前**
  （组合级熔断优先于个股止损）。
- **不修改 qb-strategies 任何代码**（含 RankBufferSelector）——止损对策略/选择器
  完全透明。

## 4. 每日重发【停牌/跌停不重试问题的解法】

退出条件满足时，ExitOverlay **每个交易日**都重新生成 target_weight=0 覆盖信号，
直到该标的真实清空为止（与 RiskOverlay 冷静期 force_liquidate 同构）。
**禁止**"条件翻转发一次"的一次性状态机——止损最易触发的连续跌停场景恰是
拒单不重试会静默丢失止损保护的场景。

## 5. 再入场冷静期

止损触发后该标的进入 `exit_cooldown_days` 冷静期，期内持续把策略对它的任何
信号覆盖为 0。不通知、不修改 RankBufferSelector.entries——选择器可以照常
选它，引擎层面权重恒为 0，直到冷静期结束。

## 6. 与 min_hold_days 的优先级

止损**可以突破**最短持有期（min_hold_days 抑制排名噪声换手，止损响应真实
亏损，目的不同）。插槽在选择器之后生效，结构上天然绕过，无需特判代码，
但需测试锁定。

## 7. 与 T+1 的关系

退出信号与常规再平衡信号共用完全相同的次日开盘撮合路径，**禁止**任何
"当日成交"特殊通道（会豁免 sellable 检查、破坏 T+1 纪律）。引擎时序保证
（日终解锁先于信号生成）使止损执行时 sellable 恒等于 shares——此架构不变量
需 property 测试固化。

## 8. 规则集与网格纪律

- 三类规则：固定百分比止损（stop_loss_pct）、移动止盈（trailing_stop_pct）、
  时间止损（time_stop_days，达标线固定为 0=跑输即退，不开放第二参数）。
- **分别独立进网格**与"不启用"基线竞争，禁止三类参数叉乘；每类候选 ≤3 个取值。
  某类规则须在 walk-forward 多数窗口被选中才有资格考虑与他类组合。

## 9. 验收

1. fmt/build/test/clippy 四关 exit 0；确定性双跑 diff 空；缺省不配置时零回归。
2. 前视回归测试：T 日触发、T+1 跌停拒单（PriceLimit）、T+2 重新发出（每日重发
   黄金测试）。
3. sellable 恒等式 property 测试（§7 不变量）。
4. 冷静期解耦黄金测试：冷静期内选择器把该标的选回 winners，引擎层权重仍为 0。
5. min_hold_days 突破测试：min_hold_days=20 而第 2 天触发止损，止损照常执行。
6. 除权日虚假触发回归测试（§2）。
7. walk-forward：各类规则 vs 不启用基线，看各窗口选中比例，如实披露未过样本外
   验证的规则。
