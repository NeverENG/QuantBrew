# 方案：研究员 Agent（文件驱动过渡版，§6.10a）

状态：已裁决（协调者，2026-08-25，设计评估全案采纳）。与 §6.10 原设计的关系：
服务器/ClickHouse 就位前的过渡版——证据装配读归档文件而非查数仓；三段式
（探索/假设/判决）、探索税、假设血统继承不变。M31 实验台为其标准插座
（"人类假设与 Agent 假设走同一入口"）。

## 核心裁决

1. **MVP 生成机制=单 LLM + 确定性 critic**，不上多智能体辩论——
   validate_hypothesis_spec 本身就是不会幻觉的硬裁判（结构校验+based_on
   白名单+语义查重三级确定性过滤）；辩论文献正反证据并存（偏见趋同风险），
   列二期且须设计怀疑者评分独立性。
2. **两阶段提案**：轻量提案对象（人类可审，含 hypothesis_statement/
   rationale[based_on]/lineage/expected 类型化预期/pool_id 引用预置池——
   LLM 禁自拼标的清单）→ 批准后才编译完整 hypothesis.toml 喂实验台。
3. **semantic_key 独立查重**：规范化(kind+factors+params+pool+协议)哈希，
   **不含数据集指纹**（解决 M31 指纹换日期不查重的盲区），与 M31 账本平行。
4. **证据三层分级**：一等=registry 判决/二等=DEVELOPMENT §6.x 人工转录卡
   kernel_findings.jsonl（禁 NLP 自动抽取防幻觉入证据层）/三等=诊断层
   （强制 tier 标记+"诊断非判决"提示）。**不可作证据**：自家历史提案文本
   （防自证循环）、scratchpad 临时产物、未就绪的复盘器占位。
5. **裁决门**：data/research_proposals/{date}.json 三态归档
   （proposals/abstained/invalid，照 P3 已验证模式）；approve/reject 落盘
   留痕，reject 理由进下轮 recent_rejections（负反馈）；批准与实验执行
   保持人工/协调者触发——研究员无自动执行权。
6. **防自欺条款**：配额耗尽即停；查重拦截不占配额但记 dedup_intercepts
   入档；判据字段（TIER_WATCH_P_MIN/α/grid 上限）物理不在 schema 内；
   "全部提案被拒/弃权"是合法周报。
7. **探索税口径缺口如实留档**：M31 只对真执行的实验计数，提了没批的不留痕
   ——MVP 用披露缓解（每轮记 round_proposal_count/rejected_count），
   根治待 SPEC-M31 修订，二期裁决。

## 文件契约

QuantScout: scout/research/{evidence,pools,propose,validate,archive}.py +
data/research_proposals/ + semantic_index.jsonl + data/kernel_findings.jsonl。
QuantBrew: configs/research_proposals/{id}.toml + experiments/verdicts/{id}.json。
跨系统零代码依赖，单向写。

## MVP 范围（实现任务书）

evidence/pools（首个池=amihud_gate2 109 只）/propose（mock+real 同接口）/
validate 三级过滤/archive 三态/scout research + research decide CLI。
转录卡首批：§6.18/§6.20/§6.21/§6.24/§6.25。
二期：辩论形态、CH SQL 探索段、近似变体查重（结构化参数距离）、探索税
账本粒度修订、自动编译执行。

## 风险留档

近似变体查重盲区（精确哈希绕得过，MVP 靠 recent_rejections 提示,不可靠）；
kernel_findings 转录维护漂移（协调者流程纪律:每次 §6.x 新增判决级发现同步
转录）；池静态清单与 data/ashare 失同步=快速失败需清晰报错。
