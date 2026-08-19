#!/usr/bin/env bash
#
# QuantBrew 全栈一键部署脚本（M18，编排者）：三仓库（QuantBrew + QuantScout + BanDB）
# + ClickHouse + systemd，取代 M13 scripts/deploy.sh 的 cron 方案（服务器场景改用
# systemd，不用 cron 更不用 launchd）。
#
# 目标机：Ubuntu 22.04+（2核4G 起，本脚本的 swap 检测/创建就是为这个规格写的），
# 普通用户 + sudo 权限运行，幂等可重跑。
#
# 运行方式：`./deploy_all.sh ...`（普通用户身份），不要整体 `sudo ./deploy_all.sh`。
# 需要提权的命令（apt/systemctl/写 /etc 下的文件）由脚本内部的 as_root() 按需
# 单独调用 sudo；git clone/cargo build/go build 这些不提权，就用当前用户身份跑，
# 这样仓库目录/编译产物的属主天然是部署用户，不是 root——ban-server.service/
# quant-daily.service 也用同一个用户身份运行（见 DEPLOY_USER），三者身份一致。
# 如果真的整体用 sudo 运行本脚本，git clone 等步骤也会以 root 身份跑，
# 届时 DEPLOY_USER（取 SUDO_USER）虽然会正确解析成原调用者，但仓库文件本身
# 已经是 root 所有，systemd service 用普通用户身份反而写不进去——所以按上面
# 建议的方式运行，不要整体加 sudo。
#
# ============================================================================
# ⚠️  Linux 目标 —— 本脚本只在 macOS 上做过语法级验证（bash -n / shellcheck），
#     没有在真实 Ubuntu 机器上跑过完整部署。写这版脚本时不但读过 BanDB 与
#     QuantScout 两个姊妹仓库的真实源码（本机路径分别是
#     ~/Desktop/code/learnCode/MyProject/BanDB 与 ~/Desktop/code/Project/QuantScout），
#     还在本机**实际编译运行过 ban-server** 验证下面几点，不是纸面推断：
#       - `go build ./cmd/ban-server` 编译通过；ban-server 默认监听
#         127.0.0.1:8080（BanDB `config/config.json` 的默认值）。
#       - **cwd 陷阱（实测发现，不是文档写的）**：config.json 本身用
#         `config/global.go` 的候选路径列表，两种 cwd（仓库根 / cmd/ban-server）
#         都能找到；但 config.json 里的 WALPath/SSTablePath 是 "../../log/..."
#         这种相对路径，只对 cwd=`cmd/ban-server/` 成立——cwd=仓库根时这两个
#         路径会解析到仓库外两级目录（本机开发环境实测：启动日志从
#         "SSTable index loaded files=55"（cwd=cmd/ban-server/，正确读到本机
#         已有的开发数据）变成 "files=0"，且新 WAL 真的写到了仓库外；注意
#         "files=N" 这个数字本身是本机开发数据的副产品，在全新部署机上两种
#         cwd 都会显示 files=0——判断依据是"路径解析到哪"，不是这个数字）。
#         另外验证过 ban-server 在目标目录不存在时会自己 mkdir（清空本机
#         `log/` 目录重启验证过，不会因为目录不存在而拒绝启动）——所以全新
#         部署机上 `${BANDB_DIR}/log` 不存在也没关系，会被自动创建。
#         所以 ban-server.service 的 WorkingDirectory 是
#         `${BANDB_DIR}/cmd/ban-server`，不是仓库根——见步骤 4 注释。
#       - BANLV 协议的纯标准库 Python 客户端 `BanDB/client/python/bandb_client.py`
#         真实存在；本机用它对本地起的 ban-server 做过一次真实 PUT `deploy_all:
#         smoketest`→GET 往返，确认能通过 `cmd/ban-server/server.go` 挂载的
#         ingesthook 过滤器（没有被判 dropped），本脚本冒烟测试里的同一段代码
#         是验证过确实能跑通的，不是占位符。
#       - `BANDB_ADDR`/`BANDB_CLIENT_PATH` 是 QuantScout `scout/export_bandb.py`
#         已经在用的真实环境变量（同 `NOTIFY_SCRIPT` 一样的"未设置就静默跳过"
#         开关模式），`scout export-bandb --limit N` 就是"快照导出→BanDB"这项
#         冒烟检查的真实命令。
#       - BanDB 自己的 README 承认"当前落地的 sink 是本地文件，ClickHouse sink
#         待分析仓实例就位后接入"——即 ClickHouse 建库建表 DDL 和"导出行数在
#         ClickHouse 里核对"这两项，在 BanDB 完成那部分接线前**本来就没有**可
#         执行的东西，不是本脚本的信息缺口，见步骤 3/7 注释。
#     以下几类仍然没有条件在 macOS 上验证，第一次上真机建议不带 --yes、逐步
#     确认：
#       - ClickHouse 官方 apt 源安装本身（GPG key/包名是否仍然有效、
#         config.d 覆盖是否真的生效）。
#       - Go 官方 tarball 的版本号是否需要更新（见步骤 1 注释）。
#       - systemd unit 文件本身（语法在 macOS 上没有 systemd 可以验证；ban-server
#         的 cwd 已经用真实二进制跑通验证过，但没有通过 systemd 本身启动过）。
#       - QuantScout 的 `scout universe`/`export-bandb` 在真机网络环境下的
#         实际行为（本脚本读过其 CLI 文档、调用方式是真实的，但没有真机跑过）。
#     这些点在脚本里都用醒目注释标出"需要真机验证"，回报里也会列一遍。
# ============================================================================
#
# 用法:
#   ./deploy_all.sh [--repo-dir ~/quant]
#                   [--repo-url <url>] [--local-src <path>]
#                   [--scout-repo-url <url>] [--scout-local-src <path>]
#                   [--bandb-repo-url <url>] [--bandb-local-src <path>]
#                   [--paper-config configs/paper_10.toml]
#                   [--notify-script <path>] [--bandb-addr host:port]
#                   [--bandb-client-path <path>]
#                   [--skip-data-sync] [--yes] [--force-deploy] [--skip-smoke-test]
#
# 参数（跟 M13 scripts/deploy.sh 同名参数含义一致，新增的列在下面）：
#   --repo-dir <dir>         部署根目录，三个仓库各自的子目录都建在这下面（默认 ~/quant）。
#   --repo-url/--local-src           QuantBrew 的 git 远端/本机 rsync 源。
#   --scout-repo-url/--scout-local-src   QuantScout 同上。
#   --bandb-repo-url/--bandb-local-src   BanDB 同上（新增）。
#   --paper-config <path>    quant-daily 定时任务用的模拟盘配置（默认
#                            configs/paper_10.toml，相对 QuantBrew 仓库目录）。
#   --notify-script <path>   注入给 scout_daily.sh 的 NOTIFY_SCRIPT 环境变量
#                            （默认 QuantBrew 仓库的 scripts/paper_notify.py，
#                            M15 已确立的跨仓调用约定，见该脚本文档）。
#   --bandb-addr <host:port> 注入给 scout_daily.sh 的 BANDB_ADDR 环境变量（新增，
#                            默认 127.0.0.1:8080——真实核实过 BanDB
#                            `config/config.json` 的默认 Host/Port；QuantScout
#                            `scout/export_bandb.py` 已经在读这个同名环境变量，
#                            未设置就静默跳过导出，同 NOTIFY_SCRIPT 同款开关）。
#   --bandb-client-path <path>  注入给 scout_daily.sh 的 BANDB_CLIENT_PATH 环境
#                            变量（新增，默认 ${BANDB_DIR}/client/python——
#                            QuantScout 的 export_bandb.py 用它 import 权威的
#                            BANLV Python 客户端，不拷贝代码进 QuantScout 仓库；
#                            开发机上两仓库并排放置时的默认相对路径在部署布局
#                            下不成立，所以必须显式注入绝对路径）。
#   --skip-data-sync         同 M13：跳过 paper_ledger*/ 的 rsync 指引。
#   --yes                    跳过所有交互确认。
#   --force-deploy           数据源可达性探测失败时仍然继续。
#   --skip-smoke-test        跳过步骤 7 的冒烟测试（比如只想跑到 systemd 装好为止，
#                            手动分步核对时用）。
#   -h / --help              打印这段说明。
#
# 幂等性：apt-get install 对已装包是空操作；git pull 不是每次 clone；cargo/go build
# 是增量编译；swapfile/ClickHouse 配置/systemd unit 写入前先检查是否已存在同样内容，
# crontab 那一套"标记注释行识别自己条目"的模式这里不需要——systemd unit 文件本身
# 就是"用同名文件覆盖"的幂等写法（`systemctl daemon-reload` 之后新内容自然生效）。
#
# 严格模式 + 兼容性纪律（同 M13 scripts/deploy.sh，理由不再重复）：
set -euo pipefail

# ---------------------------------------------------------------------------
# 参数解析
# ---------------------------------------------------------------------------

REPO_DIR="${HOME}/quant"
REPO_URL=""
LOCAL_SRC=""
SCOUT_REPO_URL=""
SCOUT_LOCAL_SRC=""
BANDB_REPO_URL=""
BANDB_LOCAL_SRC=""
PAPER_CONFIG_REL="configs/paper_10.toml"
NOTIFY_SCRIPT_OVERRIDE=""
BANDB_ADDR="127.0.0.1:8080"
BANDB_CLIENT_PATH_OVERRIDE=""
SKIP_DATA_SYNC=0
ASSUME_YES=0
FORCE_DEPLOY=0
SKIP_SMOKE_TEST=0

usage() {
  sed -n '2,/^set -euo pipefail/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
  case "$1" in
    --repo-dir) REPO_DIR="$2"; shift 2 ;;
    --repo-url) REPO_URL="$2"; shift 2 ;;
    --local-src) LOCAL_SRC="$2"; shift 2 ;;
    --scout-repo-url) SCOUT_REPO_URL="$2"; shift 2 ;;
    --scout-local-src) SCOUT_LOCAL_SRC="$2"; shift 2 ;;
    --bandb-repo-url) BANDB_REPO_URL="$2"; shift 2 ;;
    --bandb-local-src) BANDB_LOCAL_SRC="$2"; shift 2 ;;
    --paper-config) PAPER_CONFIG_REL="$2"; shift 2 ;;
    --notify-script) NOTIFY_SCRIPT_OVERRIDE="$2"; shift 2 ;;
    --bandb-addr) BANDB_ADDR="$2"; shift 2 ;;
    --bandb-client-path) BANDB_CLIENT_PATH_OVERRIDE="$2"; shift 2 ;;
    --skip-data-sync) SKIP_DATA_SYNC=1; shift ;;
    --yes) ASSUME_YES=1; shift ;;
    --force-deploy) FORCE_DEPLOY=1; shift ;;
    --skip-smoke-test) SKIP_SMOKE_TEST=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *)
      echo "未知参数: $1（用 --help 看用法）" >&2
      exit 2
      ;;
  esac
done

QUANTBREW_DIR="${REPO_DIR}/QuantBrew"
QUANTSCOUT_DIR="${REPO_DIR}/QuantScout"
BANDB_DIR="${REPO_DIR}/BanDB"
QUANTBREW_BIN="${QUANTBREW_DIR}/target/release/quantbrew"
PAPER_CONFIG="${QUANTBREW_DIR}/${PAPER_CONFIG_REL}"
NOTIFY_SCRIPT="${NOTIFY_SCRIPT_OVERRIDE:-${QUANTBREW_DIR}/scripts/paper_notify.py}"
# QuantScout scout/export_bandb.py 用这个环境变量 import BanDB 仓库自己的权威
# BANLV Python 客户端（不拷贝代码进 QuantScout，见该文件模块文档字符串）。
BANDB_CLIENT_PATH="${BANDB_CLIENT_PATH_OVERRIDE:-${BANDB_DIR}/client/python}"

TOTAL_STEPS=7
STEP=0
log() { echo "[deploy-all] $(date '+%Y-%m-%d %H:%M:%S') $*"; }
die() { echo "[deploy-all] 错误: $*" >&2; exit 1; }
step() { STEP=$((STEP + 1)); log "===== 步骤 ${STEP}/${TOTAL_STEPS}：$* ====="; }

# 部署用户：ban-server.service/quant-daily.service 要用这个身份跑（不能是
# root）——本机实测过用 root cwd 起 ban-server 会把 WAL/SSTable 文件写成
# root 所有；quant_daily.sh 会 cd 进三个仓库目录跑脚本、写 paper_ledger*/、
# 追加 data/ashare/*.csv，这些目录是部署用户 clone/rsync 来的，root 写完之后
# 部署用户自己再 git pull/手动跑脚本会因为文件属主不对而失败。
# sudo 场景下用 SUDO_USER（真正的调用者），直接以 root 跑本脚本则没有更好的
# 默认值，退化为 root 本身并明确提示。
if [ -n "${SUDO_USER:-}" ]; then
  DEPLOY_USER="$SUDO_USER"
else
  DEPLOY_USER="$(id -un)"
fi
DEPLOY_GROUP="$(id -gn "$DEPLOY_USER" 2>/dev/null || echo "$DEPLOY_USER")"
if [ "$DEPLOY_USER" = "root" ]; then
  log "⚠ 部署用户解析为 root（直接以 root 身份运行本脚本，且没有 SUDO_USER 可用）。\
ban-server.service/quant-daily.service 将以 root 运行——不建议，但脚本仍会\
继续。更好的做法：用普通用户 + sudo 权限运行本脚本（sudo ./deploy_all.sh ...）。"
fi

confirm() {
  # 同 M13 scripts/deploy.sh 的既有模式：交互式部署脚本（不是 quantbrew 那种
  # "无交互"CLI 二进制），--yes 跳过。
  msg="$1"
  if [ "$ASSUME_YES" -eq 1 ]; then
    log "（--yes）自动确认: ${msg}"
    return 0
  fi
  printf '%s [y/N] ' "$msg"
  read -r reply
  case "$reply" in
    y|Y|yes|YES) return 0 ;;
    *) return 1 ;;
  esac
}

need_sudo() {
  if [ "$(id -u)" -ne 0 ] && ! command -v sudo >/dev/null 2>&1; then
    die "非 root 用户且找不到 sudo——本脚本的 apt/systemd/ClickHouse 安装步骤都需要\
提权。下一步：确认当前用户在 sudoers 里，或者切到 root 运行本脚本。"
  fi
}
# 统一的"可能需要 sudo"包装：root 用户直接执行，否则加 sudo 前缀。
as_root() {
  if [ "$(id -u)" -eq 0 ]; then
    "$@"
  else
    sudo "$@"
  fi
}

# ---------------------------------------------------------------------------
# 步骤 1：前置检查（数据源可达性 + apt 依赖 + rustup + Go + swap）
# ---------------------------------------------------------------------------

step "前置检查"
need_sudo

# 1a. 数据源可达性探测（放最前，fail fast——跟 M13 scripts/deploy.sh 步骤 0 完全
# 一样的探测逻辑，直接复用，不重新发明）。
if ! command -v curl >/dev/null 2>&1; then
  die "找不到 curl（连可达性探测本身都做不了）。下一步：sudo apt-get install -y curl，再重跑本脚本。"
fi
PROBE_URL="https://qt.gtimg.cn/q=sh600519"
if curl -fsS --max-time 8 "$PROBE_URL" >/dev/null 2>&1; then
  log "  数据源可达性探测通过（${PROBE_URL}）。"
else
  echo "" >&2
  echo "################################################################" >&2
  echo "# 警告：无法连通腾讯行情接口 (${PROBE_URL})                    #" >&2
  echo "# 本机很可能是海外 IP，daily_update.py 完全依赖这个接口。      #" >&2
  echo "################################################################" >&2
  echo "" >&2
  if [ "$FORCE_DEPLOY" -eq 1 ]; then
    log "  （--force-deploy）忽略上面的警告，继续部署。"
  else
    die "数据源不可达，部署已中止。确认无误后可加 --force-deploy 强制继续。"
  fi
fi

# 1b. apt 依赖（git/python3/curl/build-essential——build-essential 是 Go/BanDB
# cgo 依赖及后续任何本地编译的最基本保险）。apt-get install 对已装包天然幂等。
log "  安装/确认 apt 依赖: git python3 curl build-essential ca-certificates gnupg"
as_root apt-get update -qq
as_root apt-get install -y -qq git python3 curl build-essential ca-certificates gnupg apt-transport-https dirmngr

# 1c. rustup（跟 M13 scripts/deploy.sh 步骤 1 相同逻辑）。
if command -v cargo >/dev/null 2>&1; then
  log "  已找到: cargo ($(command -v cargo))"
else
  log "  未找到 cargo/rustup。"
  if confirm "是否现在用官方脚本安装 rustup（会执行 https://sh.rustup.rs）？"; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    # shellcheck disable=SC1090,SC1091
    . "${HOME}/.cargo/env"
    log "  rustup 安装完成: $(command -v cargo)"
  else
    die "没有 cargo 无法继续（步骤 2 要编译 QuantBrew）。"
  fi
fi

# 1d. Go 工具链（BanDB 编译需要，官方 tarball 安装——不用 apt 的 golang-go 包，
# 各发行版仓库版本经常滞后，BanDB 具体最低 Go 版本要求未知，这里固定装一个较新的
# 稳定版；GO_VERSION 写死的版本号可能会过时，真机部署前建议对照
# https://go.dev/dl/ 核实是否有更新的稳定版，不是本脚本能在 macOS 上验证的点）。
GO_VERSION="1.23.4"
GO_ARCH="amd64"
case "$(uname -m)" in
  x86_64) GO_ARCH="amd64" ;;
  aarch64|arm64) GO_ARCH="arm64" ;;
  *) log "  未识别的架构 $(uname -m)，默认按 amd64 处理（不一定对，请自行核实）" ;;
esac
if command -v go >/dev/null 2>&1; then
  log "  已找到: go ($(command -v go)，$(go version 2>/dev/null || echo '版本未知'))"
else
  log "  未找到 go，安装 ${GO_VERSION}（${GO_ARCH}）..."
  GO_TARBALL="/tmp/go${GO_VERSION}.linux-${GO_ARCH}.tar.gz"
  curl -fsSL "https://go.dev/dl/go${GO_VERSION}.linux-${GO_ARCH}.tar.gz" -o "$GO_TARBALL"
  as_root rm -rf /usr/local/go
  as_root tar -C /usr/local -xzf "$GO_TARBALL"
  rm -f "$GO_TARBALL"
  if [ ! -f /etc/profile.d/go.sh ]; then
    # shellcheck disable=SC2016  # 故意用单引号：$PATH 要原样写进文件，不在这里展开
    echo 'export PATH=$PATH:/usr/local/go/bin' | as_root tee /etc/profile.d/go.sh >/dev/null
  fi
  PATH="${PATH}:/usr/local/go/bin"
  export PATH
  log "  Go 安装完成: $(command -v go) ($(go version))"
fi

# 1e. swap 检测/创建（2G，2 核 4G 机器上 rustc/cargo build --release 的编译内存
# 尖峰是真实风险，尤其多个 crate 并行编译时；--yes 场景默认同意创建，避免部署
# 卡在一个交互问题上——如果机器已经有 swap 就跳过，不重复创建）。
EXISTING_SWAP="$(swapon --show=NAME --noheadings 2>/dev/null || true)"
if [ -n "$EXISTING_SWAP" ]; then
  log "  已存在 swap（${EXISTING_SWAP}），跳过创建。"
else
  log "  未检测到 swap。2核4G 机器上 cargo build --release 编译多个 crate 时"
  log "  内存尖峰可能触发 OOM——建议创建 2G swapfile。"
  if confirm "是否现在创建 /swapfile（2G）？"; then
    as_root fallocate -l 2G /swapfile || as_root dd if=/dev/zero of=/swapfile bs=1M count=2048
    as_root chmod 600 /swapfile
    as_root mkswap /swapfile
    as_root swapon /swapfile
    if ! grep -q '^/swapfile ' /etc/fstab 2>/dev/null; then
      echo '/swapfile none swap sw 0 0' | as_root tee -a /etc/fstab >/dev/null
    fi
    log "  swap 创建完成（/swapfile，2G，已写入 /etc/fstab 保证重启后仍生效）。"
  else
    log "  已跳过 swap 创建——如果后续编译步骤 OOM，回来手动建一个 swapfile 再重跑。"
  fi
fi

# ---------------------------------------------------------------------------
# 步骤 2：拉取构建三仓库
# ---------------------------------------------------------------------------

step "拉取构建三仓库（QuantBrew + QuantScout + BanDB）"

sync_repo() {
  # $1=显示名 $2=目标目录 $3=git地址(可空) $4=本机源路径(可空，--local-src)
  # 跟 M13 scripts/deploy.sh 的 sync_repo 完全同一份逻辑（拷贝过来是因为两个脚本
  # 是各自独立可运行的入口，不方便互相 source 对方的函数定义——保持两边字面一致，
  # 未来任一处改了记得同步另一处）。
  name="$1"; dir="$2"; url="$3"; local_src="$4"
  if [ -n "$url" ]; then
    if [ -d "${dir}/.git" ]; then
      log "  ${name}: 已存在，git pull（幂等）"
      ( cd "$dir" && git pull --ff-only )
    else
      log "  ${name}: 首次 clone 到 ${dir}"
      mkdir -p "$(dirname "$dir")"
      git clone "$url" "$dir"
    fi
    return 0
  fi
  if [ -n "$local_src" ]; then
    log "  ${name}: 未配置 git 远端，打印 rsync 命令模板（请在**本机**执行）："
    echo ""
    echo "    rsync -az --delete --exclude target --exclude .git \\"
    echo "      \"${local_src}/\" \"<目标机用户>@<目标机地址>:${dir}/\""
    echo ""
    return 0
  fi
  log "  ${name}: 既未提供 git 地址也未提供 --local-src，跳过——请手动准备好 ${dir}。"
}

sync_repo "QuantBrew" "$QUANTBREW_DIR" "$REPO_URL" "$LOCAL_SRC"
# QuantScout：真实源码已核实（本机 ~/Desktop/code/Project/QuantScout）——纯
# Python 项目，没有编译步骤，`scripts/scout_daily.sh` 就是它自己的每日聚合
# 脚本（universe→snapshot→screen→recommend→export-bandb 串联，各步幂等/
# 独立可跑，`BANDB_ADDR`/`NOTIFY_SCRIPT` 未设置时对应可选步骤静默跳过），
# 本脚本 quant_daily.sh 直接调用它，不重新实现这条链。
sync_repo "QuantScout" "$QUANTSCOUT_DIR" "$SCOUT_REPO_URL" "$SCOUT_LOCAL_SRC"
# BanDB：真实源码已核实（本机 ~/Desktop/code/learnCode/MyProject/BanDB），且
# 本次写脚本时在本机实际编译运行过 ban-server 验证下面几点，不是纸面推断：
# `cmd/ban-server/` 目录、`go.mod` 都在仓库根，`go build ./cmd/ban-server`
# 确认是正确的构建命令；config.json 本身两种 cwd 都能找到（`config/global.go`
# 的候选路径列表），但 config.json 里 WALPath/SSTablePath 是照着
# cwd=cmd/ban-server/ 写的相对路径（"../../log/..."）——cwd=仓库根时这两个
# 路径会解析到仓库外两级目录（本机开发环境用启动日志验证过这个差异：
# cwd=cmd/ban-server/ 时是 files=55，正确读到已有开发数据；cwd=仓库根时变成
# files=0 且新 WAL 真的写到仓库外——"files=N" 这个数字是本机开发数据的副产品，
# 全新部署机上两种 cwd 都会是 files=0，判断依据是"路径解析到哪"不是这个数字）。
# 另外验证过 ban-server 在目标目录不存在时会自己 mkdir（不会因为 log/ 目录
# 不存在而拒绝启动），所以全新部署机上 `${BANDB_DIR}/log` 不存在也没关系。
# 下面 systemd unit 的 WorkingDirectory 设成 `${BANDB_DIR}/cmd/ban-server`，
# 不是仓库根。
sync_repo "BanDB" "$BANDB_DIR" "$BANDB_REPO_URL" "$BANDB_LOCAL_SRC"

log "  编译 QuantBrew（cargo build --release -p qb-cli）"
if [ ! -f "${QUANTBREW_DIR}/Cargo.toml" ]; then
  die "${QUANTBREW_DIR} 下没有 Cargo.toml——上面的拉取没有成功。"
fi
( cd "$QUANTBREW_DIR" && cargo build --release -p qb-cli )
log "    完成: ${QUANTBREW_BIN}"

if [ -d "$QUANTSCOUT_DIR" ]; then
  log "  QuantScout 目录存在（纯 Python，无需编译，scout_daily.sh/scout_cli.py 直接可跑）。"
else
  log "  QuantScout 目录不存在，跳过。"
fi

BAN_SERVER_BIN=""
if [ -d "$BANDB_DIR" ]; then
  if [ -f "${BANDB_DIR}/go.mod" ]; then
    log "  编译 BanDB（go build ./cmd/ban-server）"
    ( cd "$BANDB_DIR" && go build -o "${BANDB_DIR}/bin/ban-server" ./cmd/ban-server )
    BAN_SERVER_BIN="${BANDB_DIR}/bin/ban-server"
    log "    完成: ${BAN_SERVER_BIN}"
  else
    log "  ⚠ ${BANDB_DIR} 下没有 go.mod——跳过编译（目录本身可能没拉取成功，\
'go build ./cmd/ban-server' 命令本身已对照真实 BanDB 源码核实无误）。"
  fi
else
  log "  BanDB 目录不存在，跳过编译。"
fi

# ---------------------------------------------------------------------------
# 步骤 3：ClickHouse（官方 apt 源安装 + 4GB 调优配置 + 建库建表）
# ---------------------------------------------------------------------------

step "ClickHouse 安装与调优"

if command -v clickhouse-server >/dev/null 2>&1; then
  log "  已找到 clickhouse-server，跳过安装。"
else
  log "  官方 apt 源安装 ClickHouse（⚠ 需要真机验证：GPG key ID/仓库地址如果官方\
后续变更，这几行命令需要跟着更新，本脚本没有条件在 macOS 上验证网络可达性和\
签名校验是否真的通过）。"
  as_root mkdir -p /usr/share/keyrings
  as_root gpg --no-default-keyring --keyring /usr/share/keyrings/clickhouse-keyring.gpg \
    --keyserver keyserver.ubuntu.com --recv-keys 8919F6BD2B48D754
  echo "deb [signed-by=/usr/share/keyrings/clickhouse-keyring.gpg] https://packages.clickhouse.com/deb stable main" \
    | as_root tee /etc/apt/sources.list.d/clickhouse.list >/dev/null
  as_root apt-get update -qq
  as_root apt-get install -y -qq clickhouse-server clickhouse-client
  log "  ClickHouse 安装完成。"
fi

# 4GB 内存调优（配置模板由 BanDB 侧任务提供 DDL，这里只负责安装 ClickHouse 本身
# 与"内存别把 2核4G 机器压死"这条通用调优——跟 BanDB 具体 schema 无关）：
# max_server_memory_usage 压到 2G（留给 ban-server/quantbrew/系统本身的余量），
# mark_cache_size 调低（默认值面向更大内存的机器，4G 总内存下偏大）。
CH_CONFIG_D="/etc/clickhouse-server/config.d"
CH_TUNING_FILE="${CH_CONFIG_D}/quantbrew-tuning.xml"
as_root mkdir -p "$CH_CONFIG_D"
CH_TUNING_CONTENT='<clickhouse>
    <max_server_memory_usage>2000000000</max_server_memory_usage>
    <mark_cache_size>134217728</mark_cache_size>
</clickhouse>'
if [ -f "$CH_TUNING_FILE" ] && [ "$(cat "$CH_TUNING_FILE" 2>/dev/null)" = "$CH_TUNING_CONTENT" ]; then
  log "  ${CH_TUNING_FILE} 内容已是最新，跳过写入（幂等）。"
else
  printf '%s\n' "$CH_TUNING_CONTENT" | as_root tee "$CH_TUNING_FILE" >/dev/null
  log "  已写入 ${CH_TUNING_FILE}（max_server_memory_usage=2G, mark_cache_size=128MB）。"
fi

as_root systemctl enable --now clickhouse-server
log "  clickhouse-server 已启用并启动（systemd 自带的官方 unit，不需要本脚本自己写）。"

# 冷启动就绪等待：2 核机器上 clickhouse-server 首次启动到能接受连接可能要
# 几秒到十几秒，enable --now 之后立刻发 DDL 在真机上第一次跑几乎必现
# "connection refused"（set -e 会让整个部署在这里死掉）——限时轮询
# SELECT 1，超时才 die，不是无限等。
CH_READY=0
for _ in $(seq 1 30); do
  if clickhouse-client --query 'SELECT 1' >/dev/null 2>&1; then
    CH_READY=1
    break
  fi
  sleep 1
done
if [ "$CH_READY" -ne 1 ]; then
  die "clickhouse-server 30 秒内未就绪（clickhouse-client SELECT 1 一直失败）。\
下一步：journalctl -u clickhouse-server -n 50 看启动日志，确认端口/内存调优\
配置没有写错导致进程起不来。"
fi
log "  clickhouse-server 已就绪（SELECT 1 通过）。"

# 建库建表：DDL 由 BanDB 侧提供。真实核实过 BanDB 现状（其 README「投递」小节
# 原话）——当前落地的 sink 只有本地文件，"ClickHouse sink 待分析仓实例就位后
# 接入"，也就是本步骤（把 ClickHouse 服务器立起来）正是那句话里的触发条件；
# 在 BanDB 那部分完成接线之前，`schema/*.sql` 本来就不存在，不是本脚本的
# 信息缺口，是正常的时序依赖——所以下面按"存在则执行、不存在则跳过并指路"
# 处理，不当成错误。
CH_SCHEMA_DIR="${BANDB_DIR}/schema"
if [ -d "$CH_SCHEMA_DIR" ]; then
  log "  发现 ${CH_SCHEMA_DIR}，执行其中的 .sql 文件建库建表："
  for f in "$CH_SCHEMA_DIR"/*.sql; do
    [ -f "$f" ] || continue
    log "    执行 $f"
    clickhouse-client --multiquery < "$f"
  done
else
  log "  ⚠ 未找到 ${CH_SCHEMA_DIR}——写这版脚本时核实过 BanDB 现状：ClickHouse sink\
尚未接入（README 原话「待分析仓实例就位后接入」），DDL 还没有产出是预期状态，\
不是本脚本的假设缺口。ClickHouse 服务器本身已经装好并调优完毕，等 BanDB 侧\
补上 schema/*.sql（或告知实际路径，用 --bandb-local-src 调整后）重跑本脚本\
即可补建库建表这一步，不需要现在阻塞部署。"
fi

# ---------------------------------------------------------------------------
# 步骤 4：systemd 化（ban-server + quant-daily 定时任务；ClickHouse 用官方自带
# 的 systemd unit，上一步已经 enable --now 过，这里不重复）
# ---------------------------------------------------------------------------

step "systemd 化"

SYSTEMD_DIR="/etc/systemd/system"

if [ -n "$BAN_SERVER_BIN" ] && [ -x "$BAN_SERVER_BIN" ]; then
  BAN_SERVER_UNIT="${SYSTEMD_DIR}/ban-server.service"
  # WorkingDirectory 本机实测过验证：不是仓库根！BanDB 的 config/config.json
  # 里 WALPath/SSTablePath 是 "../../log/..." 这种相对路径，是照着 cwd=
  # cmd/ban-server/ 写的（config 加载本身两种 cwd 都能找到 config.json，但
  # 存储路径不是）。cwd=仓库根时这两个路径会解析到仓库外两级目录——本机开发
  # 环境用启动日志验证过（cwd=cmd/ban-server/ 时 files=55，正确读到已有数据；
  # cwd=仓库根时变成 files=0 且新 WAL 真写到了仓库外）；"files=N" 这个数字是
  # 本机开发数据的副产品，全新部署机两种 cwd 都会是 files=0，判断依据是
  # "路径解析到哪"不是这个数字——另外验证过目标目录不存在时 ban-server 会
  # 自己 mkdir，不会因为 log/ 不存在而拒绝启动。所以这里必须是
  # cmd/ban-server 子目录（而不是靠 files=N 这个数字判断）。
  BAN_SERVER_UNIT_CONTENT="[Unit]
Description=BanDB ban-server
After=network.target clickhouse-server.service

[Service]
Type=simple
User=${DEPLOY_USER}
Group=${DEPLOY_GROUP}
ExecStart=${BAN_SERVER_BIN}
WorkingDirectory=${BANDB_DIR}/cmd/ban-server
Restart=on-failure
RestartSec=5
# 日志进 journald（不设 StandardOutput/StandardError 覆盖，systemd 默认行为）

[Install]
WantedBy=multi-user.target
"
  printf '%s' "$BAN_SERVER_UNIT_CONTENT" | as_root tee "$BAN_SERVER_UNIT" >/dev/null
  as_root systemctl daemon-reload
  as_root systemctl enable --now ban-server.service
  log "  ban-server.service 已安装并启动（User=${DEPLOY_USER}，\
WorkingDirectory=${BANDB_DIR}/cmd/ban-server）。"
else
  log "  ⚠ 没有可执行的 ban-server 二进制，跳过 ban-server.service 安装\
（需要真机上先解决步骤 2 的 BanDB 编译问题）。"
fi

# quant-daily：单个 timer、单次触发、包装脚本内部**顺序**执行 scout_daily 再
# paper_daily——这是"串一个总脚本"的字面含义（chain/serialize），不是"按触发
# 时刻的钟表读数分流成两条互斥路径"。原设计（一个 service + 两个 OnCalendar，
# 按 `date +%H%M` 判断该跑哪一半）有真实的静默丢任务风险：scout_daily 一旦
# 跑超过 20 分钟（网络抓取、2 核机器，完全可能），16:40 触发时 service 可能
# 仍在跑（同一 unit 不会被 systemd 重入触发），当天 paper_daily 就再也不会跑；
# `Persistent=true` 的补跑也只记一个"上次触发时间戳"，宕机重启后按那一个时间
# 只能补回其中一半。改成单一 OnCalendar + 脚本内顺序执行，避免这两个问题；
# scout 失败不阻断 paper（各自独立、失败互不影响，同 QuantScout 自己
# `scripts/scout_daily.sh` 内部各步骤独立可跑的既有设计精神一致），最终退出码
# 反映"是否有任何一段失败"，供 systemd/journald 观测。
#
# 包装脚本生成到 ${REPO_DIR}/bin/ 而不是 QUANTBREW_DIR/scripts/ 下：后者是
# QuantBrew 仓库内部路径，步骤 2 每次重跑都会 `git pull --ff-only`，如果这个
# 生成文件将来意外被跟踪或路径冲突，pull 会失败；bin/ 是部署脚本自己的地盘，
# 不受任何仓库的 git 状态影响。
QUANT_DAILY_BIN_DIR="${REPO_DIR}/bin"
mkdir -p "$QUANT_DAILY_BIN_DIR"
QUANT_DAILY_SCRIPT="${QUANT_DAILY_BIN_DIR}/quant_daily.sh"
cat > "$QUANT_DAILY_SCRIPT" <<'WRAPPER'
#!/usr/bin/env bash
# bin/quant_daily.sh —— systemd quant-daily.service 的实际执行体（M18 生成，
# 由 scripts/deploy_all.sh 写入，改这份文件前先看该脚本"步骤 4"里的生成源）。
# 顺序执行 scout_daily 再 paper_daily（"串一个总脚本"），不按触发时刻分流。
# 所有路径类变量都用 ${VAR:?...} 校验非空——这样手动裸跑本脚本调试时会给出
# 清楚的报错，而不是 set -u 下的一句 "unbound variable"。
set -euo pipefail
: "${QUANTBREW_DIR:?QUANTBREW_DIR 未设置（应由 quant-daily.service 的 Environment= 注入）}"
: "${QUANTBREW_BIN:?QUANTBREW_BIN 未设置}"
: "${PAPER_CONFIG:?PAPER_CONFIG 未设置}"

OVERALL_STATUS=0

echo "[quant-daily] $(date '+%Y-%m-%d %H:%M:%S') 开始：scout_daily -> paper_daily"

if [ -n "${QUANTSCOUT_DIR:-}" ] && [ -x "${QUANTSCOUT_DIR}/scripts/scout_daily.sh" ]; then
  echo "[quant-daily] 执行 scout_daily.sh"
  if ( cd "$QUANTSCOUT_DIR" && ./scripts/scout_daily.sh ); then
    echo "[quant-daily] scout_daily.sh 完成"
  else
    echo "[quant-daily] scout_daily.sh 失败（退出码 $?），继续执行 paper_daily（两者独立）" >&2
    OVERALL_STATUS=1
  fi
else
  echo "[quant-daily] 未找到 QuantScout scout_daily.sh（QUANTSCOUT_DIR=${QUANTSCOUT_DIR:-未设置}），跳过。" >&2
fi

echo "[quant-daily] 执行 paper_daily.sh"
if ( cd "$QUANTBREW_DIR" && ./scripts/paper_daily.sh "$PAPER_CONFIG" "$QUANTBREW_BIN" ); then
  echo "[quant-daily] paper_daily.sh 完成"
else
  echo "[quant-daily] paper_daily.sh 失败（退出码 $?）" >&2
  OVERALL_STATUS=1
fi

echo "[quant-daily] $(date '+%Y-%m-%d %H:%M:%S') 结束，整体状态=${OVERALL_STATUS}"
exit "$OVERALL_STATUS"
WRAPPER
chmod +x "$QUANT_DAILY_SCRIPT"
log "  已生成 ${QUANT_DAILY_SCRIPT}"

QUANT_DAILY_SERVICE="${SYSTEMD_DIR}/quant-daily.service"
QUANT_DAILY_SERVICE_CONTENT="[Unit]
Description=QuantBrew/QuantScout 每日数据+回测+模拟盘串联（scout_daily -> paper_daily）

[Service]
Type=oneshot
# User/Group=部署用户（不是 root）：这个 service 会写 paper_ledger*/、追加
# data/ashare/*.csv 到部署用户 clone/rsync 来的仓库目录，root 写完之后部署
# 用户自己 git pull/手动跑脚本会因为文件属主不对而失败，见 DEPLOY_USER 定义处。
User=${DEPLOY_USER}
Group=${DEPLOY_GROUP}
Environment=QUANTBREW_DIR=${QUANTBREW_DIR}
Environment=QUANTSCOUT_DIR=${QUANTSCOUT_DIR}
Environment=QUANTBREW_BIN=${QUANTBREW_BIN}
Environment=PAPER_CONFIG=${PAPER_CONFIG}
Environment=NOTIFY_SCRIPT=${NOTIFY_SCRIPT}
Environment=BANDB_ADDR=${BANDB_ADDR}
Environment=BANDB_CLIENT_PATH=${BANDB_CLIENT_PATH}
ExecStart=${QUANT_DAILY_SCRIPT}
# 注意：Type=oneshot 不配 Restart——RestartSec 对 oneshot 的失败重试会在
# StartLimitIntervalSec 默认窗口(10s)之外持续重试(30s 间隔从不触发限流器)，
# 一旦当天任务真的失败（比如数据源真的不可达），会通宵每 30 秒打一次源站。
# 重试节奏交给 quant-daily.timer 的下一次日常触发就够了，失败当天直接认栽、
# 走 journald 里的失败记录人工/notify 观察，不在 service 层面加自动重试。
"
printf '%s' "$QUANT_DAILY_SERVICE_CONTENT" | as_root tee "$QUANT_DAILY_SERVICE" >/dev/null

QUANT_DAILY_TIMER="${SYSTEMD_DIR}/quant-daily.timer"
QUANT_DAILY_TIMER_CONTENT="[Unit]
Description=QuantBrew/QuantScout 每日定时（工作日 16:20 触发，脚本内部顺序跑 scout_daily 再 paper_daily）

[Timer]
OnCalendar=Mon..Fri 16:20
Persistent=true

[Install]
WantedBy=timers.target
"
printf '%s' "$QUANT_DAILY_TIMER_CONTENT" | as_root tee "$QUANT_DAILY_TIMER" >/dev/null

as_root systemctl daemon-reload
as_root systemctl enable --now quant-daily.timer
log "  quant-daily.timer/service 已安装并启用（16:20 单次触发，内部顺序执行）。"

# ---------------------------------------------------------------------------
# 步骤 5：密钥类配置文件检查（同 M13 scripts/deploy.sh，不重复展开）
# ---------------------------------------------------------------------------

step "密钥类配置文件检查"
NOTIFY_CFG="${QUANTBREW_DIR}/scripts/notify_config.json"
if [ -f "$NOTIFY_CFG" ]; then
  log "  已存在: ${NOTIFY_CFG}（不覆盖）"
else
  log "  未找到 ${NOTIFY_CFG}——不自动生成。下一步：\
${QUANTBREW_BIN} notify set --type feishu --url <你的webhook地址>"
fi

# ---------------------------------------------------------------------------
# 步骤 6：台账数据迁移提示（同 M13 scripts/deploy.sh）
# ---------------------------------------------------------------------------

step "台账与数据迁移提示"
if [ "$SKIP_DATA_SYNC" -eq 1 ]; then
  log "  （--skip-data-sync）跳过。"
else
  echo ""
  echo "  paper_ledger*/ 是运行时状态，不随 git 走："
  echo "    rsync -az <旧机>:<旧仓库路径>/paper_ledger* \"${QUANTBREW_DIR}/\""
  echo "  不迁移则新机上 quantbrew paper init 重新建（计时重数）。"
  echo ""
fi

# ---------------------------------------------------------------------------
# 步骤 7：验收即冒烟（任何一项失败退出码非零；--skip-smoke-test 跳过整段）
# ---------------------------------------------------------------------------

step "验收冒烟测试"

if [ "$SKIP_SMOKE_TEST" -eq 1 ]; then
  log "  （--skip-smoke-test）跳过。"
  log "部署脚本执行完毕（冒烟测试已跳过，未验证）。"
  exit 0
fi

SMOKE_FAILED=0
CHECK_N=0
check() {
  # $1=描述 $2=命令(字符串,用 eval 跑)。每项独立日志文件（不是共享一个会被
  # 下一项覆盖的路径），失败时准确指向"这一项"的输出，不是"最后一项"的输出。
  CHECK_N=$((CHECK_N + 1))
  desc="$1"; cmd="$2"
  log_file="/tmp/quant-smoke-check-${CHECK_N}.log"
  if eval "$cmd" >"$log_file" 2>&1; then
    echo "  [✓] ${desc}"
  else
    echo "  [✗] ${desc}（详情见 ${log_file}）"
    SMOKE_FAILED=1
  fi
}

echo "冒烟清单："

check "quantbrew --version" "'${QUANTBREW_BIN}' --version"

# 固定用仓库自带的 momentum_10.toml 做真实回测冒烟（不用 --paper-config 指定的
# 那份——那份是给 quant-daily 定时任务用的，跟"验证 quantbrew 本身能跑一次完整
# 回测"是两件事，用同一份配置会让标签和命令的语义混在一起）。
check "quantbrew 真实回测（configs/momentum_10.toml）" \
  "( cd '${QUANTBREW_DIR}' && '${QUANTBREW_BIN}' run configs/momentum_10.toml )"

# scout universe：真实核实过 QuantScout 的 CLI（README「命令一览」）——冒烟清单
# 要求的原话是"读归档"，不是"抓取"，跟下面 export-bandb 检查用同一条策略：
# 全新部署机在 quant-daily.timer 第一次真正跑过 scout_daily 之前不会有归档，
# 这是真实的时序依赖，不是脚本缺信息，读不到归档按预期跳过、不算失败——不用
# --fetch 硬拉一次的原因有两个：① 语义上跟"读归档"这条冒烟要求不是一回事；
# ② `--fetch` 是一次真实网络抓取（QuantScout 自己 README 记录过 115.7 秒的
# 实测耗时），会让"验收即冒烟"背上一个跟部署脚本本身无关的、耗时且可能因为
# 上游接口变化而失败的硬依赖（QuantScout 的抓取源正在被另一个任务持续调整）。
if [ -d "$QUANTSCOUT_DIR" ]; then
  if ls "${QUANTSCOUT_DIR}"/data/universe/*.csv >/dev/null 2>&1; then
    check "scout universe（读归档）" \
      "( cd '${QUANTSCOUT_DIR}' && python3 -m scout.cli universe >/dev/null )"
  else
    echo "  [ ] 本地还没有 QuantScout universe 归档（data/universe/ 下没有 .csv），\
跳过 scout universe 检查——等 quant-daily.timer 至少完整跑过一次 scout_daily\
（工作日 16:20，或手动跑一次 scout universe --fetch）后重跑本脚本即可核对\
这一项，不算失败。"
  fi
else
  echo "  [ ] QuantScout 目录不存在，跳过 scout universe 检查（步骤 2 未拉取到该仓库）。"
fi

# ban-server + BANLV 读写核对：三态——未配置(跳过,不算失败)/配置但没起来(失败)/
# 起来了就用 BanDB 仓库自己的真实 Python 客户端 client/python/bandb_client.py
# 做一次真实 PUT+GET 往返比对，不是占位符。
if [ -z "$BAN_SERVER_BIN" ]; then
  echo "  [ ] BanDB 未配置远端/本机源（--bandb-repo-url/--bandb-local-src 均未给），\
本次部署没有 ban-server 可测，不算失败——按 --local-src 提示的 rsync 模板\
把源码放好后重跑本脚本即可补上这一项。"
elif ! systemctl is-active --quiet ban-server.service 2>/dev/null; then
  echo "  [✗] ban-server 已配置但未运行（journalctl -u ban-server -n 50 看启动日志）。"
  SMOKE_FAILED=1
else
  check "ban-server 启动 + BANLV Python 客户端 put/get 往返" \
    "python3 -c \"
import sys
sys.path.insert(0, '${BANDB_CLIENT_PATH}')
from bandb_client import BanDBClient
c = BanDBClient('${BANDB_ADDR}')
c.connect()
c.put(b'deploy_all:smoketest', b'ok')
v = c.get(b'deploy_all:smoketest')
assert v == b'ok', f'BANLV 往返不一致: 写入 ok, 读回 {v!r}'
c.close()
print('BANLV put/get 往返一致')
\""
fi

check "ClickHouse SELECT 1" "clickhouse-client --query 'SELECT 1'"

# 快照导出→BanDB：真实核实过 QuantScout 的 export-bandb 子命令（`scout
# export-bandb --limit N`，`BANDB_ADDR`/`BANDB_CLIENT_PATH` 由它自己从环境变量
# 读取，不是 CLI 参数）。但它依赖本地已经有一份归档快照（`data/snapshots/`），
# 全新部署机在 quant-daily.timer 第一次真正跑过 scout_daily 之前不会有——这是
# 真实的时序依赖，不是脚本缺信息，所以没有归档时按"预期中的跳过"处理，不算
# 失败。"投递到 ClickHouse 后核对行数"这半句做不到：BanDB 自己的 README 承认
# ClickHouse sink 还没接入（步骤 3 已经详细说明），核对对象根本不存在。
if [ -d "$QUANTSCOUT_DIR" ] && ls "${QUANTSCOUT_DIR}"/data/snapshots/*.csv >/dev/null 2>&1; then
  check "scout export-bandb --limit 10（快照导出到 BanDB）" \
    "( cd '${QUANTSCOUT_DIR}' && BANDB_ADDR='${BANDB_ADDR}' BANDB_CLIENT_PATH='${BANDB_CLIENT_PATH}' python3 -m scout.cli export-bandb --limit 10 )"
  echo "  [ ] 导出后在 ClickHouse 里核对行数——做不到：BanDB 的 ClickHouse sink\
尚未接入（README 原话「待分析仓实例就位后接入」，步骤 3 已装好 ClickHouse 服务器\
本身，等的是 BanDB 侧那部分工作），当前没有可核对的下游表，不算失败。"
else
  echo "  [ ] 本地还没有 QuantScout 快照归档（data/snapshots/ 下没有 .csv），\
跳过 export-bandb 检查——等 quant-daily.timer 至少完整跑过一次 scout_daily\
（工作日 16:20，或手动跑一次 scout snapshot --fetch）后重跑本脚本即可核对\
这一项，不算失败。"
fi

if [ -f "$NOTIFY_CFG" ]; then
  check "notify test" "'${QUANTBREW_BIN}' notify test"
else
  echo "  [ ] notify 未配置，跳过 notify test（不算失败——没配置本来就不该测）。"
fi

check "systemd timer 列表确认" "systemctl list-timers 'quant-daily.timer' --no-pager | grep -q quant-daily"

if [ "$SMOKE_FAILED" -ne 0 ]; then
  die "冒烟测试至少一项失败（[✗] 标记的项），见上方清单。"
fi

log "部署脚本执行完毕（冒烟测试全部通过；[ ] 标记的项是真实存在的时序依赖/\
未接线部分，不是本脚本能单方面解决的缺口，原因已在各项旁注里写清楚）。"
