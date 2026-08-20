# SPEC-M23 增量：仓位算法家族（Sizer）

状态：已裁决（协调者，2026-08-20，基于设计评估报告采纳"纯函数枚举"方案）。
用户方向：仓位太单一是盈利受限原因之一；每个新算法必须过 walk-forward 验证。

## 1. 架构

- `qb-strategies` 新增 `sizing.rs`：
  `enum SizingKind { EqualWeight, InverseVolatility { lookback: usize } }`
  + 纯函数 `allocate(kind, ranked_with_vol, total_weight, top_k) -> BTreeMap<Symbol, f64>`。
  不引入 trait object（sizer 仅在本 crate 内使用，无跨 crate 注入边界；共享模块
  模式参照 rank_buffer.rs 先例）。
- `CsMomentum`/`FactorCombo` 组合持有 `SizingKind`，缺省 `EqualWeight`。
- 波动率估计复用 M8 已验证的增量算法：给 `factors::FactorState` 新增
  `pub fn realized_vol(&self) -> Option<f64>`（样本标准差 ddof=1 原始值），
  不重新实现滑动方差。

## 2. 算法语义

- `EqualWeight`：与现状逐字节一致（per_winner = total_weight / top_k）。
- `InverseVolatility`：权重 = `total_weight × (1/σ_i) / Σ_{j∈winners}(1/σ_j)`，
  σ 为 lookback 日窗口日收益率样本标准差。历史不足 lookback 的 winner
  **退化为参与等权分摊**（不丢弃不报错——可负担性判定已确认其为合法 winner；
  退化公式需黄金测试锁定）。
- **只做这两个**。"风险平价简化版"在零相关假设下与波动率倒数加权是同一解析解，
  作为第三网格候选只增加多重比较代价，明确拒绝。

## 3. 与可负担性（M21）的解耦【防循环依赖的显式禁止条款】

可负担性判定（is_affordable / RankBufferSelector::select）**永远使用等权预算**
`ctx.equity × (weight / top_k)`，对 sizing_kind 零感知——M21 全部代码一行不改。
sizer 只在选择完成后的广播阶段把 winners 转换为权重分布。
**禁止**任何将 sizer 实际权重接入可负担性判定的实现（循环依赖：非等权权重
是 winners 集合的函数，而 winners 的确定需要预算判定先行）。

## 4. 归一化：不回填，留现金

被拒/未入选标的的权重直接消失，不按比例回填给其余 winners（回填污染 sizer
语义、引入迭代收敛问题、构成使用者未要求的隐性加杠杆）。现金留账是诚实行为。
报告层新增每次再平衡的"目标权重合计 vs 实际成交后市值权重合计"对照量。

## 5. 配置与管线打通

- `StrategyConfig` 新增可选 `sizing_kind: Option<String>`（"equal_weight" |
  "inverse_volatility"，缺省等权）+ `sizing_lookback: Option<usize>`。
- `[[walkforward.grid]]` 普通字段同等对待。
- **必须**修正 `qb-cli::library::summarize_params` 纳入两个新字段（否则不同
  sizer 的网格候选在摘要表里无法区分）。
- **必须**修正 `qb-cli::validate::required_history` 把 sizing_lookback 纳入
  max_lookback（否则预热不足时波动率窗口静默退化为等权、选参失真无报错）。

## 6. 零回归（协调者修正 2026-08-20：裁决 §4 与本条的冲突）

不配置 sizing_kind 时**交易行为零回归**：全部成交、日结权益、既有指标数值逐项
一致（既有黄金/property/策略测试全不改）。§4 新增的报告对照字段是唯一允许的
report.json 增量（M20 加 rejections_by_reason 同先例，serde 兼容消费方无感）——
除该新增字段外报告逐字节一致。对照字段对等权缺省同样填充（等权+可负担性拒单
场景正是"现金留桌"最需要被看见的场景）。

## 7. 验收

1. fmt/build/test/clippy 四关 exit 0；确定性双跑 diff 空。
2. 数值单测：3 票已知 σ 手算场景验证 InverseVolatility 公式（测试内独立算一遍
   再比对，参照 risk.rs 惯例）。
3. 可负担性零耦合黄金测试：InverseVolatility 给某票远超等权的权重时，入选判定
   仍用等权预算（仅下单股数受影响）。
4. walk-forward 同场竞技：网格两项（equal_weight vs inverse_volatility，其余
   参数固定），验收看各窗口实际选中比例；若 inverse_volatility 仅全样本最优
   而多数窗口仍选等权，如实披露"未通过样本外验证"，不采纳。
