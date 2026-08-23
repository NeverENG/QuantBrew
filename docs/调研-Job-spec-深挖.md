# 调研：Job Spec 深挖 —— BanDB 声明式控制面

状态：研究结论 v0.1（2026-08-23，供 fable 与实现者阅读）

本文深挖“类 K8s Job 的本地化声明式任务”设计：保留 K8s Job/Argo 的心智模型，
但不用 K8s，把 spec/status/events 直接长在 BanDB 键空间上。本文只给设计与
规则，不给实现代码。

---

## 1. 定位与心智模型

BanDB 的控制面用三个键表达一个 Job 的完整生命周期：

```
job:spec:{name}            期望状态（声明式 spec，apply 写入）
job:status:{name}          观测状态（phase/last_run/retry/verdict）
job:events:{name}:v{seq}   事件账本（每次执行一条，走时态内核版本语义）
```

心智模型：

- spec 是“想要什么”（desired state）；
- status 是“现在是什么”（observed state）；
- events 是“发生过什么”（audit trail）；
- status 是 events 的重放函数：任何时刻都可以从事件账本重建出当时的 status；
- 这与 k8s 的 etcd/API server、Controller、Events 三元组一一对应，只是没有
  分布式控制面。

## 2. 对象模型（v1）

### 2.1 kind 枚举

| kind | 用途 | 示例 |
|---|---|---|
| `IngestJob` | 采集/入库 | daily_snapshot |
| `ComputeJob` | 确定性计算（回测/因子/实验） | amihud_gate_v2 |
| `ExportJob` | 导出（Parquet/ClickHouse/CSV） | export_to_parquet |
| `NotifyJob` | 通知（飞书/webhook） | daily_brief |

v1 不引入 `PipelineJob`：DAG 用 `dependsOn` 表达，保持对象种类最小。

### 2.2 Spec（期望状态）字段草案

```json
{
  "apiVersion": "bandb/v1",
  "kind": "IngestJob",
  "metadata": {
    "name": "daily_snapshot",
    "fingerprint": "sha256:...",
    "labels": { "domain": "quantscout" }
  },
  "spec": {
    "schedule": { "type": "weekday", "hour": 16, "minute": 35 },
    "dependsOn": ["universe_ready"],
    "steps": [
      {
        "id": "snapshot",
        "exec": { "command": ["python3", "-m", "scout.cli", "snapshot", "--fetch", "--force"] },
        "timeoutSeconds": 600
      }
    ],
    "idempotency": { "key": "by_trading_date", "field": "date" },
    "validation": { "schema": "snapshot.v2", "minRows": 5000, "coverage": 0.99 },
    "retry": { "max": 3, "backoffSeconds": 60, "multiplier": 2 },
    "notify": { "channels": ["feishu"], "on": ["failure", "success"] },
    "deadlineSeconds": 1800
  }
}
```

字段说明：

- `schedule`：`weekday HH:MM` / `every N seconds` / `once` / `manual`；
  v1 先支持简单表达式，完整 cron 表达式是开放问题（见 §11）；
- `dependsOn`：前置 Job 名称列表，全部成功才触发；
- `steps`：顺序执行的步骤，任一失败即终止本轮；
- `idempotency`：决定“这次运行是否已经做过”，命中则 Skipped；
- `validation`：产出物落库前的结构校验（引用 schema registry）；
- `retry`：失败重试与退避；
- `notify`：结果通知；
- `deadlineSeconds`：本轮总时限。

### 2.3 Status（观测状态）字段草案

```json
{
  "name": "daily_snapshot",
  "phase": "Succeeded",
  "observedGeneration": 7,
  "lastRun": {
    "startedAt": "2026-08-23T16:35:01+08:00",
    "finishedAt": "2026-08-23T16:36:20+08:00",
    "exitCode": 0,
    "verdict": { "rows": 5244, "rejected": 0, "skippedIncomplete": 0 },
    "inputFingerprint": "sha256:...",
    "outputFingerprint": "sha256:...",
    "artifactRefs": ["dataset:snapshot:2026-08-23:v3"]
  },
  "retryCount": 0,
  "eventsCount": 12,
  "condition": { "type": "Ready", "reason": "" }
}
```

## 3. Reconcile 循环语义（状态机）

单进程 reconcile loop 每个 tick 做：

1. **扫描**：读取全部 `job:spec` 与对应 `job:status`；
2. **依赖检查**：`dependsOn` 中所有 Job 是否 `Succeeded`/`Skipped`；
   - 任一 `Failed` → 本 Job 置 `Blocked`（原因：依赖失败），不执行；
   - 依赖未完成 → 保持 `Pending`；
3. **触发检查**：schedule 到点 / manual apply / 依赖刚完成；
4. **幂等检查**：按 `idempotency.key` 查历史事件，命中成功记录 → `Skipped`，
   写事件与原因（`--force` 可覆盖，必须留痕，参考 M31 `--force-rerun`）；
5. **执行**：顺序跑 steps，收集退出码、输出摘要、产物引用；
6. **记账**：先写 `job:events:{name}:v{seq}`（输入指纹/输出指纹/退出码/耗时），
   再更新 `job:status`（崩溃时 status 可从 events 重建）；
7. **失败处理**：step 失败 → 按 retry 退避重试 → 超限转 `Failed` → 通知。

状态转换：

```
Pending ──触发──► Running ──成功──► Succeeded
   │                │  └──幂等命中──► Skipped
   │                ├──失败+重试──► Running
   │                ├──失败+超限──► Failed
   └──依赖失败──────► Blocked
```

## 4. 与 K8s Job 的对照

| K8s | BanDB 本地化 |
|---|---|
| etcd + API Server | `job:spec` / `job:status` 键 |
| CRD 定义 | schema registry（contracts） |
| Controller | 单进程 reconcile loop |
| Pod | step executor（os/exec / BANLV / HTTP） |
| Job Status | `job:status` 对象 |
| Events | `job:events` 版本账本 |
| CronJob | `schedule` 字段 |
| 未来分布式 | 同一 spec 映射 Argo/KubeRay，只换 executor |

## 5. 调度与依赖

- v1 调度器：手写 `weekday HH:MM` / `every N` / `once` / `manual`；
  完整 cron 表达式解析若手写成本高，可上成熟库（干净优先，库可用）；
- DAG：`dependsOn` 列表 + 拓扑排序；循环依赖在 apply 校验时拒绝；
- 触发条件：schedule 与 dependencies **同时满足**才运行；
- `manual`：忽略 schedule，apply 即触发一次。

## 6. 执行器（Executor）抽象

| Executor | 用途 | 输出 |
|---|---|---|
| `LocalExec` | 调 scout/quantbrew 子进程 | exitCode + stdout/stderr 尾部 |
| `BandbExec` | BANLV 读写数据集 | 数据集版本引用 |
| `HttpExec` | webhook/外部服务 | HTTP 状态码 |

确定性要求：

- 每个 step 的环境变量必须显式声明，不依赖隐式全局环境；
- 输入指纹 = hash(spec + 输入数据集版本 + 参数)；
- 输出指纹 = 结果摘要（行数/拒数/产物引用）。

## 7. 幂等与指纹

- `idempotency.key` 决定“这次运行是否已做过”：
  - `by_trading_date`：同交易日已成功 → Skipped；
  - `by_fingerprint`：同输入指纹已成功 → Skipped；
- `force` 覆盖必须写事件（谁、何时、为什么），与 M31 `--force-rerun` 同纪律；
- 事件账本支持 as-of 查询：“这个 Job 在某时刻的状态是什么”。

## 8. 与 temporal / 审计的关系

- `job:events:{name}:v{seq}` 使用 temporal 的版本键语义；
- `job:status` 是 events 的重放函数：可用 REPLAY_FINGERPRINT 校验 status 没被
  篡改；
- 所有运行记录 append-only；M31 实验指纹天然可落成 `ComputeJob` 的事件；
- Agent 只能通过 `Proposal` 创建/修改 Job spec，不能直接写 status/events。

## 9. 首批 Job（示例定义）

### 9.1 scout_daily

- steps：universe --fetch → snapshot --fetch → screen → export-bandb；
- idempotency：`by_trading_date`；
- notify：成功/失败都推飞书；
- 对应现状 `scripts/scout_daily.sh`。

### 9.2 paper_daily

- dependsOn：`scout_daily`（保证快照先入库）；
- steps：daily_update → quantbrew paper step → 台账对账 → notify；
- idempotency：`by_trading_date`；
- 对应现状 `scripts/paper_daily.sh` + 对账逻辑。

### 9.3 evaluate_and_notify

- dependsOn：`scout_daily`；
- steps：quantbrew evaluate → 通知裁决表；
- 对应现状 `scripts/evaluate_and_notify.sh`。

## 10. 验收标准

- 同一 Job 重跑 N 次，事件账本与 status 一致（幂等）；
- 依赖 DAG 顺序正确，循环依赖被拒绝；
- 失败自动重试、退避、超限告警；
- 从 events 重放出的 status 与当前 status 指纹一致；
- 不引入 k8s/Ray；分布式信号出现前不做分布式调度；
- 与现有 shell 脚本输出等价（迁移期双跑对照）。

## 11. 开放问题（留给 fable 与实现者）

1. `schedule` 是否支持完整 cron 表达式（决定手写解析 vs 上库）；
2. steps 是否需要并行（v1 建议顺序执行）；
3. Job 间产物传递：`artifactRefs` 的引用格式（`dataset:name:date:v{seq}`）；
4. status 与 events 的写入原子性：先 events 后 status 是否足够，还是需要
   “同一 WAL 批次”保证；
5. `Blocked` 的解除条件：依赖 Failed 后是否需要人工确认还是自动重试；
6. Job 的删除语义：软删除（墓碑）还是硬删除（审计账本不允许）。
