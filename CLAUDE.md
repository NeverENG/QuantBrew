# QuantBrew — 给接手的 Claude/Agent 看的入口文档

QuantBrew 是一个用 Rust 写的 A 股量化回测内核（确定性、可复现）。实盘执行走独立的
qb-exec 执行层（SPEC-M33，2026-08-25 用户裁决修订原"无实盘下单"边界）——回测内核
本身仍零实盘副作用，墙钟/网络仅允许存在于 qb-exec。
这份文件是给**下一个接手的 Agent 会话**看的定向文档：项目是什么、边界在哪里、
怎么跑、怎么改。详细的功能契约在 `docs/SPEC-*.md`，这里不重复，只给地图。

## 项目定位（跟用户对齐过的说法）

这不是一个自动下单系统。它是"验证策略想法"的工具：设想中的完整工作流是
`Agent 做市场分析 → 生成策略 → 喂进这个 Rust 内核回测验证 → 如果历史上真的有效，
才收进策略库`。当前阶段的重心是**维护好这个 Rust 回测内核本身**（数据正确性、
撮合规则、样本外验证方法论），策略生成和实盘执行都还不在范围内、也没有计划自动化
下单。

## 硬性边界（绝对不要违反）

- **只能改 `crates/` 和 `configs/`**。`docs/`（契约文档）、`data/`（行情数据）、
  `scripts/`、`vendor/`（一个无关的 barter-rs workspace，跟本项目无关，
  `Cargo.toml` 里已 `exclude`）一律不碰。
- **依赖白名单**：chrono, serde, serde_json, toml, csv, thiserror, anyhow, clap。
  加新依赖之前先确认真的必要、且在白名单内或已获得契约方（coordinator）批准。
- **确定性是最高优先级**：内核代码里禁止用 `HashMap`（用 `BTreeMap`）、禁止碰系统
  时钟/随机数（`chrono` 特意关掉了 `clock` feature，构造时间只能从数据/配置来）。
  两次跑同一份配置，`report.json` 必须逐字节相同。这个约束比"看起来更方便"的写法
  优先级更高，改代码前先想一下会不会破坏这一条。

## 架构纪律：零胶水代码（用户指令，2026-08-18 起长期生效）

胶水代码 = 为了让两块不匹配的东西凑合工作而写的桥接/变通。**发现不匹配时，
改抽象或改契约，不写桥**。具体禁令（每条都有本仓库的真实反例，引以为戒）：

1. **禁止字符串匹配承载语义**：如"用 `Rejection.reason` 是否含'停牌'二字来统计
   停牌拒单数"——语义必须走枚举/类型。改措辞就悄悄破坏统计的代码是胶水。
2. **禁止布尔参数扩散**：如 `run_backtest(..., is_benchmark: bool)`——角色用枚举
   （`Role::Strategy | Benchmark`）表达，未来第三种角色出现时不至于变成两个 bool。
3. **禁止依赖偶然实现细节**：如"参数指纹依赖 serde 字段声明顺序"——重排字段就
   变指纹。依赖的东西必须是显式契约（如规范化序列化）。
4. **需要绕过现有抽象才能实现的功能 = 抽象错了**：先在回报里提出契约修订建议，
   经协调者裁决后改抽象，再实现功能。绕过一次，后人绕过十次。
5. 发现存量胶水点：不顺手乱改（可能破坏零回归），记入 `DEVELOPMENT.md`
   "胶水清除清单"，由协调者排期集中清除（有专门的架构巡检里程碑）。

## 怎么跑

```bash
# 建/测/查（CI 四关：fmt/build/test/clippy——fmt 是 CI 第一关，本地漏跑必挂 CI）
cargo fmt --all -- --check
cargo build --workspace
cargo test --workspace
# 本机 cargo 是 homebrew 装的，跟 rustup 的 cargo-clippy 版本对不上，
# clippy 要用 homebrew 那份，否则会报 "incompatible rustc version"：
/opt/homebrew/bin/cargo-clippy --workspace --all-targets -- -D warnings

# 单次回测
cargo run -p qb-cli -- run configs/sma_510300.toml
cargo run -p qb-cli -- run configs/momentum_10.toml --library ./library_dir

# walk-forward 样本外验证
cargo run -p qb-cli -- walkforward configs/momentum_10_walkforward.toml --out wf.json

# 配置 JSON Schema（给 Agent 自动生成配置用）
cargo run -p qb-cli -- schema
```

## 代码地图

```
crates/
  qb-core        领域类型：Bar（含 adj_close 直存后复权价，不是乘法因子）、
                 Symbol、Side、Order、Fill、Position、Portfolio、
                 ConfigError（结构化校验错误，字段名/非法值/合法范围）。
  qb-data        CSV 加载、质检（sanity check）、CorporateEvent
                 （{symbol}_events.csv，跟 _daily.csv 同目录、按命名约定配对）、
                 MarketData（多标的按日期合并、按日期区间切片）。
  qb-engine      同步事件循环撮合内核：T+1（sellable 字段）、涨跌停±9.9%
                 （用当日开盘价 vs 前收）、100股整手、A股成本模型（佣金+底价、
                 印花税仅卖出收）、公司行动（分红/拆股，盘前用"开盘前持仓"处理）、
                 停牌（当日无bar→拒单，"停牌"关键字）、可选 trade_start_date
                 预热期机制（SPEC-M4 §5：预热期内策略正常跑但引擎丢弃信号）。
  qb-strategies  BuyAndHold/SmaCross/CsMomentum(动量轮动,按Symbol字典序打破平局)/
                 EqualWeightHold(N=配置的标的数,不是当日有bar的标的数)。
                 每个策略自带参数校验（返回 qb_core::ConfigError，不 panic）。
  qb-report      Metrics（含 num_rebalances/avg_holdings/turnover/halt_rejections）、
                 report 渲染。
  qb-testkit     手算黄金测试用的合成数据构造工具（write_bars_csv 等）。
  qb-cli         `quantbrew` 二进制：run / check / schema / library / walkforward
                 子命令。backtest.rs 里的 run_backtest() 是"单次回测装配"的唯一
                 入口，run 和 walkforward 都调它——不要复制这段逻辑。
```

## 当前状态（截至 2026-08-17 交接）

- M1（调度内核）、M2（复权+公司行动）、M3（策略库+配置校验+CsMomentum+
  EqualWeightHold+停牌语义）、M4（walk-forward 样本外验证 + §5 预热期修订）
  均已按 `docs/SPEC-*.md` 实现完成。
- `cargo build/test --workspace` 全绿，`cargo clippy --workspace --all-targets`
  零警告。
- 真实 10 标的 demo 曾经暴露过"对照A（基准）被强制预热误伤、全程 0% 收益"的问题；
  同类问题在"网格候选"场景下也存在过。两者都已解决：coordinator 裁决"预热只施加
  给需要历史的策略"——网格候选/基准/对照B 用完全相同的逐候选门控规则
  （`validate::required_history(cfg) > 0` 才套预热，否则跳过），不禁止一次性策略
  进网格。实现在 `crates/qb-cli/src/walkforward.rs` 的 `slice_for_candidate`，
  测试 `grid_mixing_one_shot_and_periodic_strategies_both_trade_in_same_window`
  （`crates/qb-cli/tests/walkforward.rs`）验证一次性策略和周期性策略同网格内都能
  真实交易（断言落在训练段选参路径；测试段路径调用的是同一个 `slice_for_candidate`，
  结构相同，未单独断言）。M4 §5 相关的问题目前已全部结清。

## 更多细节

- `DEVELOPMENT.md`（本次交接写的开发说明/路线图讨论，仅供参考，不是契约）。
- `docs/SPEC-M1~M4-*.md`：唯一的功能契约来源，改代码前先看这些文件里的条款，
  不要凭空推测。
