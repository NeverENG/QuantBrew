# SPEC-M6 增量契约：A股模拟盘（Paper Trading，每日重放模式）

在 M1~M5 契约基础上的增量。立项决策：用户已拍板（先模拟盘、面向 A股）。
背景见 `DEVELOPMENT.md` §6.5。

## 0. 架构决策：每日重放（stateless rerun）

日线策略（收盘信号 → T+1 开盘成交）的模拟盘**不需要流式行情**。模式：

```
每个交易日收盘后（建议 16:30 CST 之后）执行一次：
1. 数据更新：增量抓取当日 bar（10 标的）→ 质检 → 追加 CSV；
   检测新公司行为（除权日）→ 更新 events.csv
2. 确定性重跑：从固定起点（inception）用全量数据跑一次回测
3. 状态对账：今日引擎状态 vs 昨日台账 —— 昨日"计划订单"是否如期成交（今日开盘价）、
   今日新信号生成明日"计划订单"
4. 记账与报告：追加模拟盘台账 + 输出当日快照
```

优点：零新引擎代码、确定性百分百继承（同数据同结果，可随时全程审计）、
崩溃恢复 = 重跑一次。缺点：非盘中实时——与日线策略的决策频率完全匹配，不是缺陷。

## 1. 数据侧：增量更新管道（scripts/，数据任务）

- `scripts/daily_update.py`：对 data/ashare/ 全部标的：
  1. 读现有 CSV 最后日期，向腾讯接口增量请求其后的原始价与 hfq
  2. 质检（既有四项 + 与旧数据衔接处的连续性检查）后追加
  3. **公司行为侦测**：新增日期段跑既有仿射/β阶梯法；检出新除权日 → 追加 events.csv
     并在输出中**显著告警**（新除权事件需要人工用公告核对一次再放行，
     用 `--confirm-events` 显式确认；未确认前当日更新中止——账务安全优先）
  4. 重算追加段的 adj_close（自建总回报链从旧末端延续）
  5. 幂等：同日重复执行无副作用；非交易日执行输出"无新数据"退出码 0
- 输出机器可读结果（JSON to stdout）：每标的新增行数/最新日期/质检结论/新事件告警。
- 自检演示：把现有某 CSV 截掉最后 20 个交易日，跑更新脚本补回，
  逐字节对比与原文件一致（增量 == 全量的黄金测试）。

## 2. 内核侧：`quantbrew paper` 命令（qb-cli 或新 crate qb-paper，实现者裁量）

```
quantbrew paper init  <paper.toml>   # 建立模拟盘：起点日期、策略配置、台账目录
quantbrew paper step  <paper.toml>   # 执行 §0 的 2~4 步（假设数据已由 daily_update 更新）
quantbrew paper status <paper.toml>  # 打印当前持仓/权益/待执行订单/历史摘要
```

- `paper.toml` = 既有 run 配置 + `[paper]` 段（inception_date、ledger_dir）。
- 台账 `ledger_dir/ledger.jsonl` 逐日追加：
  `{date, equity, cash, positions, fills_today, planned_orders, corporate_events_today,
    risk_events_today, data_fingerprint}`
- **对账规则（step 的核心逻辑）**：重跑后引擎在 ledger 已有日期段的状态必须与台账逐日
  一致（数据指纹相同前提下）；不一致 = 数据被修改过（如后补的复权修正），
  显式报错并列出首个分歧日——**静默漂移是模拟盘的头号敌人**。
  数据指纹变化时允许 `--rebase` 显式重建台账（保留旧台账为 .bak）。
- `status`/`step` 的当日快照输出：当日成交、明日计划订单（标的/方向/股数/参考价）、
  权益与基准对比、风控干预。
- 确定性：step 幂等（同日重复执行，台账不重复追加）。

## 3. 调度（文档 + 脚本，不引入守护进程）

- `scripts/paper_daily.sh`：daily_update.py && quantbrew paper step 的串联，非交易日自动跳过。
- 文档说明 crontab/launchd 配置方法（macOS 优先 launchd，给出 plist 模板）。
- 本期不做：常驻进程、盘中监控、消息推送（记入 DEVELOPMENT.md 候选）。

## 4. 测试与验收

1. 增量==全量黄金测试（§1 自检演示，两个标的）。
2. paper step 的对账测试：构造台账后篡改历史数据一行，断言报错并指出分歧日。
3. 幂等测试：同日连续 step 两次，台账只有一条记录。
4. 端到端演示：以 2026-06-01 为 inception、真实数据截至今日，逐"日"回放最近 10 个
   交易日的 step（模拟 10 天的日常运行），台账 10 条记录，最终 status 输出全文回报。
5. 全 workspace 测试绿、clippy 干净、既有命令零回归。

## 5. 明确不做

盘中实时行情、分钟级、消息推送、真实下单、常驻进程。

## 6. 排期依赖

内核侧（§2）依赖 M5 交付后开工（避免 crates/ 并行冲突）；数据侧（§1）即刻可并行。
