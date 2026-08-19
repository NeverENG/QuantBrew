# QuantBrew

一个用 Rust 写的 A 股量化回测内核：**确定性、可复现、不下真实订单**。给你一份历史行情
和一份策略参数配置，跑出一份"策略 vs 基准"的对比报告，帮你判断一个交易想法在历史上
是否真的有效——不是自动交易系统，不接券商，不下单。

## 能做什么 / 不做什么

**能做**：T+1、涨跌停、整手、A股成本模型（佣金+印花税）、分红送转、两个独立策略家族——
截面动量/反转/低波动/z-score 因子组合选股，以及均值回归择时（每票独立状态机）、可选的
风控叠加层（集中度钳制/波动率目标/回撤熔断）、walk-forward 样本外验证（防止"挑历史
最优参数"式过拟合）、策略库存档对比、A股模拟盘（每日收盘后重跑+台账对账，不接行情推送）。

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
拿未来数据作弊换来的。

**`embargo_days`（M19，可选，缺省 0）**：训练窗尾与测试窗头之间空出的交易日数——防止
训练/测试边界附近的信息渗漏（比如某组参数的指标/调仓周期恰好横跨边界，测试段开头
几天其实还在吃训练段尾部的残留信号）。上面这份配置从 `embargo_days` 未设（等价于 0）
改成 20 之后重新跑过一次真实对比：测试段起点整体后移 20 个交易日，OOS 总收益从
161.38% 降到 130.17%（Sharpe 0.6549→0.5829），过拟合缺口从 -33.41% 变为 -3.70%。

**这组数字不能直接读成"过拟合被 embargo 治好了"**：测试段起点后移导致 17 个窗口
覆盖的实际日期区间整体变了（末尾窗口也被截断），能证明这一点的是**不挑参数、
不存在过拟合概念的对照A（被动基准）同期收益也从 115.89% 掉到 86.32%**——基准
的大幅变动说明两次跑的是不同的评估区间，不是同一段历史"去渗漏前后"的对比，
所以 OOS、对照B、过拟合缺口这三者各自变了多少是"隔离带生效"、多少只是"评估
窗口换了"，这组对照拆不开，不能归因。能确认、且不依赖这个归因的结论只有两条：
`embargo_days` 本身按设计生效了（窗口切分单元测试单独验证过边界数字，不依赖
这次业务重跑）；OOS 表现按预期方向变化（变差），这是"渗漏被堵住本来就该略降"
预期内的结果，不是回归。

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
  的 `scripts/paper_notify.py`（默认 `../QuantBrew/scripts/paper_notify.py`，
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
相等"。历史记录：M17 阶段 `compute_win_rate` 还是自己另一套不处理送转的份额
累计，标的持仓期间发生送转会导致它此后漏计该标的所有回合（`momentum_10.toml`
真实数据：应有 113 个回合，旧实现只数出 81 个）；M17.5 授权修复，废弃旧实现，
统一到这里的配对逻辑，`momentum_10`/`meanrev_10`/`factor_10` 等既有配置的
`win_rate` 数字因此发生了一次性修正（详见 `DEVELOPMENT.md` §6.4 的记录）。

### 16. 全栈一键部署（M18）

```bash
./scripts/deploy_all.sh --repo-dir ~/quant --local-src /path/to/QuantBrew源码 \
  --scout-local-src /path/to/QuantScout源码 --bandb-local-src /path/to/BanDB源码 --yes
```

`scripts/deploy.sh`（§11）只部署 QuantBrew+QuantScout 双仓、用 crontab 定时。
`deploy_all.sh` 是更完整的编排者，面向"2 核 4G Ubuntu 服务器 + ClickHouse + BanDB"
这套更重的目标形态，复用 §11 的检查逻辑（数据源可达性探测放最前、`--local-src`
rsync 模板/`--repo-url` git 双模式、`bash -n`/`shellcheck` 语法级验证）并新增：

1. **前置**：apt 依赖（git/python3/curl/build-essential）→ rustup → Go 官方
   tarball（BanDB 编译需要）→ 2G swap 检测，未检测到时提示创建（2 核 4G 机器上
   `cargo build --release` 的编译内存尖峰是真实风险）。
2. **三仓库**拉取构建：QuantBrew（`cargo build --release -p qb-cli`）、
   QuantScout（纯 Python，无编译步骤）、BanDB（`go build ./cmd/ban-server`）。
   **本机实际编译运行过 ban-server 验证了一个 cwd 陷阱**：config.json 本身
   两种 cwd（仓库根/`cmd/ban-server/`）都能找到，但里面的 WALPath/SSTablePath
   是照着 `cwd=cmd/ban-server/` 写的相对路径——cwd=仓库根时这两个路径会解析到
   仓库外两级目录，本机开发环境用启动日志验证过这个差异（`cwd=cmd/ban-server/`
   时是 `files=55`，正确读到本机已有的开发数据；`cwd=仓库根` 时变成
   `files=0` 且新 WAL 真写到了仓库外）——但这个具体数字是本机开发数据的
   副产品，全新部署机上两种 cwd 都会显示 `files=0`，真正的判断依据是"路径
   解析到哪"而不是这个数字；另外验证过目标目录不存在时 ban-server 会自己
   建目录，不会因为 `log/` 不存在而拒绝启动，全新部署机上不用担心这一点。
   所以 `ban-server.service` 的 `WorkingDirectory` 是
   `${BANDB_DIR}/cmd/ban-server`，不是仓库根。
3. **ClickHouse**：官方 apt 源安装 + 写入 4GB 调优配置（`max_server_memory_usage`
   压到 2G、`mark_cache_size` 调低）+ 限时轮询 `SELECT 1` 等就绪（冷启动到能
   接受连接需要几秒到十几秒，不等待直接建库建表在真机第一次跑几乎必现连接
   失败）+ 执行 BanDB 侧提供的建库建表 DDL（若存在）。
4. **systemd 化**（服务器场景不用 cron 更不用 launchd）：`ban-server.service`、
   ClickHouse 用官方自带的 systemd unit、`quant-daily.timer`/`.service`
   （工作日 16:20 单次触发，包装脚本内部**顺序**执行 QuantScout 的
   `scout_daily.sh` 再 QuantBrew 的 `paper_daily.sh`——`BANDB_ADDR`/
   `BANDB_CLIENT_PATH`/`NOTIFY_SCRIPT` 作为环境变量注入，其中
   `BANDB_ADDR`/`BANDB_CLIENT_PATH` 是 QuantScout `scout/export_bandb.py`
   已经在读的真实环境变量，同 `NOTIFY_SCRIPT` 一样"未设置就静默跳过"；
   `Type=oneshot` 不配自动重试，失败当天认栽等下一次日常触发，日志走
   journald）。两个 service 都用 `User=`/`Group=` 设成部署用户本人而不是
   root——root 写出的 WAL/`paper_ledger*/`/`data/ashare/*.csv` 会让部署用户
   之后自己 `git pull`/手动跑脚本因为属主不对而失败，本脚本因此**要求以
   普通用户身份运行**（内部命令按需自己 `sudo` 提权，见脚本头部说明，不要
   整体 `sudo ./deploy_all.sh`）。
5. **验收即冒烟**：`quantbrew --version`、真实回测（`configs/momentum_10.toml`）、
   有归档时读 `scout universe`、ban-server 起动后用 BanDB 自带的 Python 客户端
   `bandb_client.py` 做一次真实 BANLV PUT/GET 往返比对（**本机用真实编译出的
   ban-server 二进制验证过这段代码确实能通过 BanDB 的 ingesthook 过滤器**，
   不是没跑过的占位符）、ClickHouse `SELECT 1`、有归档快照时跑
   `scout export-bandb --limit 10` 真实导出、`systemctl list-timers` 确认、
   `notify test`（已配置时）——`[✗]` 标记的项让脚本以非零退出码结束，`[ ]`
   标记的是真实存在的时序依赖/未接线部分（比如全新部署机还没有归档、BanDB 的
   ClickHouse sink 还没接入），不计入失败判定。

**已知需要真机验证的项**（脚本写作时已经读过 BanDB 与 QuantScout 的真实源码
核实过调用方式，不是凭空猜测——仍然没有条件在 macOS 上闭环验证的部分）：
ClickHouse 官方 apt 源的 GPG key/包名是否仍然有效、Go tarball 版本号是否需要
更新、systemd unit 文件本身（macOS 没有 systemd 可供语法验证）、
`scout universe`/`export-bandb` 在真机网络环境下的实际表现。另外两点是已确认
的**已知缺口而非未验证项**：BanDB 建库 DDL（`schema/*.sql`）与 ClickHouse
sink 都还没有落地（BanDB 自己 README 原话「待分析仓实例就位后接入」——这次
部署刚好是那句话里的触发条件，DDL/sink 补上后重跑本脚本即可，不是本脚本的
责任范围）。第一次上生产建议不带 `--yes`、逐步确认，也可以先
`--skip-smoke-test` 跑到 systemd 装好为止分段核实。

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
回归拟合出来的经验值，后续有真实数据应该回来校准，见 `DEVELOPMENT.md` §6.4
第 2 条）。`impact_k`/`impact_cap_bps` 都不配时行为逐字节不变（零回归）；
`impact_k > 0` 但没配封顶会在加载配置时直接报错——不允许"开了冲击但没有上限"
这种容易在极端小票+大单组合下产生离谱滑点却无人发现的配置。

**披露**：`evaluate` 标准评估电池默认启用 impact 之后，同一份推荐清单在这次改动
前后跑出来的裁决表数字**不再逐字节一致**（收益率/超额/判级都可能因为多算了这项
滑点而变化）——这是本次改动有意为之的效果（"小票评估的主战场"本来就是启用它的
目的），但意味着历史归档（`evaluations/` 下 M19 之前生成的裁决记录）和今后的裁决
表不能直接横向比较。本次改动只用单元/集成/黄金测试验证了 `ImpactConfig` 本身和
它接入 `Engine`/`backtest`/`walkforward` 的路径，**没有**实际跑一遍
`quantbrew evaluate`（需要一份真实推荐清单 JSON + 网络访问 QuantScout 的产出，
不在本次改动范围内），`evaluation_battery_config` 的单元测试只断言配置字段被
正确写入、能通过校验，不代表已经拿真实候选跑过一次端到端裁决表。

## 配置从哪抄

- `configs/TEMPLATE-注释版.toml`——全字段带中文注释的教学模板，直接复制改造。
- `configs/` 下的既有文件（`momentum_10.toml`/`factor_10.toml`/`meanrev_10.toml`/
  `momentum_10_rank_buffer.toml`/`sma_510300.toml`/`*_walkforward.toml`）——每份都带
  段落注释，覆盖单因子/多因子组合/均值回归择时/排名缓冲带、风控开关、walk-forward
  网格等常见场景。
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
| `quantbrew paper init/step/status <config>` | A股模拟盘：建立/每日重跑对账/查看台账摘要 |
| `quantbrew add-symbol <代码>... [--confirm-events]` | 一键接入新标的（抓取+四项验证+写数据文件） |
| `quantbrew notify set/show/test/off` | webhook 通知配置管理（打码显示，权限 600） |
| `quantbrew evaluate <清单.json> [--top N] [--confirm-events] [--library]` | 侦察清单→接入→标准评估→裁决表 |
| `quantbrew trades <report.json>\|--paper <cfg> [--symbol] [--last] [--json]` | 交易流水表 + 回合（round trip）分析 |
| `quantbrew schema` | 输出配置 JSON Schema |

## 数据从哪来

`data/ashare/` 下已有若干标的的历史日线 + 公司行为事件（2015 至今）。CSV 表头
`date,open,high,low,close,volume,amount,adj_close`（`adj_close` 是后复权收盘价，
直存不是乘法因子）；公司行为事件是同目录下的 `{symbol}_events.csv`
（`ex_date,cash_per_share,share_ratio`）。要接新标的，最简单的方式是
`quantbrew add-symbol <代码>`（见上）；`scripts/` 目录本身也有抓取/校验这批数据用的
Python 脚本（数据侧工具，跟 Rust 内核本身是两回事，`add-symbol` 只是在上面包了一层
CLI 集成）。

## 文档地图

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
