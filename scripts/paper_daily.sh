#!/usr/bin/env bash
# scripts/paper_daily.sh <paper.toml> [quantbrew二进制路径]
#
# SPEC-M6-增量.md §3："scripts/paper_daily.sh：daily_update.py && quantbrew paper step
# 的串联，非交易日自动跳过。"——给 crontab/launchd 用的"每个交易日收盘后跑一次"入口
# （建议 16:30 CST 之后，见 SPEC-M6-增量.md §0）。
#
# M12 加了 webhook 通知（scripts/paper_notify.py）：三种结局都要"有声"——"不想每天
# 开电脑，要推送"是这个功能的出发点，静默跑完（不管成功还是失败）就违背了这个目的。
# 通知调用全部套 `|| true`：webhook 挂了/超时绝不能拖累或打断整条数据+回测流水线，
# 通知失败顶多是"这次没收到推送"，不该变成"这次数据没更新"。未配置 webhook
# （见 scripts/paper_notify.py 的配置优先级说明）时 paper_notify.py 自己静默跳过、
# 退出码 0，不会在这里产生任何多余输出——现有行为（没配置通知就当没这回事）不变。
#
# 串联逻辑（尊重 daily_update.py 的退出码语义，见该脚本的 argparse 说明/docstring）：
#   0 = 成功或无新数据（含"今天不是交易日"——周末/节假日跑这个脚本，daily_update.py
#       抓不到比现有 CSV 更晚的数据，正常返回 0）-> 继续执行 quantbrew paper step
#       -> 成功推送台账快照通知
#   1 = 检出新公司行为事件，未用 --confirm-events 放行，本次更新已中止（账务安全优先）
#       -> **停止**，不执行 paper step，打印提示，推送"需人工确认"告警，退出码 1
#       （等人工核对公告后手动 `python3 scripts/daily_update.py --confirm-events`
#       再重跑本脚本）
#   2 = 数据更新失败（接口异常/数据连续性检查不过/未知标的等）-> **停止**，不执行
#       paper step，推送错误告警（附 daily_update.py 输出尾部），退出码 2
# 另外：`quantbrew paper step` 本身失败（对账不一致等）此前会被 `set -e` 直接中断、
# 不产生任何通知——"崩溃了但没人知道"正是这个任务要消灭的"静默即事故"，所以这里也
# 补了一路错误通知（详见下方 step 那段的错误处理）。
#
# "非交易日自动跳过"是怎么落地的（没有专门写"今天是不是交易日"的判断逻辑）：
# `quantbrew paper step <config>` 不传 `--as-of` 时默认取"数据里最新的一天"
# （见 qb-cli/src/paper/mod.rs::step_cmd）。周末/节假日运行本脚本时，daily_update.py
# 返回 0（无新数据），行情 CSV 里最新的一天仍然是上一个交易日；`paper step` 因此仍然
# 会 as_of 到那同一天，而那一天大概率已经在台账里记过账了——幂等地打印"已记账，无变化"
# 并正常退出，不是报错。两个既有机制（默认 as_of + 幂等）组合出"非交易日自动跳过"的
# 效果，不需要这个 shell 脚本自己再判断一遍交易日历。这也意味着非交易日会照常发一条
# "快照通知"（内容跟上一个交易日相同）——如果不想周末也收到推送，在 crontab/launchd
# 的调度规则里排除周末（下面 crontab 示例已经用 `1-5` 排除了）。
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

# 从 paper.toml 里粗略摘两个字段（纯 grep/sed，不引入 TOML 解析依赖）：
#   ledger_dir       -> 通知要读的台账文件路径
#   rebalance_days   -> 通知里"下次调仓预计"/"月均操作频率"文案要用的调仓周期
# 取不到就留空，paper_notify.py 对应地退化（ledger 用默认路径，rebalance_days
# 不传时那两处文案直接跳过），不会因为 grep 没匹配到就让整个脚本失败。
LEDGER_DIR="$(grep -E '^\s*ledger_dir\s*=' "$CONFIG" 2>/dev/null | head -1 | sed -E 's/^[^=]+=[[:space:]]*"([^"]*)".*/\1/' || true)"
LEDGER_DIR="${LEDGER_DIR:-paper_ledger}"
LEDGER_PATH="${LEDGER_DIR}/ledger.jsonl"

REBALANCE_DAYS="$(grep -E '^\s*rebalance_days\s*=' "$CONFIG" 2>/dev/null | head -1 | sed -E 's/^[^=]+=[[:space:]]*([0-9]+).*/\1/' || true)"
# 不用 bash 数组存"可选参数"：macOS 自带的 bash 是 3.2（BSD 许可证问题，苹果没跟进
# GPLv3 之后的版本），`set -u` 下对空数组取 "${arr[@]}" 会报 "unbound variable"
# （bash 4.4 才修，3.2 没有）——这个坑真的踩过，见下面 snapshot 那行改成 if/else
# 而不是数组展开的原因。

log "开始：数据更新 (daily_update.py) -> 模拟盘重跑 (quantbrew paper step)"

# 捕获 daily_update.py 的输出（同时照常打印到当前 stdout，不改变现有可见行为）：
# 分支1（blocked）要把这份 JSON 喂给 paper_notify.py 提取"检出了哪些新事件"；
# 分支2（error）要把尾部几行喂给 paper_notify.py 当"日志尾部"。用 `tee` 而不是只
# 静默捕获，保证 cron 日志（>> paper_daily.log）里的内容跟以前完全一样。
UPDATE_LOG="$(mktemp)"
trap 'rm -f "$UPDATE_LOG"' EXIT

set +e
python3 scripts/daily_update.py 2>&1 | tee "$UPDATE_LOG"
update_status="${PIPESTATUS[0]}"
set -e

case "$update_status" in
  0)
    log "数据更新完成（成功或无新数据/非交易日）"
    ;;
  1)
    log "检出新公司行为事件，daily_update.py 已中止等待人工确认——本次不执行 paper step。"
    log "下一步：核对公告后运行 \`python3 scripts/daily_update.py --confirm-events\`，再重新运行本脚本。"
    python3 scripts/paper_notify.py blocked < "$UPDATE_LOG" || log "（通知发送失败，不影响本次退出码）"
    exit 1
    ;;
  2)
    log "数据更新失败（见上方 daily_update.py 输出的 JSON，status=error/no_data 的标的）——本次不执行 paper step。"
    python3 scripts/paper_notify.py error < "$UPDATE_LOG" || log "（通知发送失败，不影响本次退出码）"
    exit 2
    ;;
  *)
    log "daily_update.py 返回未知退出码 ${update_status}，保守起见按错误处理，不执行 paper step。"
    python3 scripts/paper_notify.py error < "$UPDATE_LOG" || log "（通知发送失败，不影响本次退出码）"
    exit 2
    ;;
esac

log "执行: ${QUANTBREW_BIN} paper step ${CONFIG}"
set +e
"${QUANTBREW_BIN}" paper step "${CONFIG}" 2>&1 | tee "$UPDATE_LOG"
step_status="${PIPESTATUS[0]}"
set -e

if [[ "$step_status" -ne 0 ]]; then
  log "quantbrew paper step 失败（退出码 ${step_status}）——此前会被 set -e 直接中断且没有任何通知；补一条错误告警。"
  python3 scripts/paper_notify.py error < "$UPDATE_LOG" || log "（通知发送失败，不影响本次退出码）"
  exit 2
fi

log "推送当日快照通知..."
if [[ -n "$REBALANCE_DAYS" ]]; then
  python3 scripts/paper_notify.py snapshot --ledger "$LEDGER_PATH" --rebalance-days "$REBALANCE_DAYS" \
    || log "（通知发送失败，不影响本次退出码——数据和台账都已经正确落地）"
else
  python3 scripts/paper_notify.py snapshot --ledger "$LEDGER_PATH" \
    || log "（通知发送失败，不影响本次退出码——数据和台账都已经正确落地）"
fi

log "完成。"
