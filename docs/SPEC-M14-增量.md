# SPEC-M14 增量契约：侦察→内核评估流水线（quantbrew evaluate）

打通 QuantScout 推荐清单到 QuantBrew 验证的最后一环。人仍在环（最终拍板），
但搬运自动化。两项目仍只以**文件契约**衔接（读对方产出的 JSON，零代码依赖）。

## 1. `quantbrew evaluate <recommendations.json> [--top N] [--confirm-events] [--library <dir>]`

输入：QuantScout 的推荐清单 JSON（契约见其 PRD §0：candidates[].symbol/score/reasons）。
对前 N 个（默认 5）候选逐个执行**标准评估流水线**：

1. **接入**：等价 add-symbol 逻辑（已有 add_symbol 模块复用，含事件闸门——
   未 --confirm-events 时该标的标记"待确认事件"跳过后续，不中断整批）。
2. **评估电池（每标的相同,结果可横向比）**：
   a. 基准：该标的 buy_and_hold（weight=1.0）
   b. 择时：mean_reversion 标准参数（lookback=20,entry_z=-2.0,exit_z=0.0,weight=0.95）
      的 walk-forward（train=504/test=126,网格 lookback∈{10,20,40}）+ 显著性
   c. 输出关键数：OOS 超额年化、P(超额>0)、校正后 p、最大回撤对比
3. **评估归档**：--library 指定时逐次入库；另输出 evaluations/{date}_{清单指纹}.json
   汇总（含每标的全部数字与"来源推荐"的 provenance 回链——从哪份清单第几名来的）。
4. **终端裁决表**（本命令的脸面）：每行一个标的：
   代码 | 侦察分 | OOS超额 | P(超额>0) | 校正p | 判级
   判级规则（写死并文档化）：
   ★★ 候选（P(超额>0)≥85% 且校正 p≤0.15）/ ★ 观察（P≥70%）/ ✗ 淘汰（其余）
   表尾提醒："判级仅为筛选参考，★★ 候选须再经模拟盘 20 交易日验证"。

## 2. 工程要求

- 历史不足的标的（上市新股等）：显式"数据不足"判级,不硬跑。
- 幂等：同一清单重跑,已接入的标的跳过抓取直接评估;评估结果文件带清单指纹防混淆。
- 单标的失败不中断整批（逐标的 try,失败进裁决表标"评估失败:原因"）。
- 确定性、校验、schema（evaluate 无新配置段,CLI 参数校验即可）、clippy、README 新节。
- 演示：用 QuantScout 真实归档的一份推荐清单（mock 或真实均可）跑 --top 3 全流程,
  裁决表全文回报。

## 3. 明确不做

自动把 ★★ 候选加入模拟盘（人拍板）、跨清单聚合分析、时点宇宙回测（§6.6 触发未到）。
