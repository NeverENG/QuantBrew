# 调研：BanDB 架构调整 —— 五层分层与 Node 门面

状态：研究结论 v0.1（2026-08-23，供 fable 与实现者阅读）

本文是“调研驱动架构调整”的第一份产出。结论来自对 NautilusTrader、vn.py、
QuantConnect Lean、kdb+ tick、DolphinDB 的分层方式调研；本文只给设计，不给代码。

---

## 1. 当前问题（为什么调整）

1. **传输层认识业务路由**：`bannet.Server` 的 API 是 `AddRouter/AddRouterV2`，
   Router 是业务概念，传输层不应该知道它；
2. **main 函数当胶水**：`cmd/ban-server` 手工创建 KVServer、Router、Filter、
   投递、HA、metrics，全部拼在一起——成熟系统的 main 只做启动；
3. **未来层没有落点**：时态内核、schema registry、Job 控制面、AI 数据平面
   不知道挂在哪一层。

## 2. 市场系统的共性（调研结论）

| 系统 | 分层方式 | 值得吸收的点 |
|---|---|---|
| NautilusTrader | TradingNode 编排 + MessageBus + ports & adapters；依赖方向向内 | 一个 Node 门面收口全部装配；传输与业务通过接口解耦 |
| vn.py | Gateway → MainEngine/EventEngine → App 三层 | 底层只做适配，中层统一管理，上层不碰底层 |
| QuantConnect Lean | Engine + 各 IHandler 接口装配 | 传输/消息只暴露 Handler 接口，实现由服务层注入 |
| kdb+ tick | TP（写日志+发布）→ RDB（实时）→ HDB（历史） | 写入/日志/历史/投递四个角色分开命名 |
| DolphinDB | 批流一体 + 控制器/存储分层 | 一套内核、多种入口，入口层不做业务拼装 |

## 3. 目标架构（五层，依赖方向向内）

```
cmd/ban-server（bootstrap，10 行内：加载配置 → Node.Serve()）
        │
service.Node（门面：装配 KVServer/Router/RouterV2/Filter/投递/HA/metrics，
             对外只暴露 Serve/Stop/Addr；生命周期唯一持有者）
        │
┌───────┴─────────────────────────────────────────┐
│ bannet（传输层）：帧、连接、协商、生命周期回调      │
│   只暴露 Handler / HandlerV2 接口，不认识 Router   │
├─────────────────────────────────────────────────┤
│ service（协议语义层）：Router/RouterV2 把请求翻译  │
│   成 Command；Filter 做 schema 校验/脱敏           │
├─────────────────────────────────────────────────┤
│ domain（纯语义层）：temporal / schema / jobs /    │
│   ai-plane 的规则与状态机，零 IO、零传输依赖        │
├─────────────────────────────────────────────────┤
│ storage + delivery：WAL / LSM / 版本化 / 投递      │
└─────────────────────────────────────────────────┘
```

依赖规则：**cmd → service.Node → {bannet, storage, delivery, domain}；
bannet 永远不 import service**。

## 4. 关键设计决策（建议）

### D1. 传输层只暴露 Handler

- `bannet` 提供 `AddHandler(msgID, Handler)` / `AddHandlerV2(HandlerV2)`；
- `Router` 从网络层 API 中消失，变成 service 内部实现细节；
- 理由：传输层可单独测试、可替换实现（TCP/gRPC/Unix socket），业务层可独立演进。

### D2. service.Node 收口装配

- Node 内部完成：KVServer 启动、Router/RouterV2 注册、Filter 挂载、
  投递启动、健康检查、指标日志；
- main 不再碰任何一个组件；
- 理由：启动顺序、依赖关系、生命周期只有一处（Nautilus TradingNode / vn.py
  MainEngine 的同一套路）。

### D3. 数据流心智对齐 kdb+

显式命名 BanDB 的数据流角色：

| BanDB 组件 | kdb+ 对应角色 | 职责 |
|---|---|---|
| BANLV 写入 | Tickerplant（TP） | 摄入入口，先记账再落库 |
| WAL | TP 日志 | 崩溃恢复的唯一重放源 |
| LSM + 版本 | HDB（历史库） | 不可变历史 + as-of 查询 |
| 投递（File/ClickHouse） | 订阅者 | 下游导出物，不做真相源 |

这套心智直接回答“为什么 WAL 要 fsync、为什么版本不能覆盖”。

### D4. 确定性边界

- 审计与时态路径**不读系统时钟**；
- `write_nanos` 由生产者显式携带（NOTICE_DATE、归档 fetch 时刻等）；
- 服务端只负责排序与版本，不产生时间；
- 理由：as-of 语义的确定性来源；与 QuantBrew“内核不依赖系统时钟”红线一致。

### D5. 未来层挂点

- Job 控制面（M3）与 AI 数据平面（M4）作为 **service.Node 之上的应用层**；
- 不塞进传输层、不塞进存储层；
- 理由：加应用层时核心五层一行不改（vn.py App 层同构）。

## 5. 调整顺序（路线，非代码）

1. 先立架构边界（本文 + Job spec 文档）；
2. 再收口 Node：把 main 里的装配搬进 service.Node，行为不变；
3. 再改 bannet API 语义：`AddRouter → AddHandler`，同步文档与测试；
4. 再挂 domain：temporal → schema registry → 版本化存储（M0→M1）；
5. 最后应用层：Job 控制面（M3）、AI 数据平面（M4）。

## 6. 风险与权衡

- **改名成本**：`AddHandler` 会触碰现有测试与协议文档，放在 Node 收口之后做；
- **Node 收口**：短期是搬代码，不改行为，收益是架构正确性；
- **依赖策略**：干净优先，库可用——核心语义手写，外围复杂件可上库。

## 7. 开放问题

- bannet 的 v1/v2 Handler 是否合并成一个接口（v1 按 msgID 分派、v2 按 opcode
  分派），还是保持两个；
- Node 是否同时提供嵌入 API（库模式）与独立进程模式（server 模式）；
- 健康检查/metrics 是否也收进 Node，还是留在外部注入。
