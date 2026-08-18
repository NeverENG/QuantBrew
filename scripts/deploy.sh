#!/usr/bin/env bash
#
# QuantBrew 服务器一键部署脚本（SPEC-M13-增量.md §1）。
#
# 目标机：Linux（Ubuntu/Debian 优先测试语法兼容），普通用户运行，幂等可重跑。
#
# ============================================================================
# ⚠️  Linux 目标 —— 本脚本只在 macOS 上做过语法级验证（bash -n / shellcheck），
#     没有在真实 Linux 机器上跑过完整部署。语法/工具存在性检查（curl/git/python3/
#     rustup/cargo）在两个平台上行为一致，但 systemd/crontab/包管理器相关的假设
#     （比如"这是一台 systemd 发行版"）没有条件在 macOS 上验证——第一次在目标机上
#     跑，建议先不带 --yes，逐步确认每一步的输出。
# ============================================================================
#
# 用法:
#   ./deploy.sh [--repo-dir ~/quant] [--skip-data-sync] [--local-src <path>]
#               [--scout-repo-url <url>] [--scout-local-src <path>]
#               [--yes] [--force-deploy]
#
# 参数:
#   --repo-dir <dir>       部署根目录，QuantBrew/QuantScout 各自的子目录都建在这
#                          下面（默认 ~/quant）。
#   --repo-url <url>       QuantBrew 的 git 远端地址（不传则跳过 git clone/pull，
#                          走 --local-src rsync 模式，或仅打印指引）。
#   --scout-repo-url <url> QuantScout 的 git 远端地址（同上；QuantScout 是本仓库
#                          之外的独立姊妹项目，本脚本对它的 clone/build 流程做
#                          的是"跟 QuantBrew 同构"的假设，不是读过 QuantScout
#                          源码验证过的——见步骤 2 的注释）。
#   --local-src <path>     本机模式：不 clone，只打印把 <path>（QuantBrew 源码所在
#                          本机路径）rsync 到目标机 --repo-dir 的命令模板，由用户
#                          自己在本机执行（部署脚本本身跑在目标机上，没法反向连回
#                          本机）。
#   --scout-local-src <path>  同上，QuantScout 版本。
#   --skip-data-sync       跳过 paper_ledger*/ 的 rsync 指引（新机会用 paper init
#                          重新建台账，不延续旧计时）。
#   --yes                  跳过所有交互确认（rustup 安装确认、cron 写入确认）。
#   --force-deploy         数据源可达性探测失败时仍然继续（默认探测失败直接退出——
#                          海外 VPS 连不上境内数据源是真实风险，宁可部署前就发现，
#                          不要等每天的 daily_update.py 跑起来才发现）。
#   -h / --help            打印这段说明。
#
# 幂等性：每一步都设计成可以安全重跑——git pull（不是每次都 clone）、cargo build
# （增量编译）、cron 用标记注释行识别自己的条目（重复运行替换而非追加，见步骤 6）。
#
# 严格模式 + 兼容性纪律（macOS 上无法完整测试 Linux 行为，只能这样把风险降到最低）：
#   - `set -euo pipefail`：任何命令失败/引用未定义变量/管道中段失败都立即退出，
#     不会带着一个错误的中间状态继续往下走。
#   - 只用 bash 3.x 就有的语法：没有关联数组（declare -A）、没有 `${var,,}`/`${var^^}`
#     大小写转换、没有 `mapfile`/`readarray`、没有 nameref（local -n）——这些都是
#     bash 4+ 特性，老一点的发行版/精简镜像可能还在 3.2（macOS 自带的就是 3.2，
#     这也是为什么"没装 bash4 就能测语法"这件事本身有意义）。

set -euo pipefail

# ---------------------------------------------------------------------------
# 参数解析
# ---------------------------------------------------------------------------

REPO_DIR="${HOME}/quant"
REPO_URL=""
SCOUT_REPO_URL=""
LOCAL_SRC=""
SCOUT_LOCAL_SRC=""
SKIP_DATA_SYNC=0
ASSUME_YES=0
FORCE_DEPLOY=0

usage() {
  sed -n '2,40p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
  case "$1" in
    --repo-dir) REPO_DIR="$2"; shift 2 ;;
    --repo-url) REPO_URL="$2"; shift 2 ;;
    --scout-repo-url) SCOUT_REPO_URL="$2"; shift 2 ;;
    --local-src) LOCAL_SRC="$2"; shift 2 ;;
    --scout-local-src) SCOUT_LOCAL_SRC="$2"; shift 2 ;;
    --skip-data-sync) SKIP_DATA_SYNC=1; shift ;;
    --yes) ASSUME_YES=1; shift ;;
    --force-deploy) FORCE_DEPLOY=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *)
      echo "未知参数: $1（用 --help 看用法）" >&2
      exit 2
      ;;
  esac
done

QUANTBREW_DIR="${REPO_DIR}/QuantBrew"
QUANTSCOUT_DIR="${REPO_DIR}/QuantScout"

log() { echo "[deploy] $(date '+%Y-%m-%d %H:%M:%S') $*"; }
die() { echo "[deploy] 错误: $*" >&2; exit 1; }

confirm() {
  # 统一的"确认后继续"实现：--yes 直接放行；否则交互式 y/n（这是给人在目标机上
  # 现场跑的部署脚本，不是 quantbrew 那种"无交互"CLI二进制，交互式确认在这里是
  # 合适的，跟 CLAUDE.md 里对 `quantbrew` 本身"无交互"的要求不冲突——两者边界
  # 不同）。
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

# ---------------------------------------------------------------------------
# 步骤 0：数据源可达性探测（放最前，fail fast——海外 VPS 连不上境内数据源是
# 真实风险，其余步骤再顺利，这一条不过，整个部署也没有意义）。
# ---------------------------------------------------------------------------

log "步骤 0/7：数据源可达性探测"

if ! command -v curl >/dev/null 2>&1; then
  die "找不到 curl（连可达性探测本身都做不了）。下一步：先手动装好 curl \
（Debian/Ubuntu: sudo apt-get install -y curl），再重跑本脚本。"
fi

# 探测目标：腾讯行情接口（scripts/process_m3_target.py/daily_update.py 唯一数据源，
# 见 docs/P2-数据源笔记.md）。用一个真实存在的品种做一次轻量 GET，只关心连通性，
# 不解析响应内容。
PROBE_URL="https://qt.gtimg.cn/q=sh600519"
if curl -fsS --max-time 8 "$PROBE_URL" >/dev/null 2>&1; then
  log "数据源可达性探测通过（${PROBE_URL}）。"
else
  echo "" >&2
  echo "################################################################" >&2
  echo "# 警告：无法连通腾讯行情接口 ($PROBE_URL)                      #" >&2
  echo "# 本机很可能是海外 IP（境外访问腾讯行情接口经常被限制/超时）。 #" >&2
  echo "# scripts/daily_update.py / process_m3_target.py 完全依赖这个  #" >&2
  echo "# 接口——如果这里探测不通，部署完之后每天的数据更新也会失败。  #" >&2
  echo "################################################################" >&2
  echo "" >&2
  if [ "$FORCE_DEPLOY" -eq 1 ]; then
    log "（--force-deploy）忽略上面的警告，继续部署。"
  else
    die "数据源不可达，部署已中止。下一步：确认本机网络能访问境内站点\
（如果是海外 VPS，需要为抓取脚本配置可用的代理/前置节点），确认无误后可以加\
 --force-deploy 跳过这项检查强制继续（但每天的数据更新大概率还是会失败）。"
  fi
fi

# ---------------------------------------------------------------------------
# 步骤 1：前置工具检查 + rustup（不存在则安装）
# ---------------------------------------------------------------------------

log "步骤 1/7：前置工具检查"

for tool in git python3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    die "找不到 ${tool}。下一步：Debian/Ubuntu 上先 \`sudo apt-get update && sudo apt-get install -y git python3\`，再重跑本脚本。"
  fi
  log "  已找到: $tool ($(command -v "$tool"))"
done

if command -v cargo >/dev/null 2>&1; then
  log "  已找到: cargo ($(command -v cargo))"
else
  log "  未找到 cargo/rustup。"
  if confirm "是否现在用官方脚本安装 rustup（会执行 https://sh.rustup.rs ，来源可信但请自行判断）？"; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    # shellcheck disable=SC1090,SC1091
    . "${HOME}/.cargo/env"
    log "  rustup 安装完成: $(command -v cargo)"
  else
    die "没有 cargo 无法继续（步骤 3 要 \`cargo build --release\`）。下一步：手动安装 Rust 工具链后重跑本脚本。"
  fi
fi

# ---------------------------------------------------------------------------
# 步骤 2：拉取双仓库（QuantBrew + QuantScout）
# ---------------------------------------------------------------------------

log "步骤 2/7：拉取仓库"

sync_repo() {
  # $1=显示名 $2=目标目录 $3=git地址(可空) $4=本机源路径(可空，--local-src)
  name="$1"; dir="$2"; url="$3"; local_src="$4"

  if [ -n "$url" ]; then
    if [ -d "${dir}/.git" ]; then
      log "  ${name}: 已存在,执行 git pull（幂等）"
      ( cd "$dir" && git pull --ff-only )
    else
      log "  ${name}: 首次 clone 到 ${dir}"
      mkdir -p "$(dirname "$dir")"
      git clone "$url" "$dir"
    fi
    return 0
  fi

  if [ -n "$local_src" ]; then
    log "  ${name}: 未配置 git 远端，打印 rsync 命令模板（请在**本机**执行，本脚本跑在目标机上、无法反向连回本机）："
    echo ""
    echo "    rsync -az --delete --exclude target --exclude paper_ledger* \\"
    echo "      \"${local_src}/\" \"<目标机用户>@<目标机地址>:${dir}/\""
    echo ""
    return 0
  fi

  log "  ${name}: 既未提供 --repo-url 也未提供 --local-src，跳过——请手动准备好 ${dir} 目录后重跑本脚本\
（或补 --repo-url / --local-src 参数）。"
}

sync_repo "QuantBrew" "$QUANTBREW_DIR" "$REPO_URL" "$LOCAL_SRC"
# QuantScout 是独立姊妹项目（换池研究，见 docs/PROCESSING.md「候选一号立案」一节），
# 不在本仓库范围内——这里对它的 clone 流程做的是"跟 QuantBrew 同构"的假设（同样的
# git/rsync 模式），构建方式（步骤 3 只 cargo build 了 QuantBrew）跟 cron 里的
# scout_daily 脚本名（步骤 6）都只是沿用假设的既有约定，没有读过 QuantScout 自己
# 的源码/部署文档核实过——真正部署前请对照 QuantScout 仓库自己的说明确认。
sync_repo "QuantScout" "$QUANTSCOUT_DIR" "$SCOUT_REPO_URL" "$SCOUT_LOCAL_SRC"

# ---------------------------------------------------------------------------
# 步骤 3：编译 release 版 quantbrew
# ---------------------------------------------------------------------------

log "步骤 3/7：cargo build --release -p qb-cli"

if [ ! -f "${QUANTBREW_DIR}/Cargo.toml" ]; then
  die "${QUANTBREW_DIR} 下没有 Cargo.toml——步骤 2 没有成功拉到代码，不能编译。下一步：确认 --repo-url/--local-src，或手动把源码放到这个目录。"
fi
( cd "$QUANTBREW_DIR" && cargo build --release -p qb-cli )
log "  编译完成: ${QUANTBREW_DIR}/target/release/quantbrew"

# ---------------------------------------------------------------------------
# 步骤 4：台账与数据迁移
# ---------------------------------------------------------------------------

log "步骤 4/7：台账与数据迁移"
log "  data/ 走 git（已入库，步骤 2 的 git pull/clone 已经带过来了，不需要额外操作）。"

if [ "$SKIP_DATA_SYNC" -eq 1 ]; then
  log "  （--skip-data-sync）跳过 paper_ledger*/ 迁移指引。"
else
  echo ""
  echo "  paper_ledger*/ 是运行时状态（.gitignore 排除，不随 git 走），两种选择："
  echo "    A) 迁移旧台账（计时延续，候选的 20 交易日观察期不用重新计）："
  echo "         rsync -az <旧机>:<旧仓库路径>/paper_ledger* \"${QUANTBREW_DIR}/\""
  echo "    B) 不迁移，新机上 \`quantbrew paper init <config>\` 重新建（计时重数——"
  echo "       候选评估期从零开始，只在明确要重新起跑时才选这个）。"
  echo ""
fi

# ---------------------------------------------------------------------------
# 步骤 5：.env / notify_config.json（检测缺失只打印模板，不自动生成含密钥文件）
# ---------------------------------------------------------------------------

log "步骤 5/7：密钥类配置文件检查"

NOTIFY_CFG="${QUANTBREW_DIR}/scripts/notify_config.json"
if [ -f "$NOTIFY_CFG" ]; then
  log "  已存在: ${NOTIFY_CFG}（不覆盖）"
else
  log "  未找到 ${NOTIFY_CFG}——不会自动生成（含 webhook 密钥的文件不该由部署脚本代写）。"
  echo ""
  echo "    下一步二选一："
  echo "      1) 用 quantbrew 自带的配置命令（推荐，会做格式校验+设 600 权限）："
  echo "           ${QUANTBREW_DIR}/target/release/quantbrew notify set --type feishu --url <你的webhook地址>"
  echo "      2) 手动复制模板再编辑："
  echo "           cp ${QUANTBREW_DIR}/scripts/notify_config.json.template ${NOTIFY_CFG}"
  echo "           chmod 600 ${NOTIFY_CFG}"
  echo ""
fi

ENV_FILE="${QUANTBREW_DIR}/.env"
if [ -f "$ENV_FILE" ]; then
  log "  已存在: ${ENV_FILE}（不覆盖）"
else
  log "  未找到 ${ENV_FILE}——本项目当前没有强制要求的 .env 内容（数据源/引擎不需要\
密钥），如果你的部署环境有自定义环境变量需求，在这里手工建一份即可，脚本不代写。"
fi

# ---------------------------------------------------------------------------
# 步骤 6：cron 安装（幂等：用标记注释行识别自己的条目，重复运行替换而非追加）
# ---------------------------------------------------------------------------

log "步骤 6/7：cron 安装"

QUANTBREW_BIN="${QUANTBREW_DIR}/target/release/quantbrew"
PAPER_CONFIG="${QUANTBREW_DIR}/configs/paper_10.toml"
CRON_MARKER_SCOUT="# quantbrew-managed: scout_daily"
CRON_MARKER_PAPER="# quantbrew-managed: paper_daily"
CRON_LINE_SCOUT="20 16 * * 1-5 cd ${QUANTSCOUT_DIR} && ./scout_daily.sh >> scout_daily.log 2>&1 ${CRON_MARKER_SCOUT}"
CRON_LINE_PAPER="40 16 * * 1-5 cd ${QUANTBREW_DIR} && ./scripts/paper_daily.sh ${PAPER_CONFIG} ${QUANTBREW_BIN} >> paper_daily.log 2>&1 ${CRON_MARKER_PAPER}"

echo ""
echo "  将写入 crontab 的两行（工作日 16:20 scout_daily、16:40 paper_daily）："
echo "    ${CRON_LINE_SCOUT}"
echo "    ${CRON_LINE_PAPER}"
echo ""

if confirm "确认安装以上两行到 crontab？"; then
  # 幂等实现：先过滤掉旧的、带同一个标记注释的行，再把新行追加进去——不管是
  # "从来没装过"还是"重复运行想更新路径"，结果都是"每个标记只有一行,内容是
  # 最新的"，不会越装越多。用临时文件 + `crontab -` 整体替换,不用 sed -i
  # （不同发行版的 sed -i 语法有差异,这条路更稳）。
  OLD_CRON="$(crontab -l 2>/dev/null || true)"
  NEW_CRON="$(printf '%s\n' "$OLD_CRON" | grep -v -F "$CRON_MARKER_SCOUT" | grep -v -F "$CRON_MARKER_PAPER" || true)"
  NEW_CRON="$(printf '%s\n%s\n%s\n' "$NEW_CRON" "$CRON_LINE_SCOUT" "$CRON_LINE_PAPER" | sed '/^[[:space:]]*$/d')"
  printf '%s\n' "$NEW_CRON" | crontab -
  log "  cron 安装完成（幂等：重复运行本脚本会替换这两行,不会重复追加）。"
else
  log "  已跳过 cron 安装（可以之后手动执行本脚本，或自己 \`crontab -e\` 加入上面两行）。"
fi

# ---------------------------------------------------------------------------
# 步骤 7：完成自检
# ---------------------------------------------------------------------------

log "步骤 7/7：完成自检"

"$QUANTBREW_BIN" --version || die "quantbrew --version 失败——编译产物可能有问题。"

if [ -d "$QUANTSCOUT_DIR" ]; then
  log "  QuantScout 目录存在（${QUANTSCOUT_DIR}），\`scout universe\` 自检请参照该仓库自己的说明手动确认\
（本脚本不假设它的 CLI 具体用法，见步骤 2 的注释）。"
else
  log "  QuantScout 目录不存在，跳过 scout universe 自检。"
fi

if [ -f "$PAPER_CONFIG" ]; then
  "$QUANTBREW_BIN" paper status "$PAPER_CONFIG" || log "  paper status 返回非零（可能是还没 init/step 过，正常）。"
else
  log "  未找到 ${PAPER_CONFIG}，跳过 paper status 自检（换成你实际用的配置路径手动跑一遍）。"
fi

log "部署脚本执行完毕。"
