# SPEC-M8 增量契约：均值回归策略家族

目标：第二个独立策略家族,对应产品化标准 B1（≥2 家族 OOS 跑赢基准）。
与动量系的相关性越低越好——这也是未来组合的分散化原料。

## 1. 新因子（进注册表,与既有因子同规格）

- `zscore`：(adj_close_t − SMA_n) / SampleStd_n（ddof=1,n=lookback≥5）。
  超卖为负、超买为正。增量实现 + 朴素重算一致性测试。
  （FactorCombo 自动获得此因子——注册表架构的红利,零额外接线。）

## 2. `MeanReversion` 择时策略（持仓管理定位:每票独立状态机）

```toml
[strategy]
kind = "mean_reversion"
lookback = 20        # z 窗口
entry_z = -2.0       # z ≤ entry_z 时建仓（超卖买入）
exit_z = 0.0         # z ≥ exit_z 时清仓（回归即离场）
weight = 0.95        # 总仓位上限,每票 weight/N（N=池内标的数,运行期常量）
```

- **每个交易日**收盘评估（不是每 N 日——择时策略的换手由迟滞带天然限制）。
- 每票独立状态机：空仓 & z≤entry_z → target=weight/N;持仓 & z≥exit_z → target=0;
  其余日不发该票信号（仅状态翻转时发,同 SmaCross 惯例）。
- 校验：lookback≥5、entry_z<exit_z、entry_z<0、weight∈(0,1]。
- required_history = lookback+1（walk-forward 预热绑定）。

## 3. 验证与演示（B1 的证据标准）

1. 黄金测试：手算一段含"跌破入场→回归离场"完整回合的合成序列（注释附手算）。
2. 演示A `configs/meanrev_10.toml`：真实 10 标的 vs equal_weight_hold,含 [significance]。
3. 演示B walk-forward：网格 ≥6 组（lookback∈{10,20,40} × entry_z∈{-1.5,-2.0,-2.5} 选 6~9 组),
   train=504/test=126/warmup 按需,报告 OOS/过拟合缺口/参数稳定性/显著性（校正后 p 值）。
4. **相关性报告**：MeanReversion 与 CsMomentum（momentum_10 配置）的日收益相关系数
   （全样本,一个数字即可）——组合分散化的第一手证据。
5. 结论诚实呈现:显著就是显著,不显著就是不显著——参照 M7 的报告风格。

## 4. 工程红线（照旧全套）

确定性、零回归、校验+schema+常量绑定、clippy、README 策略清单更新、验证附数字。

## 5. 明确不做

做空侧（A股约束）、配对交易、日内。
