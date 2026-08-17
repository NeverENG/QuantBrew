# QuantBrew 开发交接文档（2026-08-17 18:40 交接）

这是给下一个接手的人（无论是人还是 Agent 会话）看的说明，不是契约文档
（契约只有 `docs/SPEC-*.md`）。目的：讲清楚现在做到哪了、怎么用、下一步大概
要做什么、有哪些留着没定夺的问题。

## 一、现在做到哪了

按 `docs/SPEC-*.md` 的顺序，M1~M4 全部实现完成，`cargo build/test --workspace`
全绿，`cargo clippy --workspace --all-targets -- -D warnings` 零警告。

- **M1 调度内核**：同步事件循环、T+1、涨跌停±9.9%、100股整手、A股成本模型
  （佣金+底价，印花税仅卖出收）、BuyAndHold/SmaCross、qb-report 指标、
  `quantbrew run`/`check`。
- **M2 复权+公司行动**：`Bar` 直存 `adj_close`（后复权收盘价，不是乘法因子——
  腾讯的复权口径是仿射的 `adj=α×raw+β`，单一因子表达不了）；分红/拆股独立存在
  `{symbol}_events.csv`，引擎在"开盘前持仓"基础上处理。
- **M3 策略库 + 配置校验 + 横截面动量**：
  - `quantbrew run --library <dir>` 追加 `index.jsonl` + 存 report.json；
    `quantbrew library <dir>` 出对比表（含标的列，避免同参数不同标的的行看起来
    一样）。
  - 全部策略参数在加载期校验，返回结构化 `qb_core::ConfigError{field,value,
    expected}`，不 panic；`quantbrew schema` 输出手写 JSON Schema，跟校验常量
    绑定测试过。
  - `CsMomentum{lookback,top_k,rebalance_days,weight}`：按动量分排名，
    Symbol 字典序打破平局（确定性）；`EqualWeightHold{weight}`：N=配置的标的数
    （编译期已知的常量，不是"今天有几个标的有 bar"）。
  - 停牌语义：当日无 bar 的标的，订单在引擎层直接拒绝（"停牌"关键字），公司行动
    照常处理，权益曲线按最后已知价格兜底。
  - 真实 10 标的池：510300/600519/510500/600036/601318/601988/000858/000001/
    002594/600276，demo 配置 `configs/momentum_10.toml`。
- **M4 walk-forward 样本外验证**：
  - 引擎零改动（第一版）——`quantbrew walkforward` 是 qb-cli 里纯编排层，复用
    `backtest::run_backtest`（跟 `quantbrew run` 共用同一条装配路径，
    不允许另抄一份）。
  - 锚定滚动窗口：窗 i 训练=`[i×test_days, +train_days)`，测试紧随其后；
    训练段选参、测试段验证；OOS 曲线用**逐日收益率复利拼接**（不是权益直连）；
    过拟合缺口 = OOS − 对照B（全样本挑最优参数，同一堆测试窗口重放）；
    参数稳定性（各窗选中频次）。
  - **§5 预热期修订**：真实 demo 第一版暴露了"冷启动"缺陷——独立回测的窗口太短，
    `lookback=250` 的候选在 126 天测试窗里永远凑不够历史，12/19 窗测试段
    直接 0% 收益/Sharpe N/A，过拟合缺口被严重扭曲。契约方认定这是契约本身的
    方法论缺陷、授权了一个引擎最小改动：`Engine::with_trade_start_date`——
    这个日期之前的 bar 正常喂策略/算子（指标照常积累），但引擎丢弃这期间产生的
    信号、权益曲线也只从这天开始记录。配置新增 `[walkforward].warmup_days`
    （校验 ≥ 网格最大 lookback+5，报错信息直接给建议值）。修复后重跑同一份
    9 组网格 demo，**12/19 窗口的 0%/N/A 假象完全消失**，`lookback=250` 的候选
    现在能在测试窗里真实交易（详见下面第三节的新旧对比）。

## 二、怎么用（速查）

```bash
cargo test --workspace                                     # 全量测试
/opt/homebrew/bin/cargo-clippy --workspace --all-targets -- -D warnings   # lint
cargo run -p qb-cli -- run configs/sma_510300.toml          # 单次回测
cargo run -p qb-cli -- run configs/momentum_10.toml --library ./lib_dir
cargo run -p qb-cli -- library ./lib_dir                    # 策略库对比表
cargo run -p qb-cli -- walkforward configs/momentum_10_walkforward.toml --out wf.json
cargo run -p qb-cli -- schema                               # 配置 JSON Schema
```

配置文件长什么样直接看 `configs/*.toml`（4 份现成例子，含普通回测和
walk-forward 两种）；每个字段的合法范围都能从 `quantbrew schema` 的输出里查到。

## 三、M4 §5 预热期修订：新旧对比（这次修订的验收核心）

同一份 9 组网格（`lookback∈{60,120,250} × top_k∈{2,3,5}`，`rebalance_days=20，
weight=0.95`），同一份 10 标的真实数据，`train_days=504, test_days=126`，
`metric=sharpe`。

| | 修订前（冷启动，无预热） | 修订后（`warmup_days=255`，含下面第四节的对照A修正） |
|---|---|---|
| 窗口数 | 19 | 17（预热期顺延首窗锚点，窗口数减少属预期行为，报告头行已注明） |
| 测试段 0%/N/A 的窗口数 | 12/19（全部是选中 lookback=250 时） | **0/17** |
| OOS 总收益率 | -5.20% | **140.29%** |
| OOS Sharpe | -0.0107 | 0.6305 |
| 对照A（基准 equal_weight_hold）总收益率 | 与 OOS 同一批冷启动扭曲，数字不可信 | 115.70%（年化9.84%，Sharpe 0.6154） |
| 对照B（grid[6] lookback=250,top_k=2）总收益率 | 0.00%（全程未真实交易） | 259.88% |
| 过拟合缺口（总收益率） | -5.20%（数字本身没有意义，因为两边都被冷启动拖到 0） | **-119.60%**（OOS/对照B 两边现在都是真实交易出来的数字，缺口本身是可信的） |
| lookback=250 被选中次数 | 有选中但测试段必然 0% | 10/17 窗（58.8%），且都有真实非零收益 |

**结论**：预热期修复之后，`lookback=250` 的候选终于能在测试窗内真实产生交易，
过拟合缺口（-119.60%总收益率，Sharpe缺口-0.1296）是第一个"各方都是真实交易数字"
的、方法论上可信的结果——年化口径看更直观：OOS 年化 11.30% vs 对照B 年化 16.92%
（差 5.6 个百分点），也就是说"事后用全历史挑出来的最优参数"（grid[6]）比
"诚实滚动选参"账面上更亮眼，这中间的差距正是"挑参数"这件事本身带来的、
walk-forward 试图诚实复现却复现不出来的那部分——这正是"过拟合缺口"这个指标
设计出来要暴露的东西。（注：总收益率是 8.5 年复利后的数字，两边总收益率的差值
不能线性拆解成"多少个百分点是作弊换来的"，年化口径的 5.6pp 差距是更站得住脚的
表述。）

## 四、已知问题 / 待决策（诚实记录，不是我擅自改的）

1. **对照A（基准）曾经被强制预热"误伤"，已在本次修订内修复，不是需要契约方
   定夺的问题**：`walkforward.rs` 里对照A（`[benchmark]`，这次真实数据 demo 配的是
   `equal_weight_hold`）第一版实现无条件对基准也套用了跟对照B一样的"预热切片 +
   trade_start_date"待遇。但 `equal_weight_hold`/`buy_and_hold` 这类策略只在
   第一次被调用时发一次信号、此后永不再发，且它们本身不需要任何历史累积
   （`validate::required_history() == 0`）——预热期对它们没有任何好处（没有指标
   要热身），反而会让它们唯一的一次信号必然落在预热期内被引擎丢弃、之后永远哑掉。
   真实 demo 第一次跑出来时，"对照A(基准同期)"那一行在全部 17 个窗口都是精确的
   0.00%/N/A，就是这个原因。
   **修复**（`crates/qb-cli/src/walkforward.rs`，编排层内部，不涉及引擎/策略改动、
   不需要契约方定夺）：基准是否套用预热切片，改成看
   `validate::required_history(&cfg.benchmark) > 0`——需要历史的基准（比如换成
   `sma_cross`）照样享受预热；不需要历史的基准（`buy_and_hold`/
   `equal_weight_hold`）直接用测试段"实盘"切片、`trade_start_date=None`，
   跳过预热。修复后对照A显示 115.70%/9.84%/0.6154/-31.55%（真实数字，不再是
   人为拖出来的 0），已验证 `cargo test --workspace` 全绿、clippy 零警告、
   两次运行 byte-identical。

2. **网格候选同样的问题，coordinator 已裁决并落地，不再是待决问题**：
   一次性发信号策略（`buy_and_hold`/`equal_weight_hold`）如果被直接放进
   `[[walkforward.grid]]` 参与训练段选参，会有跟"基准"一样的问题——如果无条件
   套预热，它们唯一的信号必然落在预热期内被丢弃，训练段打分永远是"空仓"的分数，
   永远选不中。
   **裁决**：网格候选、基准、对照B 用**完全相同**的处理——不禁止一次性策略进
   网格，而是每个候选各自按 `validate::required_history` 逐个门控预热，语义统一
   为一句话："预热只施加给需要历史的策略"（见 `crates/qb-cli/src/
   walkforward.rs` 的模块顶部注释和 `slice_for_candidate` 函数）。需要历史的
   候选（如 `cs_momentum`/`sma_cross`）正常预热；不需要历史的候选（如
   `buy_and_hold`/`equal_weight_hold`）跳过预热，直接从窗口"实盘"区间第一天开始
   交易，信号不丢弃。
   **验证**：新增测试
   `grid_mixing_one_shot_and_periodic_strategies_both_trade_in_same_window`
   （`crates/qb-cli/tests/walkforward.rs`）——网格里同时放 `cs_momentum` 和
   `buy_and_hold`，断言两者在同一训练窗内都产生了真实（非零、符号正确）交易，
   而不是 `buy_and_hold` 被预热吞掉信号后精确的 0.0。断言落在训练段选参路径
   （`train_metric_matrix`）——这份 demo 里 `buy_and_hold(0.5)` 的仓位严格被
   `cs_momentum(0.9)`/`cs_momentum(0.1)` 两端压制，从未真正赢得一个窗口，所以
   "一次性策略赢得测试段、走到测试段回测"这条路径没有被单独断言覆盖；不过测试段
   调用的是同一个 `slice_for_candidate` 函数、同一段代码路径，结构上跟训练段完全
   一致，不是另一套逻辑。`cargo test --workspace`
   全绿（新增这 1 个测试后共 142 项断言），clippy 零警告。真实 10 标的 demo 的
   网格本身全部是 `cs_momentum`（`required_history>0`），套用统一裁决后数字跟
   裁决前逐字节相同——这条裁决对当前 demo 是无操作的、纯粹是为将来往网格里加
   一次性策略候选铺路。

3. **性能**：9 组网格 × 17 窗 × 10 标的的真实 demo 在本机几秒内跑完，远低于
   SPEC 要求的"1分钟"上限，没有性能问题。

## 五、下一步大概要做什么（讨论性质，非契约，仅供参考）

跟用户讨论过的整体思路：这套内核目前的定位是"验证策略想法的工具"，不接实盘、
不自动下单。设想的完整工作流是 `Agent 市场分析 → 生成策略 → 喂进本内核回测
验证 → 历史上真的有效才收进策略库`，目前的重心仍然是维护好 Rust 回测内核本身
（数据正确性、撮合规则、样本外验证方法论），策略生成和实盘执行都不在当前范围。

内核本身层面，个人认为除了上面第四节的"一次性策略 vs 预热期"这个具体问题需要
契约方定夺之外，没有观察到需要"大优化"的架构性缺陷——M1~M4 的确定性、成本模型、
公司行动、停牌语义、样本外验证都已经过手算黄金测试验证。如果要继续往前走，
下一步大概率是策略库本身的丰富度（更多策略家族、更多参数维度）而不是内核架构的
推倒重来，但这个判断应该由契约方通过新的 `SPEC-M5-*.md` 来定，不应该由实现方
自行决定范围。
