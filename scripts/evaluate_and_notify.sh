#!/usr/bin/env bash
# scripts/evaluate_and_notify.sh <推荐清单.json 路径> [quantbrew evaluate 的其余参数...]
#
# M15：不改 Rust——`quantbrew evaluate` 已经把裁决表完整打印到 stdout（SPEC-M14
# §1 第3条），这里只是个薄包装：跑一次 evaluate，把输出里"裁决表段落"截出来，
# 管道给 scripts/paper_notify.py text 推送。跟 paper_daily.sh / scout_daily.sh
# 同一个思路：主命令的产出不变，通知是外挂的一层，失败不回头影响主命令的退出码
# 语义（除了"evaluate 自己就失败了"这一种情况——那种情况下确实没有裁决表可推）。
#
# 用法：
#   ./scripts/evaluate_and_notify.sh recommendations.json --top 3
#   ./scripts/evaluate_and_notify.sh recommendations.json --top 3 --confirm-events --library ./my_library
#   QUANTBREW_BIN=./target/release/quantbrew ./scripts/evaluate_and_notify.sh recommendations.json --top 1
#
# "裁决表段落"是怎么从 stdout 里截出来的（纯字符串锚点，不是正式契约）：
# `evaluate.rs::render_verdict_table()` 打印的表格以"代码"开头的表头行开始，
# 以"判级仅为筛选参考..."那一行结束——中间会跳过每个候选各自的
# "=== [i/N] 代码 (侦察分 x.xxxx) ===" 进度行，结尾也不含"评估归档已写入: ..."
# 那一行。这是字符串层面的耦合（表格渲染格式变了，这里的 awk 锚点要跟着改），
# 不是像 CSV 表头那样的正式数据契约——选择不改 Rust（任务边界要求"纯 scripts
# 层"）的代价就是这处脆弱性，写在这里免得以后看不懂为什么改了 render_verdict_table
# 的措辞会导致通知突然不推了。
#
# 退出码：
#   quantbrew evaluate 自身的退出码原样透传（失败就不推送，直接把这个退出码
#   带出去）；成功但没能从输出里截出裁决表（比如清单里没有可评估候选）算
#   "不是错误"，退出码仍是 0，只是跳过推送并在 stderr 说明原因。

set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "用法: $0 <推荐清单.json 路径> [quantbrew evaluate 的其余参数...]" >&2
  exit 2
fi

RECS_PATH="$1"
shift

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

QUANTBREW_BIN="${QUANTBREW_BIN:-quantbrew}"

log() { echo "[evaluate_and_notify] $(date '+%Y-%m-%d %H:%M:%S') $*" >&2; }

TMP_OUT="$(mktemp)"
trap 'rm -f "$TMP_OUT"' EXIT

log "执行: ${QUANTBREW_BIN} evaluate ${RECS_PATH} $*"
set +e
"${QUANTBREW_BIN}" evaluate "$RECS_PATH" "$@" 2>&1 | tee "$TMP_OUT"
eval_status="${PIPESTATUS[0]}"
set -e

if [[ "$eval_status" -ne 0 ]]; then
  log "quantbrew evaluate 失败（退出码 ${eval_status}）——没有裁决表可推，不推送。"
  exit "$eval_status"
fi

# 截取裁决表段落：见文件头注释的锚点说明。awk 三条规则依次是：
#   1) 遇到"代码"开头的表头行 -> 打开 flag
#   2) flag 打开期间 -> 打印当前行（含表头本身、分隔线、每个候选一行/多行、
#      空行、两行判级规则说明）
#   3) 遇到"判级仅为筛选参考"那一行 -> 打印完（第2条规则先处理）后关 flag 并
#      立刻退出，不会把后面的"评估归档已写入: ..."也带进去
VERDICT_TABLE="$(awk '/^代码/{flag=1} flag{print} /^判级仅为筛选参考/{flag=0; exit}' "$TMP_OUT")"

if [[ -z "$VERDICT_TABLE" ]]; then
  log "没能从 quantbrew evaluate 的输出里截出裁决表（表头锚点'代码'没匹配到），跳过推送。"
  log "不算错误：evaluate 本身已经成功跑完（见上面的完整输出）；常见原因是清单里"
  log "没有任何候选进入了标准评估电池，或者 render_verdict_table() 的渲染格式变了。"
  exit 0
fi

RECS_NAME="$(basename "$RECS_PATH")"
NOTIFY_SCRIPT="${REPO_ROOT}/scripts/paper_notify.py"

if [[ -f "$NOTIFY_SCRIPT" ]]; then
  log "推送裁决表（paper_notify.py 内部：未配置渠道会静默跳过，不是错误）..."
  echo "$VERDICT_TABLE" | python3 "$NOTIFY_SCRIPT" text --title "QuantBrew 评估裁决表：${RECS_NAME}" \
    || log "（通知发送失败，不影响本次退出码——evaluate 已经成功跑完，归档也已经落地）"
else
  log "scripts/paper_notify.py 不存在（同仓库理论上不该发生）——跳过推送。"
fi

log "完成。"
