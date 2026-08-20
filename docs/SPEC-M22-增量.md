# SPEC-M22 增量：使用性优化（CLI 人体工学）

状态：已裁决（协调者，2026-08-20，用户方向"内核性能没问题，使用需要更好优化"）。
依据是真实使用摩擦，不是推测：M21 资金敏感性扫描中，为了改一个 initial_cash，
操作方是复制 5 份配置 + 手改数据路径为绝对路径 + 手写 python 逐字段挖 JSON 对比。

## 1. `--set` 配置覆盖（run / walkforward）

```
quantbrew run configs/momentum_10.toml --set engine.initial_cash=50000 --out r.json
quantbrew walkforward cfg.toml --set engine.initial_cash=100000 --set strategy.top_k=2
```

- 语法：`--set 点路径=值`，可重复。点路径按 TOML 结构寻址（engine.initial_cash、
  strategy.top_k、strategy.grid.3.lookback 数组下标寻址）。
- 语义：**加载 TOML → 应用覆盖 → 走既有校验**。覆盖后的配置与"手工编辑出同样内容
  的文件"必须产生逐字节相同的 report.json（确定性口径不变）。值的类型由目标字段
  的既有类型决定（解析失败/路径不存在 → 结构化 ConfigError，报字段名/非法值，
  沿用 qb-core::ConfigError 惯例，不 panic）。
- 参数指纹：若被覆盖的配置参与参数指纹/library 记录，指纹必须基于**覆盖后**的
  最终配置计算（指纹反映真实跑的东西，不是文件原文）。
- 范围：只加给 run 与 walkforward。**paper 子命令明确不加**——台账是持续记账，
  临时覆盖会造成台账与配置文件脱节的静默漂移，属违反对账纪律的使用方式。
- 相对数据路径问题随之消解：不再需要复制配置文件，路径仍按现状相对 CWD 解析，
  行为不变（明确不做 config-relative 改造：存量 configs/*.toml 全部依赖
  CWD-relative，改解析基准会全量破坏，收益却已被 --set 覆盖）。

## 2. `compare` 子命令（两份报告并排对比）

```
quantbrew compare a.json b.json            # 两份 run 的 report.json
quantbrew compare wf_a.json wf_b.json      # 两份 walkforward 输出
```

- 自动识别输入是 run 报告还是 walkforward 输出（按结构特征，不靠文件名）。
- 输出对齐表格：关键指标（总收益/年化/Sharpe/最大回撤/年化超额/费用/成交笔数/
  换手/平均持仓/拒单分类合计）逐行并排 + Δ 列。walkforward 额外给逐窗
  selected_grid_index 一致性统计（X/N 窗一致）。
- 输出确定性：同两份输入两次运行输出逐字节相同（浮点格式化用固定精度）。
- 缺字段容错：老版本报告缺 rejections_by_reason 等新字段时显示"—"，不报错
  （serde(default) 已保证可反序列化）。
- 只读消费两份 JSON，不落任何文件（表格打终端；可选 --out 落 JSON 结构化对比，
  供 agent 消费）。

## 3. 明确不做

- 不加 sweep/矩阵扫描子命令：`--set` + shell 循环已覆盖，多一层编排是过度设计。
- 不动 paper 子命令的任何使用方式（对账纪律优先于便利）。
- 不改数据路径解析基准（理由见 §1 末条）。

## 4. 验收

1. fmt/build/test/clippy 四关 exit 0（fmt 是 CI 第一关，勿漏）。
2. 确定性：`--set` 出的 report.json 与手工编辑等价配置文件跑出的逐字节相同；
   compare 同输入双跑逐字节相同。
3. 错误路径测试：--set 路径不存在 / 类型不符 / paper 上使用 --set（应拒绝）。
4. compare 用今天 scratchpad 里真实的 postm21_50k.json vs wf_50k.json 走一遍
   实战验证（walkforward 对比含选参一致性统计），输出样例贴进报告。
