# SPEC-M5 增量契约：配置化因子层（路线A.5）+ 风控叠加层

在 M1~M4 契约基础上的增量。背景与路线取舍见 `DEVELOPMENT.md` §6.2（路线A.5 已选定）。

## 0. 设计原则

> **因子的"计算"留在内核（审计过的 Rust + 黄金测试，增长慢）；
> 因子的"组合"开放为配置（Agent/人自由试，增长快）。
> 风控叠加层独立于任何策略，信号出来后一律过一遍。**

## 1. 因子注册表（qb-strategies 新增，首批 3 个）

每个因子：输入 = 某标的的 adj_close 历史，输出 = 当日因子原始分（f64，可能 None=历史不足）。

| name（配置枚举） | 定义 | 参数 |
|---|---|---|
| `momentum` | adj_close_t / adj_close_{t−lookback} − 1 | lookback ≥ 2 |
| `reversal` | −(adj_close_t / adj_close_{t−lookback} − 1)（短期反转，分数取负） | lookback ≥ 2 |
| `low_volatility` | −(lookback 日的日收益率样本标准差)（低波动者分高） | lookback ≥ 5 |

- 实现为增量算子（环形缓冲，O(1)/事件），每个因子附与朴素全量重算的数值一致性测试
  （沿用 M1 SMA 测试的模式）。
- 注册表 = 枚举 + match，新因子的准入流程与新策略相同（契约→实现→测试）。

## 2. `FactorCombo` 策略（配置驱动的组合）

```toml
[strategy]
kind = "factor_combo"
top_k = 3
rebalance_days = 20
weight = 0.95

[[strategy.factors]]
name = "momentum"
lookback = 120
weight = 0.6

[[strategy.factors]]
name = "reversal"
lookback = 10
weight = 0.4
```

语义（每 rebalance_days 个交易日收盘）：
1. 对每个"当日有 bar 且所有因子历史充足"的标的，计算各因子原始分。
2. 每个因子在当日截面上做 **z-score 标准化**（均值 0 方差 1；截面 n<2 或方差为 0 时
   该因子当日全体记 0——写测试）。
3. 综合分 = Σ 因子权重 × z 分。按综合分降序取前 top_k，各 target_weight = weight/top_k，
   其余 0。并列打破：Symbol 字典序（确定性）。
4. `required_history` = 各因子 lookback 的最大值（walk-forward 预热按此计算）。

校验：factors 非空；每项 name ∈ 注册表、lookback 合法、weight 有限且非零；
因子权重不要求归一（z 分组合下比例才有意义，绝对值无意义——文档注明）。
schema 与常量绑定测试照 M3 §3.5 模式。

一致性测试：单因子 `momentum` 的 FactorCombo 与既有 CsMomentum 在同一数据上的
**选股序列完全一致**（z-score 是单调变换不改排序）——这是新旧实现互证的黄金测试。
CsMomentum 保留不删（向后兼容）。

## 3. 风控叠加层（qb-engine，策略无关）

```toml
[risk]                        # 整段可选；缺省 = 无叠加层，零回归
max_drawdown = 0.20           # 组合回撤熔断阈值（相对权益峰值）
cooldown_days = 20            # 熔断后冷静期（交易日）
vol_target_annual = 0.15      # 年化波动率目标（可选单项启用）
vol_lookback = 20             # 实现波动率窗口
max_position_weight = 0.40    # 单标的目标权重上限（可选单项启用）
```

作用位置：策略产出 Vec<Signal> 之后、信号转订单之前，按固定顺序依次施加：
1. **集中度钳制**：每个 signal.target_weight = min(target_weight, max_position_weight)。
2. **波动率目标缩放**：scale = min(1.0, vol_target_annual / 实现年化波动)，
   实现波动 = 最近 vol_lookback 日组合日收益率样本标准差 × √252
   （不足 vol_lookback 日时 scale=1，不缩放）；所有 target_weight × scale。
3. **回撤熔断**：当日权益较历史峰值回撤 > max_drawdown 时，覆盖一切信号为全体
   target_weight=0，并进入 cooldown_days 冷静期（期间同样全清仓信号）；
   冷静期结束后恢复放行，峰值基准**重置为恢复日权益**（防止立即二次触发）。

- 每次干预产生显式记录（RiskEvent：日期、类型、参数、干预前后权重摘要），
  进报告 JSON 的 risk_events 数组；终端表格加"风控干预次数"一行。
- 黄金测试：手工构造触发回撤熔断的场景，手算熔断日、冷静期、恢复日的持仓与权益
  （注释附手算）；波动率缩放与集中度钳制各一个数值单测。
- 三项全部独立可选（只配其中一项也合法）。

## 4. 演示与验收

1. 全 workspace 测试绿（含 §1 数值一致性、§2 互证黄金测试、§3 风控黄金测试）、
   clippy 干净、确定性逐字节保持、不配 [risk] 与不配 factor_combo 时零回归。
2. 真实演示 A：`configs/factor_10.toml`（momentum 0.6 + reversal 0.4，top_k=3，
   风控三项全开）vs 无风控同参数——对比表全文回报（风控层对回撤/收益的真实影响）。
3. 真实演示 B：walk-forward 网格混合单因子与双因子组合（≥6 组），
   验证 factor_combo 作为网格候选的预热与选参正常，OOS 汇总回报。
4. 顺手项（技术债 §6.4 第4条的低成本例外）：新增 clippy.toml `disallowed-types`
   禁用 std HashMap/HashSet（qb-* 各 crate 生效），违规处改 BTreeMap（预期零处）。

## 5. 明确不做

因子 IC 分析、行业中性化、因子正交化、做空、非线性组合（ML 打分）。
