# 改名影响清单：ChronoBrew / KairosFlux / Kair / BrewCli

状态：研究结论 v0.1（2026-08-23，供 fable 与实现者阅读）

本文档列出从旧名（QuantBrew/QuantScout/BanDB/BANLV/qb-*）迁移到新品牌
（ChronoBrew/KairosFlux/Kair/BrewCli）的全部影响面，按“立即改 / 开源前改 / 保留”
三档分类，并给出迁移顺序与验收标准。

---

## 1. 命名决策定稿

| 角色 | 旧名 | 新名 | 备注 |
|---|---|---|---|
| 开源组织 | — | **ChronoBrew**（辰酿） | GitHub org |
| 时态数据流引擎 | BanDB | **KairosFlux** | repo：`ChronoBrew/KairosFlux` |
| 引擎协议 | BANLV / bannet | **Kair** | 协议品牌名；线格式不变 |
| 数据侦察 | QuantScout | **ChronoScout** | repo：`ChronoBrew/ChronoScout` |
| 回测内核 | QuantBrew | **QuantBrew**（保留） | repo：`ChronoBrew/QuantBrew` |
| CLI/API | `qb-cli` / `quantbrew` | **BrewCli** / `brew-cli`，命令 **`qb`** | 命令名见 §5 风险提示 |
| 内核 crate | `qb-core` 等 | `brew-core` 等 | Cargo 包名必须小写 |

## 2. 三档策略

### Tier 1：现在改（品牌/文档/仓库层）

- GitHub 组织 `ChronoBrew`，仓库名 `KairosFlux` / `QuantScout` / `QuantBrew`；
- README 标题与项目描述；
- 新调研/方案文档中 BanDB 的称呼；
- 对外品牌叙事（辰酿 / 时机 / Kair 协议）。

### Tier 2：开源前一次性迁移（代码/契约/部署层）

按 §4 的明细执行；**改一次到位，不要中途改两遍**。

### Tier 3：保留不动

- 历史数据归档（`data/**` 里 JSON/CSV 正文中的旧名是事实，不改写）；
- 历史文档（`docs/iteration-*`、`docs-step/` 记录的是当时决策，保留原名）；
- `paper_ledger*` 目录名与台账格式（运行时数据，与品牌无关）；
- 数据文件格式与 JSON 字段（`report.json`、`ledger.jsonl`、快照 CSV 等）——
  这些是跨系统契约，改名会破坏兼容；
- git 历史中的旧名（GitHub 重命名/转移自带重定向）。

## 3. 改名映射总表

| 旧 | 新 | 类型 |
|---|---|---|
| `BanDB`（产品名） | `KairosFlux` | Tier 1/2 |
| `BANLV`（协议名） | `Kair` | Tier 2 |
| `bannet`（Go 包） | `kairnet`（或 `kair`） | Tier 2 |
| `github.com/NeverENG/BanDB` | `github.com/ChronoBrew/KairosFlux` | Tier 2 |
| `cmd/ban-server` | `cmd/kairosflux-server` | Tier 2 |
| `cmd/ban-cli` | `cmd/kairosflux-cli` | Tier 2 |
| `client/python/bandb_client.py` | `client/python/kairosflux_client.py` | Tier 2 |
| `BANDB_ADDR` / `BANDB_CLIENT_PATH` | `KAIROSFLUX_ADDR` / `KAIROSFLUX_CLIENT_PATH` | Tier 2 |
| `com.quantbrew.paper-daily` | `com.chronobrew.brew-daily` | Tier 2 |
| `com.quantscout.scout-daily` | `com.chronobrew.scout-daily` | Tier 2 |
| `qb-cli` / `quantbrew` | `brew-cli`（包名）/ `qb`（命令名） | Tier 2 |
| `qb-core` / `qb-data` / `qb-engine` / `qb-strategies` / `qb-report` / `qb-testkit` | `brew-core` / `brew-data` / `brew-engine` / `brew-strategies` / `brew-report` / `brew-testkit` | Tier 2 |
| `QuantScout`（产品名） | `ChronoScout` | Tier 1 |
| `scout`（Python 包/CLI） | 保留（可选 `chronoscout`） | Tier 3 |

## 4. 分仓库明细

### 4.1 QuantBrew（内核）

| 位置 | 改动 |
|---|---|
| `Cargo.toml` workspace | members：`qb-*` → `brew-*` |
| `crates/*/Cargo.toml` | 包名与依赖名同步 |
| `crates/*/src/**`、`tests/**` | `use qb_*` → `use brew_*`；字符串里的 `qb-` 命令 |
| `crates/qb-cli` | 目录名 → `crates/brew-cli`；`[[bin]] name` → `qb`（命令名，不冲突） |
| `Cargo.lock` | 重新生成（不手改） |
| `README.md` / `DEVELOPMENT.md` / `CLAUDE.md` | `cargo run -p qb-cli` → `cargo run -p brew-cli` 或 `brew` |
| `docs/**` | 命令示例与 crate 名 |
| `configs/**` 注释 | `quantbrew` 命令字样 |
| `scripts/deploy*.sh`、`paper_daily.sh`、`evaluate_and_notify.sh` | `quantbrew` 二进制路径与 `QUANTBREW_BIN` 默认值 |
| `scripts/paper_notify.py` | 无品牌依赖，可不动 |
| `.github/workflows/*` | `cargo run -p qb-cli` 等 |

### 4.2 QuantScout（侦察）

| 位置 | 改动 |
|---|---|
| 仓库名 | `QuantScout` → `ChronoScout`（GitHub 转移/重命名） |
| `README.md` / `docs/PRD-选股侦察.md` / `docs/数据源笔记.md` | 产品名与 BanDB 引用 |
| `scout/export_bandb.py` | `BANDB_ADDR`/`BANDB_CLIENT_PATH`/`bandb_client` → `KAIROSFLUX_*`/`kairosflux_client` |
| `tests/test_export_bandb.py` | 同上 |
| `scripts/scout_daily.sh` | `BANDB_WARNING`/`BANDB_ADDR` → `KAIROSFLUX_*` |
| `docs/BanDB导出.md` | 标题与内容 → `KairosFlux导出.md` |
| `scripts/com.quantscout.scout-daily.plist.template` | label → `com.chronobrew.scout-daily` |
| `data/**` 归档 | **不改**（Tier 3） |

### 4.3 BanDB → KairosFlux（引擎）

| 位置 | 改动 |
|---|---|
| `go.mod` | module → `github.com/ChronoBrew/KairosFlux`；全部 import 同步（机械替换） |
| `bannet/**` | 包名 → `kairnet`（或 `kair`）；全部 import 与测试 |
| `docs/BANLV-协议规范.md` | → `docs/Kair-协议规范.md`（内容里的 BANLV → Kair） |
| `docs/rfc/BANLV-2.md` | → `docs/rfc/Kair-2.md` |
| `docs/banlv/vectors*.json` | 目录/文件改名 → `docs/kair/`；**文件字节不变**（线格式未变） |
| `client/python/bandb_client.py` | → `kairosflux_client.py`；`test_bandb_client*.py` 同步 |
| `cmd/ban-*` | → `cmd/kairosflux-*` |
| `README.md` / `README.zh-CN.md` | 产品名/协议名 |
| `.github/workflows/bangd-review.yml` | 文件改名 + 内部引用 |
| `config/config.json` | `Name` 字段 → `"KairosFlux"` |
| `docs/iteration-*`、`docs/research/*`、`docs-step/*` | **保留原文**（Tier 3），仅新文档用新名 |
| `internal/temporal`、`internal/metrics`、`proto`、`storage`、`service` | 仅 module path 前缀变化；包名/标识符可不动 |

## 5. 关键风险提示

1. **命令名定为 `qb`**：避免 `brew` 与 macOS Homebrew 冲突，也保留 QuantBrew
   的血统。Cargo 包名仍为小写 `brew-cli`，`[[bin]] name = "qb"`；品牌显示名
   叫 **BrewCli**，命令叫 **`qb`**（旧命令 `quantbrew` 同步迁移为 `qb`）。
2. **协议改名不改线格式**：Kair 只是 BANLV 的品牌名；帧格式、opcode、
   `PUT/GET/SCAN` 消息 ID、测试向量字节**全部不变**——改名不破坏已部署客户端；
   `bannet` → `kairnet` 只是 Go 包名，wire 兼容。
3. **Cargo 包名必须小写**：展示用 `BrewCli`，包名用 `brew-cli`。
4. **历史数据不重写**：`data/**` 归档与旧日志中的旧名是当时的事实，改写等于
   篡改审计轨迹。
5. **历史文档不重写**：`docs/iteration-*` 记录的是“BanDB 时代”的决策，保留
   原名反而更诚实；新文档从今天起用新名。

## 6. 迁移顺序

1. **Tier 1**：GitHub 组织/仓库名 + README + 组织 profile；
2. **Tier 2a（Rust）**：crate 改名 + import + 脚本命令 → `cargo build/test` 全绿；
3. **Tier 2b（Go）**：module path + 包名 + cmd/client 改名 → `go build/test ./...` 全绿；
4. **Tier 2c（协议品牌）**：BANLV → Kair 的文档/向量文件改名（字节不变）→
   跨语言向量测试全绿；
5. **Tier 2d（部署）**：环境变量、plist、CI、脚本；
6. **Tier 3**：明确保留清单，写进仓库 README 的“历史名称”说明。

## 7. 验收标准

- `rg` 旧名只剩 Tier 3 允许项（数据归档、历史文档、git 历史）；
- `cargo test --workspace` 全绿；
- `go test ./...` 全绿（含跨语言向量）；
- QuantScout 测试全绿，`export-bandb` 指向 `KAIROSFLUX_ADDR` 后与 KairosFlux 互通；
- GitHub 旧地址自动重定向，README 徽章/链接可用。
