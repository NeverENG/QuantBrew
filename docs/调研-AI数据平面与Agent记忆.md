# 调研：AI 数据平面与 Agent 记忆

状态：研究结论 v0.1（2026-08-23，供 fable 与实现者阅读）

本文调研 AI/Agent 与数据系统结合的主流做法，回答：我们 M4 的 Context API、
Proposal API、证据图谱应该怎么设计，哪些该借鉴、哪些不该引入。

---

## 1. 结论先行

我们的四层设计（**Agent 提议 → 引擎裁决 → 策略执行 → 账本审计**）与 2026 年
AI 治理主流完全一致：确定性边界、propose→approve、provenance。**不需要把
Mem0/Zep/LangGraph 当核心**，但可以借鉴它们的记忆分类、时间事实建模和
提案审批流。

---

## 2. MCP（Model Context Protocol）

- 核心构件：**Resources**（服务器暴露数据）、**Prompts**（模板）、**Tools**（可调用
  工具）、Client 侧 Sampling/roots；
- 2026-07-28 规范中 **Sampling 与 roots 已标记弃用**（SEP-2577），新实现不要
  建立在它们上面；
- 对我们的启示：
  - Context API 可以按 MCP Resources 形态暴露（`bandb://datasets/...`）；
  - Proposal API 适合做成 Tools 的“受限子集”（只能提交、不能直写）；
  - 不做通用 MCP 服务，只对齐心智。

## 3. Agent 记忆系统对照

| 框架 | 记忆类型 | 特点 | 对我们 |
|---|---|---|---|
| Mem0 | 语义/情节记忆 | 快（p95 ~200ms）、19 种向量后端 | 记忆检索用，但我们不需要托管服务 |
| Zep / Graphiti | **时间事实**（“when did this become true”） | 时态图谱、provenance/lineage | **和我们的 bitemporal 直接呼应**——事实要带生效时间 |
| LangMem / LangGraph Store | 语义/情节/程序性记忆 | 状态 checkpoint、durable execution | 状态机心智一致，但我们自研轻量版 |
| Letta | 可演化 Agent 记忆 | 长期运行 Agent | 研究 agent 场景可参考 |

记忆四分类（行业共识）：**工作记忆**（当前上下文）、**情节记忆**（发生过什么）、
**语义记忆**（事实/知识）、**程序性记忆**（怎么做事/系统提示）。我们的
BanDB 更适合做“语义 + 情节 + 审计”三类，程序性记忆留给 Agent 自身。

## 4. 治理与护栏（最关键的一层）

### 4.1 IBM Governance by Construction

- **Intent Guard**：在推理循环之外拦截越权/危险意图；
- **Tool Approvals**：高风险工具调用前人工确认（HITL）；
- **Tool Guide**：在工具调用边界强制参数合规。

### 4.2 AGP 协议（Open Governance Protocol）

任何有后果的动作前，Agent 必须：

1. **声明意图**（declare intent）；
2. **证明授权**（prove delegated authority）；
3. **通过策略评估**（policy evaluation）；
4. 高风险动作 → **人工批准**（human approval）。

### 4.3 其他共识

- “**不要执行 LLM 的输出**”：LLM 产出 typed actions + 参数，由确定性 verifier
  校验后才执行（`owner_approved=false → DEGRADE`、窗口外 → REJECT）；
- 确定性控制要在模型推理**前后各一道**（guardrail 可能被绕过）；
- 提案/审批工作流（Change Requests）：先 propose → approve → 再 apply，
  审计留痕——与 M31 `--force-rerun` 同纪律。

## 5. 证据溯源（Evidence & Provenance）

- **MAP-Graph**：共享记忆用有向 provenance 图，记录来源/派生/权限；
- **PaperTrail**：claim-evidence 追踪；
- **memory-forest**：可验证本地记忆，原始时间线 + provenance 完整性校验；
- **Zep lineage**：事实删除/失效时，能追溯哪些派生事实要一起失效。

对我们的意义：**证据图谱不是“知识图谱”，是 provenance 图**——每个结论要能
回答“来自哪个数据集版本、哪个实验、哪个判决”，失败时能整链失效。这正是
Factor → Experiment → Strategy → Paper → Review 的关系设计。

## 6. Context Pack（上下文打包）

- 行业共识：**一个查询、一个预算、一个打包答案**；token 预算有限，不能把全量
  塞进 prompt；
- 打包策略：最相关的给全文，其余渐进压缩到一行摘要（progressive compression）；
- 参考实现：`memory-token`（MCP + propose/confirm/reject + token-budget pack）；
- 对我们的设计：Context API 返回**确定性、版本化的 context pack**（数据集目录、
  测过哪些因子、最近判决、策略状态、风控红线），带预算和引用，不返回全量。

## 7. 向量库（辅助检索，不是核心）

| 库 | 定位 | 结论 |
|---|---|---|
| Qdrant | 自托管性能最好（HNSW + payload 过滤） | 若做 embedding 辅助检索可选 |
| pgvector | Postgres 内嵌，<5000 万向量 | 已在用 PG 时可选 |
| Milvus | 十亿级分布式 | 我们不需要 |
| Chroma | 本地轻量 | 原型可用 |

关键判断：**因子相似度是确定性计算（收益相关性 >0.7），不是 embedding 相似度**；
向量检索只用于“自然语言回忆历史实验”这类辅助场景，且必须是旁路索引，
不能成为真相源。

## 8. LangGraph 对照（我们为什么自研轻量版）

LangGraph 的要点：Agent 是状态机、节点是函数、边是转移、**每步 checkpoint 到
持久化存储**，支持暂停/恢复/回滚/HITL。

这和我们 Job 控制面的 reconcile + 事件账本同构，但：

- 我们是量化系统，执行必须确定性、可重放、可审计——通用 Agent 编排是过度设计；
- 自研轻量版（spec/status/events + reconcile）能满足全部需求，且不引入大依赖。

## 9. 设计映射（M4 落地建议）

| 我们的接口 | 借鉴来源 | 要点 |
|---|---|---|
| Context API | MCP Resources + memory-token context pack | 确定性、版本化、带 token 预算和引用 |
| Proposal API | AGP + typed actions + verifier | Agent 只能声明意图，引擎做授权/策略/裁决 |
| 人工审批 | Tool Approvals / Change Requests | 高风险提案必须 approve，留痕 |
| 证据图谱 | MAP-Graph / PaperTrail | provenance 图，结论可追溯到数据集版本 |
| 时间事实 | Zep/Graphiti | 每个事实带“何时为真”（bitemporal） |
| 相似度去重 | 因子收益相关性（非向量） | >0.7 打 suspect_duplicate |

## 10. 结论

1. 我们的“Agent 提议 → 引擎裁决”设计是 2026 年 AI 治理主流，方向被验证；
2. 不需要引入 Mem0/Zep/LangGraph/向量库作为核心；借鉴其概念即可；
3. M4 的关键是把 **ContextPack / Proposal / Verdict / EvidenceGraph** 四个对象
   变成 BanDB 的一等对象，全部走版本化 + 审计。
