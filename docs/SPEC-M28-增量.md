# SPEC-M28 增量：外部横截面因子（财报）进内核

状态：已裁决（协调者，2026-08-22，基于契约设计评估全案采纳）。
履行 M27 §3 禁令的正确顺序：先契约后实现。

## 1. 总架构裁决

- **不进 FactorKind/FactorState**（增量窗口状态机 vs PIT 阶梯查表是两种计算模型，
  硬塞=胶水）。新开独立通道，在 FactorCombo 的 z_scores 合成阶段汇合
  （z_scores 对分数来源无感，"新通道旧合成"成立）。
- 类型归属 qb-core（FundamentalField 枚举/FundamentalRecord/FundamentalTable
  纯查表零 IO），加载器归 qb-data（照 events.rs 先例），装配归 qb-cli。
- Ctx 加只读字段 fundamentals + `Ctx::fundamental(symbol, field) -> Option<f64>`
  （M21 加字段先例，改动集中在 ctx_for 类 helper）。

## 2. PIT 双轴语义【红线】

- **notice_date（信息可见性）：逐回测日严格执行** `notice_date <= 当日` 才可见
  ——财报因子唯一真实前视风险，黄金测试钉死。
- **fetch_date（重述版本轴）：单一显式截点** `fundamentals_as_of`（缺省=回测
  起点，可配置），取截点内最新版本。禁止对 fetch_date 套逐日闸门——当前真实
  归档每期仅一个 fetch_date（2026-08-21），逐日闸门会让 2026-08-21 前所有回测
  日查无财报（真实数据空转而合成测试全绿）。多版本重述出现后再评估升级，
  不为不存在的场景预先实现。
- 残留重述污染照 universe.rs 阶段1先例运行时显式披露。

## 3. 数据契约

（字段名修订 2026-08-25：净利增速输出列定名 `netprofit_yoy_growth`——sjltz 为同比
非环比，实施方发现误称，须在内核侧 FundamentalField 枚举铸造前统一。）

- 编译（单季度差分/派生）归 QuantScout：新脚本 compile_fundamentals，从
  data/fundamentals/ 快照归档产出 `data/fundamentals_compiled/{symbol}_fundamentals.csv`
  （symbol=裸 security_code 非 secucode——Symbol 全仓库裸代码约定），表头
  `report_date,notice_date,fetch_date,<最终因子输入值...>`，不折叠 fetch_date 轴，
  不要求预排序（加载侧兜底排序，events.rs 先例）。
- 空字段→None 非 0.0（真实样本已现 xsmll 空值）；Strict/Lenient 照 loader.rs 模式。
- 差分基准期自身被重述的复合效应：编译侧取编译时刻最新快照做基准，已知简化
  显式写入脚本文档（universe 阶段1同类披露）。

## 4. 配置与策略层

- `[data]` 新增 fundamentals_dir / fundamentals_as_of。
- `[[strategy.factors]]` 条目支持 `kind="fundamental"` + `field`（FundamentalField
  名），无 lookback（无窗口概念）。价格/外部两组因子在 FactorCombo 分流，
  共用既有 all_defined 排除规则与 z_scores 合成。
- required_history：纯财报因子贡献 0（预热豁免，写明为合法状态：早期回测日
  候选截面可为空）。summarize_params/schema/PARAM_DISPLAY_ORDER 三处管线打通
  （M27 §4.3 清单）。

## 5. 装配期结构化披露【必须，静默 None 与未配置不可区分】

装配返回并打印：symbols_with_data / symbols_missing_data（交集差集计数，
secucode 命名错误的唯一检测手段）/ records_loaded / earliest_notice_date。

## 6. 覆盖度诚实声明

现有归档最早报告期 2024-09-30——此前任何回测区间财报因子恒 None，是数据
现实非缺陷，验收报告必须注明。有效性结论一律等全市场池（M27 定位声明同适用，
且因覆盖度限制更严格）。

## 7. 验收（七项）

①PIT 红线黄金测试（notice_date 前一日不可见当日可见）；②快照版本选择测试
（双 fetch_date 按 as_of 截点切换）；③空字段/不可解析退化测试；④纯财报因子
required_history=0 预热豁免测试；⑤summarize_params 区分测试（仅 field 不同
必须输出不同）；⑥确定性双跑逐字节；⑦装配披露测试（secucode 错误命名被
missing 计数捕捉）。四关照旧。

## 8. 实现分解

QuantScout 侧：M-QS-1 编译脚本 / M-QS-2 质检+文档（可先行，与 QuantBrew 侧解耦）。
QuantBrew 侧：M-QB-1 core 类型 → M-QB-2 data 加载 → M-QB-3 cli 管线 →
M-QB-4 FactorCombo 分流 → M-QB-5 七项验收（串行，排 #26/阶段3 内核件之后）。
