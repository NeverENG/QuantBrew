# SPEC-M13 增量契约：Linux 服务器部署 + webhook 配置 CLI

## 1. `scripts/deploy.sh`（Linux 一键部署）

目标机：任意主流发行版（Ubuntu/Debian 优先测试语法兼容），普通用户运行，幂等可重跑。

```
用法: ./deploy.sh [--repo-dir ~/quant] [--skip-data-sync]
```

步骤（每步失败显式退出并说明）：
1. 前置检查：git/curl/python3 存在；rustup 不存在则安装（官方脚本,提示用户确认）；
   **数据源可达性探测**：curl 腾讯行情接口一次,不通则大字警告（海外 IP 风险）并退出
   （--force-deploy 可跳过）。
2. 拉取双仓库（QuantBrew + QuantScout;远端未配置时提示先建远端或用 --local-src 从
   本机 rsync——两种模式都支持,本机模式打印所需的 rsync 命令模板即可,不强做）。
3. `cargo build --release -p qb-cli`。
4. 台账与数据迁移：data/ 走 git（已入库）；paper_ledger*/ 提示用 rsync 命令模板迁移,
   或跳过（新机重新 init,文档说明两者差别：迁移=计时延续,重建=计时重数）。
5. .env/notify_config.json：检测缺失则打印模板与放置路径,**不自动生成含密钥文件**。
6. cron 安装：写入 crontab（16:20 scout_daily、16:40 paper_daily,工作日）,
   先展示将写入的行,确认后安装（--yes 跳过确认）;幂等（重复运行不重复添加）。
7. 完成自检：quantbrew --version、scout universe 读归档、paper status。

macOS 上无法完整测试 Linux 行为——用 bash 严格模式（set -euo pipefail）+ shellcheck
干净（如本机有）+ 明确标注"Linux 目标,macOS 上仅语法验证"。避免 bash4+ 特性
（服务器可能是老 bash）。

## 2. `quantbrew notify` 子命令（webhook 配置管理）

```
quantbrew notify set --type feishu|dingtalk|bark|generic --url <URL> [--secret <S>]
quantbrew notify show          # 显示当前配置（url 打码显示后 8 位,secret 全打码）
quantbrew notify test          # 发一条测试消息（子进程调 scripts/paper_notify.py）
quantbrew notify off           # 删除配置（确认后）
```

- 写 scripts/notify_config.json（与 paper_notify.py 既有约定一致）;写前校验 type 枚举、
  url 以 http(s) 开头;文件权限 600。
- `test` 走子进程调 python3 paper_notify.py（与 add-symbol 同范式,Rust 侧不做 HTTP）;
  无 python3/无配置时错误信息友好（含下一步建议,M5.5 风格）。
- secret/url 永不完整出现在 stdout/日志;show 打码。
- 测试：set→show 打码断言、非法 type/url 负例、off 幂等、test 在无配置时的报错文案。

## 3. 红线

既有命令零回归、clippy 干净、README 新增"服务器部署"与"notify" 两节、验证附实测输出。
