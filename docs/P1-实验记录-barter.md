# P1 实验记录：Barter-rs 跑通端到端回测

- 日期：2026-08-17
- 状态：✅ 已跑通（信号 → 订单 → 成交 → 持仓 → 平仓 → 带成本 PnL 全链路）
- 代码：`vendor/barter-rs/barter/examples/quantbrew_sma_cross.rs`
- 配置：`vendor/barter-rs/barter/examples/config/quantbrew_backtest_config.json`
- 复现：`cd vendor/barter-rs && cargo run --release --example quantbrew_sma_cross`

## 1. 做了什么

- 克隆 Barter-rs（v0.12.5），使用其自带的币安真实行情（BTC/ETH/SOL 的 L1+逐笔，
  2025-03-25，约 3 分钟、5 万事件）。
- 发现官方 `DefaultStrategy` 是不下单的空策略，遂自写 **长仓 SMA 交叉策略**：
  品种状态维护滚动价格缓冲（O(1) 增量更新），快线在慢线上方且无持仓即买入
  （名义额 500 USDT），跌破且持多仓即平仓；带在途订单防重。
- 以 3 组参数（快/慢窗口 100/400、200/800、400/1600）**并发参数扫描**，
  3 个回测总耗时约 266ms，输出各自完整绩效报告。

### 结果（0.1% 费率）
横盘行情下均线策略被手续费磨损，每品种每参数组 PnL 约 -1 ~ -6 USDT，符合预期
（"震荡市趋势策略亏成本"教科书行为）。窗口越短交易越频繁、费损越大，参数敏感性可见。

## 2. 发现的 Barter 设计缺陷（本次最有价值产出）

### 缺陷A（架构级）：行情重放与执行模拟之间没有虚拟时间同步
- 模拟交易所跑在**独立 tokio 任务 + 真实时钟**上（`tokio::time::sleep(latency_ms)`），
  而回测用 `HistoricalClock` 把历史行情以内存速度瞬间灌完。
- `shutdown_after_backtest` 流程：行情流转发完 → 立即发 Shutdown → **abort 账户回报转发任务**。
  结果：只要策略真的下单，成交回报必然排在 Shutdown 之后，**全部丢失**——
  余额、持仓、PnL 永远为零。
- 把 latency 配成 0 也没用：内存行情流一口气灌满引擎队列，回报仍插不进来。
- **上游从未暴露此问题**，因为官方示例、bench 全部使用不下单的 `DefaultStrategy`。
- 我们的绕过方案：自实现 `BacktestMarketData`（`YieldingMarketData`），每转发一个
  事件 `tokio::task::yield_now()`，让执行任务得以在流中插入回报。能跑但仍非确定性
  （回报插入位置取决于调度时机）。

### 缺陷B：费率语义歧义
- 配置字段名 `fees_percent`、默认值 0.05，实现却按小数直乘（0.05 = **5%**）。
  默认配置下每 500 名义额收 25 手续费，来回一趟亏 50。改为 0.001（0.1%）后合理。

### 缺陷C：模拟交易所卖出方向扣错资产
- `MockExchange::open_order` 的 Sell 分支检查并扣减的是 **quote** 余额而非 base 余额
  （barter-execution `exchange/mock/mod.rs` Side::Sell 分支）。数值小时不炸，但账务是错的。

### 缺陷D：市价单成交假设过于乐观
- 市价单按**请求时的价格**全额成交，无滑点、无部分成交概念（撮合即请求价）。

## 3. 对 QuantBrew 内核设计的印证与修订输入

| 发现 | 对应我们 PRD 的设计 | 结论 |
|---|---|---|
| 缺陷A 成交回报丢失 | FR2.1 撮合在同一事件循环内**同步**完成，单事件事务性 | ✅ 设计被证实必要；异步任务式撮合在虚拟时钟下是根本性错误 |
| 缺陷A 非确定性调度 | G5 可复现（同输入逐位同输出） | ✅ 撮合必须与事件流同步才可能可复现 |
| 缺陷B 费率歧义 | G2 成本显式建模 + 报告分项展示成本侵蚀 | ✅ 另新增教训：费率字段必须带明确单位语义（bps），禁止裸小数 |
| 缺陷C 账务错误 | NFR 账务黄金测试（手工可验算样例） | ✅ 买/卖两个方向的资产借贷各自要有黄金测试 |
| 缺陷D 乐观成交 | §4.3 T+1 bar 开盘成交 + 滑点模型 | ✅ 保持 |
| 空策略示例掩盖缺陷 | qb-testkit 从 M0 存在 | ✅ 新增教训：测试策略必须真实下单，"空策略跑通"不算跑通 |

### 值得借鉴的 Barter 设计
- `AlgoStrategy::generate_algo_orders(&self, state)`：策略无状态化（累积状态放品种数据，
  策略只读）——干净，且天然支持同一状态跑参数扫描。
- `BacktestArgsConstant`（共享只读）/ `BacktestArgsDynamic`（每回测独立）的拆分，
  并发参数扫描的正确形状。
- crate 边界（barter / -data / -execution / -instrument / -integration）与我们 workspace 划分一致。

## 4. 遗留 / 下一步（P2 输入）

- 数据仅 3 分钟高频行情：只能验证机器，不足以评估任何策略。P2 需接入长周期真实数据源。
- Barter 无 K线（bar）原生概念，回测直接吃 tick/L1 流；我们内核按 PRD 仍以 bar 为首期粒度。
- walk-forward / 样本外验证需要长数据，列入 P2。
- 若继续在 Barter 上做 P2 模拟盘，需评估是否给上游提 issue（缺陷A/C 值得报告）。
