# SPEC-M32 增量：多策略并行组合引擎（PortfolioStrategy）

状态：已裁决（协调者，2026-08-25，设计评估 B 方案全案采纳）。硬日期：9 月底
三候选出观察期后组合候选可开考。
§0 范围声明：本 SPEC 只回答"能同时跑多策略"；配权固定线性加权（FixedWeight
式目标权重恒定+周期再平衡），HRP/优化器不进（6.23② + -8.33pp 实证）。

## 1. PortfolioStrategy（qb-strategies 新模块，组合即策略）

- `Engine::run` 逐字节不变（引擎零业务智能最强形式）；组合实现 qb_core::Strategy，
  持 `Vec<Leg{strategy, weight, universe}>`，无 qb-strategies→qb-engine 新依赖边。
- 每 leg 合成 Ctx【三个语义漏洞的解法，红线条款】：
  - equity = ctx.equity × weight_i（**纯标量乘法，禁除后乘**——N=1 锚点的
    IEEE754 前提）；
  - portfolio = 该 leg 的**影子持仓集合**（自维护 BTreeSet，按自己上次广播的
    正权重信号更新）——真实 Portfolio 会被重叠标的污染（实测候选一/二重叠 9 只），
    且策略层真实读取面仅"份额>EPS 布尔"（cs_momentum.rs:192-198 证据）；
  - bars = 过滤到该 leg 自己的 universe（不过滤则动量策略看见他人 109 票，
    击穿 N=1 锚点）。
- 信号合成：`Σ weight_i × target_weight`，同标的多 leg 直接相加不归一化
  （归一化属配权范畴不做）；装配层做"合成权重>1"非阻断预警（防意外杠杆）。
- leg 数据窗口早于其起点时返回空信号不报错。

## 2. 装配（qb-cli 新模块 portfolio.rs，复用 backtest.rs rules/cost 构造）

`[portfolio]` 配置：`rebalance_days`（缺省 1=每日合成，组合层无独立计数器——
子策略非再平衡日返空信号，合成自然稀疏）+ `[[portfolio.legs]]{name, config, weight}`
**文件引用制**（复用观察期冻结中的同一份候选配置，禁内联拷贝防静默分叉）。
- leg 文件消费：[strategy] + [data].files（推导 universe）。
- 跨 leg 必须一致否则拒绝装配：[engine].rules / [cost] 三项 / slippage_bps。
- 组合层自决：initial_cash / [benchmark] / [paper]。

## 3. 资金语义【必须如实表述，禁称"硬隔离"】

意图层硬隔离（每 leg 见缩放 equity 与自己影子持仓）+ **执行层真实共享现金池**
（唯一真实 Portfolio，组合级风控/集中度作用于净敞口）+ 已实现层 pro-rata 事后
归因（按标的当日净目标权重变动贡献比例拆分成交/费用/拒单）。已知局限入档：
现金不足缩量按合并订单打折、各 leg 一视同仁。

## 4. 归因与报告

`PortfolioReport{legs[{name,weight,run_result_view,metrics}], combined, correlation}`
纯新增结构。归因守恒是拆分公式的构造性恒等式，测试断言拆分实现无误。
方案 C（各 leg 独立回测+相关性）保留为诊断视图非执行路径。

## 5. paper 扩展

组合=独立第四候选，**自己的 inception，严禁回填三候选历史台账**（防事后
诸葛亮组合曲线）。LedgerEntry 加 `legs` 字段（serde(default) 零回归）+
`legs/{name}/ledger.jsonl` 子账本；组合级对账加"combined==Σlegs(拆分公式)"
恒等式检查。

## 6. 验收（强制契约测试）

①双 FixedWeight 手算合成黄金测试；②归因守恒逐日逐笔精确相等；③确定性双跑；
④**N=1 锚点：单 leg weight=1.0 组合输出与该策略独立 run 逐字节相同**
（含并集 MarketData 在 N=1 退化无日期差异）。四关+既有零回归照旧。

## 7. 实施顺序

qb-strategies 组合器+测试① ③ → qb-cli 装配+锚点④ → qb-report 归因+② →
paper 扩展 → 真实三候选端到端冒烟。范围蔓延警戒：任何配权科学化讨论推 M32 后。
