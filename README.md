# QuantBrew

一个用 Rust 写的 A 股量化回测内核：**确定性、可复现、不下真实订单**。给你一份历史行情
和一份策略参数配置，跑出一份"策略 vs 基准"的对比报告，帮你判断一个交易想法在历史上
是否真的有效——不是自动交易系统，不接券商，不下单。

QuantBrew 是 **ChronoBrew**（辰酿）组织下的确定性计算内核：数据侦察交给姊妹项目
ChronoScout（原 QuantScout），数据/记忆平面交给 KairosFlux（原 BanDB，时态数据流引擎），
QuantBrew 只做一件事——把一个交易想法在历史上是否有效这件事验证得足够诚实。三件套的
整体架构、数据流与自进化闭环愿景见 [`docs/架构总览-ChronoBrew.md`](docs/架构总览-ChronoBrew.md)。

> 命令示例本文档里仍是现状命令 `quantbrew` / `cargo run -p qb-cli`——组织改名清单里
> `qb-cli` 未来会迁移为 `brew-cli`（命令 `qb`），这是代码层的 Tier 2 工作，尚未执行，
> 本文档里所有可运行命令都是今天能直接跑通的真实命令。

## 为什么不是又一个回测框架

开源生态里不缺回测引擎（backtrader、vn.py、Qlib、NautilusTrader……），缺的是
**A 股规则内核 + PIT 纪律 + 反过拟合证据体系 + 可重放审计**四者合一——这个组合当前
是空的（详见文末"跟市面框架的关系"）。QuantBrew 的差异化不是形容词，是下面这张表：
每一行的"结果"背后都跟着这份记录本来就写着的"诚实边界"，不是选择性地只印好看的
那一半。

| 维度 | 结果（真实实测数字） | 诚实边界（同一份记录里的另一半） |
|---|---|---|
| 逐字节确定性 | 同一份配置两次运行，`report.json` 逐字节相同；账务守恒 property 测试覆盖 20 个随机种子核对 cash≥0/T+1 从不超卖 | 确定性是工程纪律，能保证"这次跑出的数字没被随机数污染"，不能证明策略本身有效——有效性要看下面每一行 |
| walk-forward 过拟合缺口 | `momentum_10` demo 加 20 日 `embargo_days` 隔离带后，OOS 总收益 130.17% vs 对照B（全样本挑最优参数）133.88%，缺口从 -33.41% 收窄到 -3.70% | "缺口收窄"不能直接读成"训练/测试边界渗漏被堵住了"——不挑参数的对照A（基准）同期收益也从 115.89% 掉到 86.32%，说明两次评估的实际日期区间本身变了，这个因果结论已经在开发记录里被明确撤回，只能说"embargo 按设计生效了，OOS 表现按预期方向变化" |
| 因子证据关（M31 实验台首个过关因子） | amihud_illiq(20) 换成 510300 单标的干净基准复测：P(超额>0) 81.5%，年化超额 +8.84%（OOS 年化 11.19% vs 基准 3.30%，Sharpe 0.54 vs 0.26） | reality_check p=0.17 仍不显著；跨因子族系的 Bonferroni 校正后 ≈0.7；下一关"组合关"的组合对象还未定，**没有进入任何生产/模拟盘配置** |
| 全天候候选三号（M29：股/债/金三腿场内 ETF） | 2015 年至今（约 11 年，三腿数据完整重叠区间）最大回撤 12.82% vs 纯持股 510300 的 44.86%，Sharpe 0.78 vs 0.28，walk-forward OOS 回撤 9.7% vs 42.4% | 收益超额统计不显著（P=48.6%，置信区间含 0）——卖点是"回撤小、活得久"不是"赚得多"；收益优势本质是金牛期黄金腿贡献（体制依赖，金价转熊不成立）；契约本要求四腿，商品期货 ETF 因数据源（腾讯接口）系统性缺复权数据，如实只跑了三腿；25% 现金留存未计息，是收益的下界 |
| 全市场因子扩展的反例（系统自我纠错的真实记录） | 候选一号动量锚点参数在 10 只手挑蓝筹池上 OOS 年化超额 +3.51%/P=75.5%；换成 109 只全市场池后变成 **-19.00%/P=6.0%**（OOS 总收益 -76.83%） | 不是"变弱"是"反号"，跟 A 股文献"散户主导市场动量弱、反转强"一致——"动量策略扩展到全市场"这条路线已被正式判定死亡；这也是当前系统最大已知效度威胁（10 标的手挑池的幸存者偏差）的直接证据，解法（时点宇宙）还在路线图上，尚未实现 |
| 隔夜执行差量化（要不要改尾盘成交） | 446 笔真实成交实测（`momentum_10` 全历史 11.6 年）：T+1 开盘执行反而历史占优约 -38.8bp/年 | 差异统计不显著（\|t\|<1，单笔波动远大于均值）——裁决"不建尾盘执行模式"，理由是**证据不足以支撑改动**，不是"证明了开盘执行更优" |

*(以上数字均逐条核对自 `DEVELOPMENT.md` §6.12/6.20/6.21 与相应 git 提交记录，
非事后转述；对应的原始跑批产物、单测、协调者复核记录均在仓库历史里可查。)*

### 已实现的验证纪律（不是形容词，是可以跑的命令）

- **责任链风控**：集中度钳制 → 波动率目标 → 回撤熔断三环，按顺序处理、可独立开关。
- **实验台 + 全局多重比较总账**（M31，已实现）：`quantbrew experiment` 是人类假设和
  未来研究员 Agent 共用的同一个入口——假设指纹（规格+数据集哈希）命中注册表
  （`experiments/registry.jsonl`，append-only）直接返回归档判决，不重跑，防止"换个
  措辞重新跑一次碰运气"；每份判决同时给出 `p_raw`（当次检验的原始 p 值）和
  `p_global`（对全部历史检验次数做 Bonferroni 校正），报告里强制写明"这是系统第 N
  次检验"——让"碰巧显著"的代价随检验历史累计可见，不是一次性、可以被遗忘的显著性。
- **"五关验证"**：团队内部对完整候选评估流程的称呼——信任层级是"不信 AI 的话 → 也不信
  策略历史成绩 → 只信验证程序判决"，具体判据分散在各 `SPEC-M*.md` 与 `DEVELOPMENT.md`
  的阶段记录里，本文档不重新编号定义，只引用这个术语。
- **时点宇宙**（路线图，未实现）：当前候选池是手挑的 10~109 只标的，上面表格第 5 行
  已经证明这是最大的已知效度威胁；解法是让标的池本身随历史时点变化（包含真实退市过的
  股票），调研已完成、尚未排期实现。

## 能做什么 / 不做什么

**能做**：T+1、涨跌停、整手、A股成本模型（佣金+印花税+可选冲击滑点）、分红送转、多个
独立策略家族——截面动量/反转/低波动/z-score 因子组合选股、均值回归择时（每票独立状态
机）、固定权重再平衡（全天候式多资产配置）——可选的风控叠加层（集中度钳制/波动率目标/
回撤熔断）、walk-forward 样本外验证（防止"挑历史最优参数"式过拟合）+ 显著性检验（循环
块自助法 + 多重检验校正）、策略库存档对比、实验台（假设指纹注册表 + 全局多重比较总账）、
A股模拟盘（每日收盘后重跑+台账对账，不接行情推送）。

**不做**：不生成策略逻辑（因子怎么算是内核里审过的代码，你只组合配置）、不做实盘下单、
不做盘中实时/分钟级行情（模拟盘是"每日收盘后重跑一次"，不是流式）、不做 Web/GUI。
策略生成和实盘执行不在范围内。

## 安装

需要 Rust（`edition = "2024"`，建议用 `rustup` 装最新 stable）。

```bash
git clone <this-repo>
cd QuantBrew
cargo build --workspace
cargo test --workspace   # 应该全绿
```

## 5 分钟快速开始

四步：质检数据 → 跑一次回测 → 看策略库对比 → 样本外验证。每一步都可以直接复制运行
（用仓库自带的 `data/ashare/` 和 `configs/`，不需要自己准备数据）。

### 1. 质检一份行情数据

```bash
cargo run -p qb-cli -- check data/ashare/510300_daily.csv
```

```
OK: 2823 行行情通过质检: data/ashare/510300_daily.csv
OK: 12 行公司行为事件通过质检（含 daily↔events 交叉检查）: data/ashare/510300_events.csv
```

### 2. 跑一次回测

```bash
cargo run -p qb-cli -- run configs/momentum_10.toml --out report.json
```

```
指标                         strategy(cs_momentum)  benchmark(equal_weight_hold)
------------------------------------------------------------------------------
总收益率                                     348.13%                       257.92%
年化收益率                                     14.33%                        12.06%
Sharpe                                     0.725                         0.618
Sortino                                    1.076                         0.886
最大回撤                                      45.19%                        45.18%
Alpha(年化)                                  5.44%                           N/A
Beta                                       0.740                           N/A
...
结论：strategy(cs_momentum) 相对 benchmark(equal_weight_hold) 的年化超额收益为 +2.27%

报告已写入: report.json
```

`report.json` 是完整的机读报告（含逐日权益曲线、逐笔成交、月度收益表等，终端只打印
摘要）。两次跑同一份配置，`report.json` 逐字节相同——这是内核的确定性保证，不是巧合。

**这份 demo 的池子是 10 只手挑蓝筹**：上面差异化表格第 5 行已经证明，同一套参数换到
109 只全市场池会反号变负——这份 348.13% 是"在这个特定 10 标的池子上"的真实数字，
不代表"这个策略在全市场有效"，读这份数字时请带着这个边界。

### 3. 把这次运行记进策略库、看历史对比表

```bash
cargo run -p qb-cli -- run configs/momentum_10.toml --library ./my_library
cargo run -p qb-cli -- library ./my_library
```

```
策略           标的                  参数摘要                                             总收益     Sharpe  最大回撤   ...
cs_momentum  000001,...,601988   lookback=120,top_k=3,rebalance_days=20,weight=0.95  348.13%  0.725   45.19%  ...
```

多跑几次不同参数/不同标的，`quantbrew library` 会把所有历史运行摆在同一张表里对比。

### 4. Walk-forward 样本外验证（判断参数是不是"挑出来的巧合"）

```bash
cargo run -p qb-cli -- walkforward configs/momentum_10_walkforward.toml
```

```
walk-forward: train_days=504 test_days=126 warmup_days=255 embargo_days=20 metric=sharpe windows=17
（M19：每窗训练段结束与测试段开始之间已空出 embargo_days=20 个交易日的隔离带，窗口数
因此比不设隔离带时更少，属预期行为——OOS 表现也可能因为渗漏被堵住而变化，变差是
正常的，不是回归）

=== 每窗明细 ===
窗   训练段                    测试段                    选中参数                                                     训练metric  测试总收益  测试Sharpe
1   2016-01-19~2018-02-07  2018-03-15~2018-09-13  lookback=250,top_k=5,rebalance_days=20,weight=0.95  2.7581     -6.87%     -0.4903
...
★★★ 过拟合缺口（OOS − 对照B，本报告的核心结论） ★★★
  总收益率缺口：-3.70%
  Sharpe缺口  ：+0.0513
```

"过拟合缺口"是这份报告的灵魂：负值越大，说明"挑历史最优参数"的账面表现里，有多少是
拿未来数据作弊换来的。**读这组数字前请先看上面差异化表格第 2 行**——"缺口收窄"不能
直接归因于"渗漏被堵住"，这条边界这份文档已经写在前面了，不在这里重复整段推导。

### 5. A股模拟盘（Paper Trading）

架构：**每日重放**（stateless rerun）——不接流式行情，每个交易日收盘后，从固定起点
用全量数据完整重跑一次回测，再跟台账（`ledger.jsonl`）逐日对账、追加当日快照。零新增
引擎代码，确定性百分百继承自 `run`/`walkforward` 同一套装配路径。

```bash
cargo run -p qb-cli -- paper init  configs/paper_10.toml   # 建立模拟盘（校验配置+建台账目录）
cargo run -p qb-cli -- paper step  configs/paper_10.toml   # 每个交易日收盘后跑一次
cargo run -p qb-cli -- paper status configs/paper_10.toml  # 查看当前持仓/权益/台账摘要
```

`step` 每次调用只追加**一条**台账记录（今天），但会把台账里已有的每一条历史记录都跟
本次重跑重新核对一遍——数据没变就必须逐日一致，数据被上游改过（且指纹因此变化）才允许
`--rebase` 显式重建台账（旧台账保留为 `.bak`）。同一天重复 `step` 是幂等的，不会重复
记账。生产环境用 `scripts/paper_daily.sh <config>` 串联"数据更新 + paper step"，
配 `scripts/com.quantbrew.paper-daily.plist.template`（launchd，macOS）或 crontab
定时跑（脚本头部注释里有两种配置方法）。

**横截面完整性标注（M19）**：标的池里有标的当天在行情数据里查不到 bar（数据源滞后
到货/停牌/退市，原因不区分）时，`step`/`status` 的快照会多打印一行
"⚠ N 个标的数据未到（...），今日权益为暂估值"，同一信息也落进台账的
`provisional_symbols` 字段（供 `paper_notify.py` 日报推送读取）——暂估不是错，
不声明才是错（真实事故见 `docs/PROCESSING.md` D18）。`--rebase` 用当前数据重新
计算这个标注，数据补齐后暂估会自然清零。

### 6. 统计显著性检验

回答"这个超额收益/OOS 表现有多大把握不是运气"。整段可选（配置里加 `[significance]`——
两个字段 `bootstrap_samples`/`bootstrap_seed` 都有默认值 2000/42，不加时输出逐字节不变）：

```bash
cargo run -p qb-cli -- walkforward configs/momentum_10_walkforward.toml
```
```
=== 显著性检验（循环块自助法，B=2000，seed=42，块长=46，n=2047 天）===
年化超额收益（配对日差）：+3.36%   90% CI [-4.31%, +10.87%]   95% CI [-5.62%, +12.42%]
超额收益 Sharpe（信息比率）：0.259   90% CI [-0.335, 0.833]   95% CI [-0.445, 0.961]
P(超额>0) ≈ 77.3%（2000 次重采样中的经验概率）

★★★ 多重检验校正（White's Reality Check 简化实现） ★★★
10 组候选中均值最高的是 grid[6]（...），校正后 p=0.39（未校正 p=0.17）——90% 下也不显著。
```

`run` 报告策略 vs 基准"配对日超额收益"的置信区间（循环块自助法，块长 `⌈√n⌉`，保留
日收益自相关，不是朴素逐日重采样）；`walkforward` 额外对网格里每组候选做**多重检验
校正**（White's Reality Check 简化实现），并列显示"未校正 vs 校正后"两个 p 值——
网格越大，"挑出来的最优参数"越需要打折扣看待。注意两点容易混淆的地方：①这里的"最优
候选"是"各自完整 OOS 化后自己均值最高"，不等于 walk-forward 各窗口实际选中它（可能
选中比例是 0%，报告里会连同选中比例一起打印）；②这个 p 值跟同一份 `walkforward`
报告里上面那行 P(超额>0) 不是同一条序列/同一种算法算出来的，两者不可直接比较。

**p 值大不代表策略无效，代表证据不足**：这份检验回答的是"能不能拒绝'表现纯属巧合'这个
假设"，不是"证伪"策略本身——数据量有限、效应量不大都会让 p 值偏大，反之亦非"稳赚"保证。

### 7. 排名缓冲带（降换手，SPEC-M9-增量.md §1）

`cs_momentum`/`factor_combo` 可选 `rank_buffer`（默认 0=现行为）：已持仓标的跌出
`top_k` 后，只要名次仍在 `top_(top_k+rank_buffer)` 内就继续持有——离场线比入场线宽，
消除排名边界附近的高频进出。`momentum_10.toml`（lookback=120,top_k=3,rebalance_days=20）
在 buffer∈{0,1,2,3} 下的真实对比（`configs/momentum_10_rank_buffer.toml` 用的是
buffer=2 这一档）：

| buffer | 年化换手率 | 总费用 | 净收益(总) | Sharpe | P(超额>0) |
|---|---|---|---|---|---|
| 0 | 281.96% | 95,988 | 348.13% | 0.725 | 65.6% |
| 1 | 190.52% | 55,673 | 258.95% | 0.625 | 49.1% |
| 2 | 156.20% | 59,952 | 405.63% | 0.754 | 75.5% |
| 3 | 136.38% | 52,363 | 423.94% | 0.765 | 75.9% |

换手/费用随 buffer 增大单调下降；显著性不是单调的（buffer=1 反而比 buffer=0 更差），
但 buffer=2/3 相对 buffer=0 同时改善了净收益、Sharpe 与 P(超额>0)——"降换手"在这份
数据上确实是把显著性打上去的高杠杆，不是一句空话，但也不是"buffer 越大越好"这种
简单单调关系。`factor_combo`（`factor_10.toml`）同一套 buffer 扫描、以及
`momentum_10_walkforward.toml` 网格补一组 buffer 候选后的 OOS 变化，数字见协调者
交接记录，不在这里重复整张表。

### 8. 因子归因（SPEC-M9-增量.md §2）

`factor_combo` 每次再平衡自动记录每个入选标的的各因子 z 分与加权贡献
（`report.json` 的 `rebalance_attribution` 数组，其它策略恒为空、字段直接 skip，
零回归）。终端尾部摘要口径：对每次入选记录，先取各因子 `|加权 z 分|` 占该次总和的
比例，再对全部记录求算术平均——即"这个因子平均占了多大的选股决定权重"，不是
简单对原始贡献值取平均（那样正负号会抵消）。

### 9. 一键接入新标的（SPEC-M10-M11-增量.md M10）

```bash
cargo run -p qb-cli -- add-symbol 600941           # 一次可多只：600941 300750
cargo run -p qb-cli -- add-symbol 600941 --confirm-events   # 放行检出的公司行为事件
```

代码规范化：6 位数字自动推断市场前缀（6 开头→sh，0/3 开头→sz），也接受显式 `sh`/`sz`
前缀。底层调用既有 Python 数据管道 `scripts/process_m3_target.py`（子进程，只读——不在
Rust 里复刻抓取/事件提取算法），四项验证结果（数据质检/实时锚点/事件 sanity/独立重构
验证）原样透传到终端。**新事件闸门默认拦停**（同 `scripts/daily_update.py` 语义）：抓到
的历史里如果有公司行为事件，第一次运行会打印检出的事件表并回滚这次写入，需要人工核对
后加 `--confirm-events` 放行——初次接入时确认一次抽取到的分红/送转是否合理，比事后
错账更便宜。成功后会打印一份最小可跑的持仓管理配置片段（单票 + 均值回归择时 + 风控，
基准 = 该票买入持有），复制保存即可直接 `quantbrew run`。必须在仓库根目录下运行。

### 10. CLI 着色（SPEC-M11-增量.md §1）

`run` 报告表、`paper step`/`status` 快照在真终端（TTY）下会给盈亏/结论行上色，**A 股习惯
涨红跌绿**（不是国际通行的"涨绿跌红"，这里特意按 A 股市场惯例）。两种情况自动降级为
纯文本，逐字节不受影响：① 输出被重定向/管道（`> file`、`| less` 等，脚本消费的场景）；
② 设置了 `NO_COLOR` 环境变量（不看具体值，只看是否存在，同 https://no-color.org 约定）。
`walkforward`/`add-symbol` 这类多秒操作会在真终端下往 stderr 打印简洁进度行（"窗 i/N"/
"[i/N] 处理 xxx"），同样只在 TTY 下出现，不影响脚本重定向的输出。

### 11. Linux 服务器部署（SPEC-M13-增量.md §1）

```bash
./scripts/deploy.sh --repo-dir ~/quant --local-src /path/to/本机源码 --yes
```

一次性把 QuantBrew（+ 姊妹项目 QuantScout）部署到一台 Linux 服务器：数据源可达性
探测（放最前，fail fast——海外 VPS 连不上境内行情接口是真实风险）→ 前置工具检查
（git/curl/python3；没有 cargo 会提示用官方脚本装 rustup）→ 拉取双仓库（配了
`--repo-url` 就 git clone/pull，否则 `--local-src` 打印 rsync 命令模板，两种都不配
就跳过并提示手动准备）→ `cargo build --release -p qb-cli` → 台账迁移指引 → 检测
`.env`/`scripts/notify_config.json` 缺失只打印模板路径，**不自动生成含密钥的文件**
→ 幂等安装 crontab（16:20 scout_daily、16:40 paper_daily，工作日；用
`# quantbrew-managed: ...` 标记注释行识别自己的条目，重复运行替换而非追加，不会
越装越多）→ 完成自检（`quantbrew --version`/`paper status`）。全程 `set -euo
pipefail`，只用 bash 3.x 也有的语法（没有关联数组/`${var,,}`/`mapfile`），因为
服务器可能是精简发行版的老 bash——**本仓库只能在 macOS 上做语法级验证**
（`bash -n`/`shellcheck` 干净），没有在真实 Linux 机器上跑过完整部署，第一次上生产
建议不带 `--yes` 逐步确认。`--force-deploy` 可以跳过数据源探测失败的中止（不建议）。

### 12. webhook 通知配置（SPEC-M13-增量.md §2）

```bash
quantbrew notify set --type feishu --url https://open.feishu.cn/open-apis/bot/v2/hook/xxx
quantbrew notify show   # url 只显示后 8 位，secret 全打码
quantbrew notify test   # 发一条真实测试消息（子进程调 scripts/paper_notify.py）
quantbrew notify off --yes
```

替代"手改 `scripts/notify_config.json`"：写入前校验 `--type`（feishu/dingtalk/bark/
generic 四选一，跟 `paper_notify.py` 的 `SENDERS` 注册表一致）和 `--url`（必须
`http(s)://` 开头），文件权限自动设为 600。**url/secret 任何时候都不会完整出现在
终端输出里**：`show` 只显示 url 最后 8 位、secret 只显示"已设置/未设置"；`test`
不转发子进程的原始 stdout/stderr（`paper_notify.py` 自己的日志格式会截断 url 到前
60 个字符，对完整 url 做字符串替换根本"擦"不掉那段截断后的前缀——所以干脆不转发,
只打印我们自己重新拼出来的打码摘要）。`off` 默认只预览会删除什么，加 `--yes`
才真的删除（CLI 无交互，跟 `--confirm-events`/`--rebase` 同一套"确认用显式 flag"
的既有惯例，不用交互式 y/n）。

### 13. 侦察→内核评估流水线（SPEC-M14-增量.md）

```bash
quantbrew evaluate recommendations.json --top 3
quantbrew evaluate recommendations.json --top 3 --confirm-events --library ./my_library
```

打通 QuantScout（选股侦察，独立仓库）推荐清单到 QuantBrew 验证的最后一环——两项目
仍只以**文件契约**衔接：`evaluate` 只读一份 QuantScout 产出的推荐清单 JSON（结构见
其 `docs/PRD-选股侦察.md` §0：`{as_of, candidates: [{symbol, score, reasons}]}`），
零代码依赖。对清单里前 `--top N`（默认 5，按清单原始顺序，不按 score 重排）个候选
逐个跑：

1. **接入**：等价 `add-symbol`（复用同一个模块，事件闸门/回滚/幂等语义完全一致，
   未 `--confirm-events` 时该标的标记"待确认事件"，跳过评估但不中断整批）。
2. **标准评估电池**（每个候选完全相同的流程，结果才可以横向比较）：基准 =
   该标的 `buy_and_hold`；择时 = `mean_reversion`（`lookback=20,entry_z=-2.0,
   exit_z=0.0,weight=0.95`）的 walk-forward（`train_days=504,test_days=126`，
   网格 `lookback∈{10,20,40}`）+ 显著性检验（bootstrap 2000 次，seed 42）。
   历史交易日数 `< train_days+test_days+warmup_days`（504+126+46=676）的标的
   直接判"数据不足"，不硬跑一次注定预热不够的 walk-forward。
3. **终端裁决表**：代码 | 侦察分 | OOS超额 | P(超额>0) | 校正p | 判级。**判级规则
   写死，不随数据变化**：
   - **★★ 候选** = P(超额>0) ≥ 85% 且校正后 p ≤ 0.15
   - **★ 观察** = P(超额>0) ≥ 70%（不满足 ★★ 的条件）
   - **✗ 淘汰** = 其余
   - 特殊判级：数据不足（历史太短）、待确认事件（事件闸门拦停）、评估失败（附原因，
     单标的失败不中断整批）
   - **判级仅为筛选参考，★★ 候选须再经模拟盘 20 交易日验证再拍板——本命令不会
     自动把任何候选加进模拟盘（人拍板原则）。**
4. **归档**：每次运行都写 `evaluations/{清单as_of}_{清单指纹}.json`（provenance
   回链：来源清单文件路径 + 指纹 + 该标的在**原始清单**里的排名，不是 `--top`
   子集里的序号），同一份清单重跑会覆盖同一个文件（幂等，不越攒越多）；
   `--library <dir>` 额外把每个候选的 walk-forward 结果按既有策略库格式入库
   （`StrategyConfig` 用网格里全历史最优的参数，`Metrics` 用真实 OOS 表现，不是
   那组参数自己在全历史上可能虚高的账面数字）。

### 14. 通用文本推送 + 评估裁决表推送（M15）

`scripts/paper_notify.py` 除了 M12 那三个模拟盘专用子命令（`snapshot`/`blocked`/
`error`），还有一个不预设任何场景的通用子命令：

```bash
echo "任意一段文本" | python3 scripts/paper_notify.py text --title "自定义标题"
```

正文从 stdin 读（避免长文本/特殊字符在 shell 里转义出错），完全复用既有的渠道
配置加载、打码约定和四种适配（feishu/dingtalk/bark/generic）——`--title` 必填
（通用推送器没有默认标题），stdin 为空则跳过发送（退出码 0，不是错误），正文
超过 4000 字符会截断并注明"…已截断（原文 N 字符）"（各 IM 平台对单条消息都有
长度上限，飞书自定义机器人文本消息官方约 3 万字符，但贴着上限发不代表可读，
保守截断）。

**任何调用方**——包括姊妹仓库 QuantScout——都可以拿这个子命令当"给我一段文本、
帮我推送出去"的黑盒工具用，不需要碰 `paper_notify.py` 内部一行代码：

- `QuantScout/scripts/scout_daily.sh`（screen 归档成功后）：把当日 Top-5 候选
  （代码/名称/综合分）+ 候选池大小/历史窗口/因子列表格式化成简报，管道给
  `paper_notify.py text` 推送。跨仓调用方式是环境变量 `NOTIFY_SCRIPT` 指向本仓库
  的 `scripts/paper_notify.py`（默认 `../QuantScout/scripts/paper_notify.py`，
  `scripts/deploy.sh` 的双仓并排部署布局下天然成立）——这是"调用一个文档化的
  命令行工具"，不是跨仓库的代码依赖，QuantScout 不 import 本仓库任何 Python
  模块。脚本缺失或未配置任何 webhook 渠道都静默跳过，不影响 QuantScout 自己的
  抓取/粗筛/归档主流程。
- `scripts/evaluate_and_notify.sh <推荐清单.json> [quantbrew evaluate 的其余参数...]`：
  包装脚本，不改 Rust——`quantbrew evaluate` 已经把裁决表完整打印到 stdout，这里
  用 `awk` 从固定的文本锚点（"代码"开头的表头行 ~ "判级仅为筛选参考"那一行）
  截出裁决表段落，跳过逐候选的进度行和"评估归档已写入"那行，推送出去。
  `evaluate` 自身失败时退出码原样透传、不推送；成功但截不出表格（比如清单里
  没有可评估的候选）不算错误，跳过推送、退出码仍是 0。

### 15. 交易历史与逐笔分析（SPEC-M17-增量.md）

```bash
quantbrew trades report.json                          # 回测报告的交易分析
quantbrew trades --paper configs/paper_10.toml        # 模拟盘台账（读 ledger 全史）
quantbrew trades report.json --symbol 600519 --last 50
quantbrew trades report.json --json                   # 全量回合结构，供未来 UI/分析消费
```

两段输出：**A. 交易流水表**（默认末 20 笔，`--last 0` 显示全部）；**B. 回合分析**——
按标的把买卖成交配对成回合（round trip：份额从 0 变为非 0 开始，回到 0 结束），
分红现金按持有期归入对应回合收益，送转只调整份额、不切断回合边界，期末仍持仓的
回合标"持仓中"。配对逻辑是 `qb-report` 里的纯函数（`build_round_trips`），`run`
报告和模拟盘台账两个入口共用同一份实现，`quantbrew trades` 本身只做编排。

**现价来源因数据源而异**：`<report.json>` 不携带任何"标的当前市场价"字段（只有
历史成交价/权益曲线），仍持仓回合的浮盈显示 N/A（不是伪造成 0）；`--paper` 会
额外加载一次行情数据取最新收盘价（同 `paper status` 的既有模式），能给出真实的
持仓中浮盈估算。

**胜率口径**（M17.5 已达成单一事实源）：`compute_win_rate`（`Metrics.win_rate`，
`quantbrew run`/`walkforward` 报告表的既有字段）内部直接调用本节的回合配对逻辑
（`build_round_trips` + `round_trip_win_rate`），`quantbrew trades` 展示的胜率
跟报告表里的胜率永远是同一份代码算出来的同一个数字——不是两处独立实现"恰好
相等"。

### 16. 全栈一键部署（M18）

```bash
./scripts/deploy_all.sh --repo-dir ~/quant --local-src /path/to/QuantBrew源码 \
  --scout-local-src /path/to/QuantScout源码 --bandb-local-src /path/to/KairosFlux源码 --yes
```

`scripts/deploy.sh`（§11）只部署 QuantBrew+QuantScout 双仓、用 crontab 定时。
`deploy_all.sh` 是更完整的编排者，面向"2 核 4G Ubuntu 服务器 + ClickHouse + KairosFlux"
这套更重的目标形态：apt 依赖 → rustup → Go tarball（KairosFlux/BanDB 编译需要）→
2G swap 检测 → 三仓库拉取构建 → ClickHouse 安装调优 → systemd 化（服务器场景不用 cron
更不用 launchd）→ 验收即冒烟（真实回测 + BANLV/Kair 协议 PUT/GET 往返 + ClickHouse
`SELECT 1` 等）。已知需要真机验证的项（ClickHouse apt 源、Go tarball 版本、systemd
unit 本身）如实留档，第一次上生产建议不带 `--yes` 逐步确认。完整细节见
`DEVELOPMENT.md` §6.12 附近的记录（本 README 只给结论，避免与实现文档重复维护）。

### 17. 冲击滑点（M19，小票流动性风险）

```toml
[cost]
commission_bps = 2.5
min_commission = 5.0
stamp_bps = 5.0
impact_k = 100.0        # 可选，缺省 0.0（不启用，等价于没有这两行）
impact_cap_bps = 100.0  # impact_k > 0 时必填（校验强制），封顶，防止极端情形失真
```

在既有的固定 `[engine].slippage_bps` 之上，叠加一项随订单规模变化的冲击滑点：
`impact_bps = impact_k × (订单金额 / 该标的当日成交额)`——订单占当天成交额比例
越高，多付的滑点越多，这对流动性远逊于大盘蓝筹/ETF 的小票是更真实的近似（固定滑点
对小票会明显低估交易成本）。`quantbrew evaluate` 的标准评估电池已经启用
（`impact_k=100.0, impact_cap_bps=100.0`——首发校准值，不是从真实小票成交明细
回归拟合出来的经验值，后续有真实数据应该回来校准）。`impact_k`/`impact_cap_bps`
都不配时行为逐字节不变（零回归）；`impact_k > 0` 但没配封顶会在加载配置时直接
报错——不允许"开了冲击但没有上限"这种容易在极端小票+大单组合下产生离谱滑点却
无人发现的配置。

### 18. 结构化报告对比（SPEC-M22-增量.md §2）

```bash
quantbrew compare a.json b.json                  # 两份 run 的 report.json
quantbrew compare wf_a.json wf_b.json            # 两份 walkforward 输出
quantbrew compare a.json b.json --out diff.json  # 额外落一份结构化对比 JSON
```

按结构特征自动识别两份输入是 `run` 报告还是 `walkforward` 输出（不靠文件名），带
Δ 列并排展示；两份输入类型必须一致，否则报错。老版本报告缺新字段（如
`rejections_by_reason`）时对应格子显示 `—`，不报错——升级内核不会让历史归档的
报告变得无法比较。

### 19. 实验台与全局多重比较总账（SPEC-M31-增量.md）

```bash
quantbrew experiment configs/experiment_amihud_gate2.toml --out verdict.json
quantbrew experiment configs/experiment_amihud_gate2.toml --out verdict.json \
  --force-rerun --reason "数据已更新到最新一天，重新过一次证据关"
```

假设规格（TOML）字段跟 `run`/`walkforward` 配置形状完全一样，多一个顶层
`kind = "factor_gate" | "param_scan" | "strategy_gate"`。指纹（假设规格 + 数据集
指纹的规范化序列化哈希）命中注册表（`experiments/registry.jsonl`，append-only）
直接返回归档判决（`cached: true`），不重跑；`--force-rerun` 必须带 `--reason`，
留痕入账，防止"静默刷显著性"。这是人类假设和未来研究员 Agent 共用的同一个标准
插座——判决结构里同时给 `p_raw`/`p_global`，具体机制见文首差异化表格第 3 行。

## 配置从哪抄

- `configs/TEMPLATE-注释版.toml`——全字段带中文注释的教学模板，直接复制改造。
- `configs/` 下的既有文件（`momentum_10.toml`/`factor_10.toml`/`meanrev_10.toml`/
  `momentum_10_rank_buffer.toml`/`sma_510300.toml`/`all_weather_etf.toml`/
  `*_walkforward.toml`）——每份都带段落注释，覆盖单因子/多因子组合/均值回归择时/
  排名缓冲带/固定权重多资产配置、风控开关、walk-forward 网格等常见场景。
- `cargo run -p qb-cli -- schema`——机读 JSON Schema，字段/类型/范围/枚举跟校验代码
  绑定测试过，不会出现"schema 说合法但实际会被拒绝"的情况。
- 每个子命令自带示例：`cargo run -p qb-cli -- run --help`（其余子命令同理）。

## 命令一览

| 命令 | 作用 |
|---|---|
| `quantbrew check <csv>` | 单独质检一份行情 CSV（含同目录 events 文件与交叉检查） |
| `quantbrew run <config> [--out] [--library]` | 跑一次回测，打印/落盘报告 |
| `quantbrew library <dir>` | 读策略库历史运行，按策略分组对比 |
| `quantbrew walkforward <config> [--out]` | 样本外验证，报告过拟合缺口与参数稳定性 |
| `quantbrew compare <a.json> <b.json> [--out]` | 两份报告（run 或 walkforward）并排对比 + Δ 列 |
| `quantbrew experiment <hypothesis.toml> --out <verdict.json>` | 实验台：假设指纹注册表 + 全局多重比较总账 |
| `quantbrew paper init/step/status <config>` | A股模拟盘：建立/每日重跑对账/查看台账摘要 |
| `quantbrew add-symbol <代码>... [--confirm-events]` | 一键接入新标的（抓取+四项验证+写数据文件） |
| `quantbrew notify set/show/test/off` | webhook 通知配置管理（打码显示，权限 600） |
| `quantbrew evaluate <清单.json> [--top N] [--confirm-events] [--library]` | 侦察清单→接入→标准评估→裁决表 |
| `quantbrew trades <report.json>\|--paper <cfg> [--symbol] [--last] [--json]` | 交易流水表 + 回合（round trip）分析 |
| `quantbrew schema` | 输出配置 JSON Schema |

## 架构一览

QuantBrew 内部按"数据 → 引擎 → 策略 → 报告 → CLI 装配"分层，`run`/`walkforward`/
`paper`/`evaluate`/`experiment` 全部复用同一条 `run_backtest()` 装配路径，不允许
另抄一份：

```
qb-core        领域类型：Bar/Symbol/Side/Order/Fill/Position/Portfolio/ConfigError
qb-data        CSV 加载、质检、CorporateEvent、MarketData（多标的按日期合并/切片）
qb-engine      同步事件循环撮合内核：T+1/涨跌停/整手/A股成本模型/公司行动/停牌/
               可选冲击滑点/可选预热期（trade_start_date）
qb-strategies  BuyAndHold/SmaCross/CsMomentum/EqualWeightHold/MeanReversion/
               FixedWeight/FactorCombo——每个策略自带参数校验
qb-report      Metrics、round trip 配对、report 渲染
qb-testkit     手算黄金测试用的合成数据构造工具
qb-cli         quantbrew 二进制：run/check/schema/library/walkforward/paper/
               add-symbol/notify/evaluate/trades/compare/experiment 子命令
```

在 ChronoBrew 三件套里的位置（完整数据流图见
[`docs/架构总览-ChronoBrew.md`](docs/架构总览-ChronoBrew.md)）：

```
ChronoScout（侦察，产出候选清单） ──文件契约──▶ QuantBrew（本仓库，验证）
                                                      │
                                          quantbrew evaluate / experiment
                                                      │
                                                      ▼
                                      策略库 / 实验台注册表 / 模拟盘台账
                                                      │
                                              （可选）镜像写入
                                                      ▼
                                       KairosFlux（时态数据流引擎，Kair 协议）
```

## 跟市面框架的关系

不是竞品对照，是诚实定位——每个项目都在做正确的事，只是做的不是同一件事：

| 项目 | 覆盖 | 跟 QuantBrew 的关系 |
|---|---|---|
| backtrader | 经典事件驱动回测库（已停止维护，2024 EOL） | 同为事件驱动范式，但没有 PIT/反过拟合证据体系；是前代参考，不是竞品 |
| vn.py | 中国开源量化平台，事件驱动 + gateway 适配器，偏重实盘执行/网关 | 定位互补：vn.py 强在执行与交易所网关，QuantBrew 不做实盘下单，强在 A 股规则内核 + 证据纪律 |
| Qlib | 微软 AI 量化研究平台，PIT DB + Alpha158 因子库 + workflow | Qlib 的 PIT 只覆盖季度基本面，且没有确定性回测内核/可重放审计账本；QuantBrew 更窄但更硬 |
| NautilusTrader | Rust 原生确定性事件驱动引擎，回测/实盘同构 | 架构理念高度一致（确定性、Rust），但没有 A 股规则级支持（涨跌停/T+1/复权/公司行为）——这正是 QuantBrew 存在的理由 |

结论：**A 股规则内核 + PIT 纪律 + 反过拟合证据体系 + 可重放审计**，四者合一的位置，
当前公开生态里是空的——这不是自我标榜，是逐项核对过上述项目能力矩阵后的调研结论。

## 历史名称说明

本仓库属于 ChronoBrew（辰酿）开源组织。姊妹项目 QuantScout 正在迁移为 ChronoScout，
数据/记忆引擎 BanDB 正在迁移为 KairosFlux（协议品牌名 Kair，前身 BANLV）——这些改名
只发生在品牌/文档层（Tier 1），代码层的 crate 名、命令名（`qb-cli`/`quantbrew`）、
协议字节格式尚未变更（Tier 2，开源前一次性迁移，不会中途改两遍）。`data/**` 归档、
历史文档（`docs/PROCESSING.md`、各 `SPEC-*.md`/`DEVELOPMENT.md` 里的历史记录）里
出现的旧名是当时的事实，不做回溯性改写——改写等于篡改审计轨迹，这条纪律本身也是
QuantBrew 差异化的一部分。

## 数据从哪来

`data/ashare/` 下已有若干标的的历史日线 + 公司行为事件（2015 至今）。CSV 表头
`date,open,high,low,close,volume,amount,adj_close`（`adj_close` 是后复权收盘价，
直存不是乘法因子）；公司行为事件是同目录下的 `{symbol}_events.csv`
（`ex_date,cash_per_share,share_ratio`）。要接新标的，最简单的方式是
`quantbrew add-symbol <代码>`（见上）；`scripts/` 目录本身也有抓取/校验这批数据用的
Python 脚本（数据侧工具，跟 Rust 内核本身是两回事，`add-symbol` 只是在上面包了一层
CLI 集成）。

## 文档地图

- `docs/架构总览-ChronoBrew.md`：ChronoBrew 三件套（ChronoScout/KairosFlux/QuantBrew）
  的整体架构、数据流与自进化闭环愿景。
- `docs/PRD-量化内核.md`：最初的产品需求文档。
- `docs/SPEC-M*-*.md`：各阶段的功能契约，唯一的权威来源——改代码前先看这里，
  不要凭空推测行为。
- `docs/PROCESSING.md`：数据处理口径（复权方式等）的调查记录。
- `CLAUDE.md`：给接手的 Agent 看的项目地图（边界、依赖白名单、确定性纪律）。
- `DEVELOPMENT.md`：开发过程中的讨论/路线图记录，仅供参考，不是契约。

## 确定性与测试

内核代码全程用 `BTreeMap`（`clippy.toml` 的 `disallowed-types` 会拒绝任何
`HashMap`/`HashSet`），不碰系统时钟/随机数；`cargo test --workspace` 覆盖黄金测试
（手算数字核对）、账务守恒 property 测试（随机信号 × 20 个种子，核对 cash≥0/
等式对账/T+1 从不超卖）、以及每个策略/因子的数值一致性测试。

```bash
cargo test --workspace
# clippy 需要用 homebrew 版（本机 rustup 版本不兼容）：
/opt/homebrew/bin/cargo-clippy --workspace --all-targets -- -D warnings
```
