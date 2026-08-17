# M2 数据契约 v2 的构建工作流

## 概述

本工作流从原始腾讯行情接口出发，产出符合 M2 契约的行情 CSV + 事件表。

## 阶段1：数据抓取（scripts/fetch_ashare.py）

**输入**：腾讯 fqkline 接口（原始行情）

**处理**：
1. 用空复权参数(`fq=""`)获取原始价（day 键）
2. 分年段抓取避免超时（D4 教训）
3. 并行获取 hfq 序列（仅用于事件提取，不直存）
4. 数据完整性校验：年度~240 交易日

**输出**：
- `data/ashare/{symbol}_daily_raw.csv`（原始价OHLC + hfq辅助列）
  
```csv
date,open,high,low,close,volume,amount,hfq_close
2015-01-05,189.62,191.00,188.88,202.52,1234567,250000000,1141.365
```

## 阶段2：事件提取（scripts/extract_events.py，新增）

**输入**：`*_daily_raw.csv`（含原始价+hfq）

**算法**：分层稳健算法（SPEC-M2 §1.3）
1. **宏观分段**：α平滑跳变检测（30日窗口中位数）
2. **段内α估计**：中位数容错 α̂ = median(Δhfq/Δraw)
3. **分红提取**：相对阈值 y_t = D/raw_t > 0.5%
4. **边界事件**：s = α_next/α_prev, D = (β_next - β_prev)/α_prev
5. **外部定锚**：用公司公告修正复合事件参数（D10 教训）

**输出**：`data/ashare/{symbol}_events.csv`

```csv
ex_date,cash_per_share,share_ratio
2015-07-17,4.3740,1.1000
2016-07-01,6.1709,1.0000
```

**质检**：
- 事件表与公司公告对比（600519 已验证 15/16 吻合）
- 负D 或 s<1 拒绝（需外部定锚）

## 阶段3：总回报序列构造（scripts/build_adj_close.py，新增）

**输入**：原始价 + 事件表

**处理**：
```
A_0 = raw_close_0
A_t = A_{t-1} × (raw_close_t × s_t + D_t) / raw_close_{t-1}
```

其中 (s_t, D_t) 来自事件表，无事件日为 (1, 0)。

**质检**：无事件日 adj_return = raw_return（构造性成立）

**输出**：`data/ashare/{symbol}_daily.csv`

```csv
date,open,high,low,close,volume,amount,adj_close
2015-01-05,189.62,191.00,188.88,202.52,1234567,250000000,202.520000
2015-01-20,...,...,...,...,...,...,175.480000
```

## 为什么不直存腾讯 hfq？（D11 教训）

腾讯 hfq 采用仿射复权 adj = α×raw + β，导致：
- β > 0 缓冲垫压缩日收益（真实-2.47% → hfq-2.24%）
- 无事件日也有系统性失真（全样本约1/3天数 >0.1% 偏差）
- 不适合作为总回报序列（与 Lean/zipline 的标准红利再投资口径不符）

自建序列优势：
1. 构造性与事件表自洽
2. 独立于任何复权方法（可切换数据源）
3. 已通过外部公告验证

## 脚本列表

| 脚本 | 功能 | 状态 |
|-----|------|------|
| `scripts/fetch_ashare.py` | 从腾讯接口抓取原始价+hfq | ✅ 已有 |
| `scripts/extract_events.py` | 分层算法提取事件表 | ⏳ 待实现 |
| `scripts/build_adj_close.py` | 总回报序列构造 | ⏳ 待实现 |

## 一键生成脚本（待）

```bash
#!/bin/bash
python3 scripts/fetch_ashare.py 510300 600519
python3 scripts/extract_events.py
python3 scripts/build_adj_close.py
# 输出：data/ashare/{symbol}_daily.csv + events.csv
```

## 验证步骤

1. **数据完整性**：行数 2823（2015-01-05 ~ 2026-08-14）
2. **无事件日日收益**：adj_return = raw_return（精度 <1e-10）
3. **总回报倍数**：与预期分红贡献一致
4. **事件表质检**：与公司公告对比

## 参考文档

- SPEC-M2-增量.md：数据契约定义
- PROCESSING.md D11/D10：失真问题与解决方案
- P2-数据源笔记.md：腾讯接口参数说明
