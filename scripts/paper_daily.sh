#!/usr/bin/env bash
# scripts/paper_daily.sh <paper.toml> [quantbrew二进制路径]
#
# SPEC-M6-增量.md §3："scripts/paper_daily.sh：daily_update.py && quantbrew paper step
# 的串联，非交易日自动跳过。"——给 crontab/launchd 用的"每个交易日收盘后跑一次"入口
# （建议 16:30 CST 之后，见 SPEC-M6-增量.md §0）。
#
# 串联逻辑（尊重 daily_update.py 的退出码语义，见该脚本的 argparse 说明/docstring）：
#   0 = 成功或无新数据（含"今天不是交易日"——周末/节假日跑这个脚本，daily_update.py
#       抓不到比现有 CSV 更晚的数据，正常返回 0）-> 继续执行 quantbrew paper step
#   1 = 检出新公司行为事件，未用 --confirm-events 放行，本次更新已中止（账务安全优先）
#       -> **停止**，不执行 paper step，打印提示，退出码 1（等人工核对公告后手动
#       `python3 scripts/daily_update.py --confirm-events` 再重跑本脚本）
#   2 = 数据更新失败（接口异常/数据连续性检查不过/未知标的等）-> **停止**，不执行
#       paper step，退出码 2
#
# "非交易日自动跳过"是怎么落地的（没有专门写"今天是不是交易日"的判断逻辑）：
# `quantbrew paper step <config>` 不传 `--as-of` 时默认取"数据里最新的一天"
# （见 qb-cli/src/paper/mod.rs::step_cmd）。周末/节假日运行本脚本时，daily_update.py
# 返回 0（无新数据），行情 CSV 里最新的一天仍然是上一个交易日；`paper step` 因此仍然
# 会 as_of 到那同一天，而那一天大概率已经在台账里记过账了——幂等地打印"已记账，无变化"
# 并正常退出，不是报错。两个既有机制（默认 as_of + 幂等）组合出"非交易日自动跳过"的
# 效果，不需要这个 shell 脚本自己再判断一遍交易日历。
#
# crontab 用法示例（每个交易日 16:35 CST 跑一次；不做"判断是不是交易日"的过滤，
# 交给上面说的机制自然处理周末/节假日）：
#   35 16 * * 1-5  cd /path/to/QuantBrew && ./scripts/paper_daily.sh configs/paper_10.toml >> paper_daily.log 2>&1
#
# macOS 优先用 launchd（见 scripts/com.quantbrew.paper-daily.plist.template）而不是
# crontab——launchd 是 macOS 原生机制，对"电脑睡眠错过运行时间"处理得更好
# （`StartCalendarInterval` + 系统唤醒时补跑），crontab 在 macOS 上更多是兼容层。

set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "用法: $0 <paper.toml 配置路径> [quantbrew 二进制路径，默认 'quantbrew']" >&2
  exit 2
fi

CONFIG="$1"
QUANTBREW_BIN="${2:-quantbrew}"

# 仓库根目录：不管这个脚本从哪个工作目录被调用（cron 的工作目录通常是 $HOME，
# 不是仓库根），data/ 相对路径都要能解析——同 README.md 里反复强调的"相对路径相对于
# 当前工作目录"约定，这里显式 cd 到仓库根，保证跟手动在仓库根运行 quantbrew 时行为一致。
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

log() { echo "[paper_daily] $(date '+%Y-%m-%d %H:%M:%S') $*"; }

log "开始：数据更新 (daily_update.py) -> 模拟盘重跑 (quantbrew paper step)"

set +e
python3 scripts/daily_update.py
update_status=$?
set -e

case "$update_status" in
  0)
    log "数据更新完成（成功或无新数据/非交易日）"
    ;;
  1)
    log "检出新公司行为事件，daily_update.py 已中止等待人工确认——本次不执行 paper step。"
    log "下一步：核对公告后运行 \`python3 scripts/daily_update.py --confirm-events\`，再重新运行本脚本。"
    exit 1
    ;;
  2)
    log "数据更新失败（见上方 daily_update.py 输出的 JSON，status=error/no_data 的标的）——本次不执行 paper step。"
    exit 2
    ;;
  *)
    log "daily_update.py 返回未知退出码 ${update_status}，保守起见按错误处理，不执行 paper step。"
    exit 2
    ;;
esac

log "执行: ${QUANTBREW_BIN} paper step ${CONFIG}"
"${QUANTBREW_BIN}" paper step "${CONFIG}"
log "完成。"
