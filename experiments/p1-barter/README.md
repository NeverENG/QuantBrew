# P1 实验：Barter-rs SMA 交叉回测

实验记录与结论见 `docs/P1-实验记录-barter.md`。

本目录保存 P1 阶段我们自己编写的文件（vendor/ 不入库）：

- `quantbrew_sma_cross.rs` — SMA 交叉策略 + 参数扫描回测示例（含绕过 Barter
  回测丢成交缺陷的 `YieldingMarketData`）
- `quantbrew_backtest_config.json` — 模拟交易所配置（0 延迟、0.1% 费率）

## 复现

```bash
git clone --depth 1 https://github.com/barter-rs/barter-rs.git vendor/barter-rs  # v0.12.5
cp quantbrew_sma_cross.rs vendor/barter-rs/barter/examples/
cp quantbrew_backtest_config.json vendor/barter-rs/barter/examples/config/
cd vendor/barter-rs && cargo run --release --example quantbrew_sma_cross
```
