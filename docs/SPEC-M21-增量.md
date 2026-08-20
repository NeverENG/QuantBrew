# SPEC-M21 增量：可负担性约束（攻 BelowOneLot 系统性锁死）

状态：已裁决（协调者，2026-08-20，基于设计评估报告三方案对比采纳 A′）。
本文件是 M21 的唯一功能契约；实现不得偏离，发现契约与代码现实冲突时停工上报。

## 1. 背景与根因

CsMomentum/FactorCombo 选出的 winner 若一手（lot_size 股）成本超过其目标仓位槽
预算（equity × per_winner_weight），当前行为是下单 → 被 BelowOneLot 拒单 → 该槽
资金闲置。更严重的根因：`RankBufferSelector.entries` 记录的是"被 select() 选中"
而非"真实成交"（rank_buffer.rs:78-84），买单被拒的标的仍被当作"已持仓"享受
缓冲带保护，导致同一个不可负担标的被永久锁死在缓冲带内、排名顺位永远无法递补
（小资金+高价股场景实测：50k 档 600519 全程 69 次信号全拒零成交；100w 档
momentum_10 也有 66 次 BelowOneLot 拒单，其中含此类与漂移差额两种成分）。

## 2. 契约修订

### 2.1 `TradingRules` 新增默认方法（qb-core）

```rust
fn min_tradable_shares(&self) -> f64 { 0.0 }
```

默认 0.0 = 无手数粒度约束（现行为，未覆写实现零回归）。`AShareRules` 覆写返回
`self.lot_size`（100.0）。扩展手法参照 `Strategy::attribution()` 先例
（SPEC-M9 §2）：给已有 trait 追加可选能力，不修改既有方法签名。

### 2.2 `Ctx` 新增只读字段（qb-core）

```rust
pub min_tradable_shares: f64,
```

由引擎在构造 Ctx 时填入 `rules.min_tradable_shares()`。生产构造点唯一
（qb-engine::run 内），测试构造点随编译错误逐一补齐。

### 2.3 `RankBufferSelector::select` 签名扩展（qb-strategies）

新增两个输入：
- **当前真实持仓集合**：判定标的是否真的被持有（真实份额 > EPS），不再单纯依赖
  内部 entries 簿记；
- **可负担性判定**（闭包或等价形式）：由调用方（CsMomentum/FactorCombo）按自己的
  per-winner 权重公式 + ctx.equity + 当日价格 + ctx.min_tradable_shares 算好传入。
  RankBufferSelector 本身不掺和任何权重/价格计算——选择器只管选择语义。

判定规则：
- **留任**：symbol 只有在"真实持仓非零"或"通过可负担性判定"时才继续享有
  缓冲带/最短持有期保护；被选中但从未真正成交的标的不再天然受保护。
- **补位**：按名次顺序遍历候选，跳过不可负担者（不计入补位配额，不是提前截断），
  直至补满 top_k 或候选耗尽。

### 2.4 明确不做（scope 边界）

- **已持仓标的不强制清仓**：价格涨到"新建一手超预算"时维持持仓不动，仅当正常
  排名/缓冲带/最短持有期逻辑判定换出时才换出。可负担性只约束"新晋"候选——
  强制清仓会制造无实际再平衡动机的交易（还吃印花税），不诚实。
- **卖出侧不对称处理**：清仓信号已被 rules.rs "清仓允许零股"例外覆盖；非清仓
  部分减仓不足一手属权益漂移取整噪音（drift-diff），与"选股-预算错配"是不同
  性质的问题，明确 scope 外。
- **不新增任何配置参数**：预算 = ctx.equity × 策略自身权重公式，门槛 =
  min_tradable_shares × 当日 close，全部来自已有数据流，零陈旧风险。

## 3. 零回归要求

`min_tradable_shares` 缺省 0.0 时（含 CryptoRules 及所有未覆写实现），可负担性
判定恒为真，全部行为与现状**逐字节一致**（同配置 report.json diff 为空）。

## 4. 验收

1. 全量测试/clippy/确定性双跑 diff 照常全绿。
2. 新增测试：(a) 小资金+高价股场景，不可负担 winner 被顺位递补、不再锁死缓冲带；
   (b) 被拒未成交标的不享受留任保护；(c) 真实持仓标的价格涨破预算后不被强制清仓；
   (d) min_tradable_shares=0 路径与旧行为逐字节一致。
3. **拒单成分核对**（不许笼统断言归零）：用 momentum_10 的 BelowOneLot 拒单按
   symbol+日期分组，区分"该 symbol 从未有过成交"（本方案应消除）与"已有历史
   成交、当次差额不足一手"（drift-diff，本方案不处理），改造前后对比给实测数字。
4. 资金敏感性复验：50k/100k 档重跑候选一号精确参数单窗回测，确认 600519 被
   顺位递补取代（而非继续零成交占坑），给出改造前后对比。
