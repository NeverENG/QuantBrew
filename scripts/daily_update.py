#!/usr/bin/env python3
"""
SPEC-M6-增量.md §1 —— 数据侧增量更新管道。

设计取舍（写在最前面，因为它决定了"增量==全量"这条验收标准为什么能过）：

本脚本的"增量"**不是**"局部续算一段仿射模型状态再往后走"。那条路需要在没有
持久化 (alpha, beta) 状态的前提下，从旧文件的尾部一段重新估计出续算所需的
仿射参数——而 `process_m3_target.extract_events()` 的噪声带 `noise_band` 是
用序列**最前 40 天**一次性估出、之后固定不变地用一整段历史（见该文件里的
注释）。只取尾部一小段窗口重新估计，会算出一个不同的 noise_band，对尾部若干
天里任何"临界"残差的判定就可能和全量跑出来的不一样——"逐字节相同"这条硬要求
经不起这种数值巧合。

所以本脚本的"增量"实际做法是：**每次都重新拉取 2015-01-01 至今的完整原始价+hfq，
用和 process_m3_target.py 完全相同的确定性函数重算全量事件表和 adj_close**，
然后：
  1. 把重算结果里"旧文件已经有的日期段"逐字节比对旧文件——不一致就是旧数据被
     上游悄悄改过（或算法出现非确定性），直接报错并给出首个分歧行，不做任何写入
     （这就是 SPEC-M6 §1.2 要求的"与旧数据衔接处的连续性检查"）。
  2. 只把"新增日期段"追加写入 `{code}_daily.csv` / `{code}_events.csv`
     （旧文件的字节不动，只在文件末尾 append）。
  3. 新增日期段里如果出现新的公司行为事件（送转/分红），默认**中止**，把检出的
     事件参数打在 JSON 里；只有显式传 `--confirm-events` 才允许连同新事件一起写入
     （SPEC-M6 §1.3 的安全闸门：宁可停更一天，不可错账一笔）。

代价是每天都要重新拉取全量 hfq（不是只拉"新增那几天"），网络请求量没有随
历史变长而减少——用几分钟的额外网络时间换一个可以被构造性证明"增量==全量"
的实现，而不是一个"看起来大概率对"的局部续算算法。

用法：
    python3 scripts/daily_update.py                      # 更新 data/ashare/ 下全部标的
    python3 scripts/daily_update.py 600519 510500         # 只更新指定标的
    python3 scripts/daily_update.py --confirm-events      # 放行新检出的公司行为事件
    python3 scripts/daily_update.py --end-date 2026-08-14 # 自检/回放用，锁定截止日期

⚠️ `--confirm-events` 对本次运行里的**全部**标的一次性放行，不是逐标的确认。
   安全的操作方式是不带位置参数时**永远不加** `--confirm-events`；确认某个
   标的的新事件时，显式只点名那一个标的：
       python3 scripts/daily_update.py 510500 --confirm-events
   一次性对一批标的裸批准（`daily_update.py --confirm-events`，不点名）会把
   "宁可停更一天，不可错账一笔"的闸门变成一次性对全部标的（数量随 data/ashare/
   目录动态变化）的橡皮图章。

输出：JSON 打印到 stdout（每标的一条结果），供 scripts/paper_daily.sh 消费。
退出码：0 = 全部标的成功更新或本来就没有新数据；
       1 = 至少一个标的检出新事件但未 --confirm-events（等待人工确认，不是脚本故障）；
       2 = 至少一个标的出现真错误——数据连续性被破坏 / 质检违规 / 未知代码 / 年度分段
           请求重试 4 次后仍失败（FetchSegmentError，拒绝返回残缺历史）/ 整段
           2015~今天的原始价与复权价交集为空（no_data，不是"今天不开盘"，是接口
           故障或标的失效，绝不能让 paper_daily.sh 以为"没有新数据"就放行）。
"""
import argparse
import json
import sys
import time
from datetime import datetime
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))
from process_m3_target import (  # noqa: E402
    DATA_DIR, ROUND_DP, DAILY_HEADER, EVENTS_HEADER,
    apply_external_anchors, build_adj_close, extract_events, fetch_series,
    format_daily_row, format_event_row,
)

START_DATE = '2015-01-01'

# 标的间节流（批量礼貌值）：`fetch_series` 内部已经对"年度分段请求"做了 0.6~1.5s 的
# 节流（见 process_m3_target.py），这里额外加的是**标的之间**的节流——池子从 10 只
# 硬编码扩到 data/ashare/ 下全部标的（110+）后，不加这道闸门会在几分钟内对腾讯接口
# 打出上百个标的 × 多个年度分段的请求，比原先 10 标的的量级高一个数量级。
INTER_SYMBOL_THROTTLE_SECONDS = 2.0


def infer_market_prefix(code):
    """6 位代码 -> 腾讯接口市场前缀（sh/sz），推断规则跟
    `crates/qb-cli/src/add_symbol.rs::normalize_code`（SPEC-M29-增量.md §2）保持一致：
    先看两位前缀是不是 15/16（深交所场内基金），命中就是 sz；否则看首位数字
    （6→sh，0/3→sz，5→sh，沪市场内基金 510/511/518 等 ETF 段）；都不中返回 None
    （8/4/9 等未支持市场，跟 add_symbol.rs 的拒绝语义一致）。
    本脚本内自含这份映射规则（不 import add_symbol.rs——两边是 Python/Rust 各自的
    运行时，规则相同但不共享代码），修改任一边的规则时要记得同步另一边。"""
    if code[:2] in ('15', '16'):
        return 'sz'
    leading = code[0]
    if leading == '6':
        return 'sh'
    if leading in ('0', '3'):
        return 'sz'
    if leading == '5':
        return 'sh'
    return None


def discover_symbol_map(data_dir):
    """扫描 `data_dir` 下全部 `{code}_daily.csv`，动态推导 code -> 腾讯 symbol 映射，
    替代原先硬编码的 10 标的 `SYMBOL_MAP`——数据池已经通过 `quantbrew add-symbol` 扩容到
    100+ 只标的（候选二号 109 池、候选三号 511010/518880 等），硬编码清单不会自动跟着长。
    对每标的的抓取逻辑/质检/退出码语义没有任何影响，只是"要更新哪些代码"这份清单的
    来源从写死的字典换成了目录扫描。"""
    symbol_map = {}
    for daily_file in sorted(data_dir.glob('*_daily.csv')):
        code = daily_file.name[: -len('_daily.csv')]
        if len(code) != 6 or not code.isdigit():
            continue  # 目录里不应该有这种命名，跳过而不是报错——不是本脚本的职责
        prefix = infer_market_prefix(code)
        if prefix is None:
            continue  # 未知市场前缀（当前数据集里不会发生，见 add_symbol.rs 同款拒绝规则）
        symbol_map[code] = f'{prefix}{code}'
    return symbol_map


def _load_existing(code, data_dir):
    daily_path = data_dir / f"{code}_daily.csv"
    events_path = data_dir / f"{code}_events.csv"
    if not daily_path.exists() or not events_path.exists():
        return None
    with open(daily_path) as f:
        lines = f.read().splitlines()
    old_rows = lines[1:] if lines else []
    with open(events_path) as f:
        event_lines = f.read().splitlines()
    old_event_rows = event_lines[1:] if event_lines else []
    return daily_path, events_path, old_rows, old_event_rows


def update_target(code, sym, confirm_events=False, end_date=None, data_dir=None):
    data_dir = data_dir or DATA_DIR
    loaded = _load_existing(code, data_dir)
    if loaded is None:
        return {'code': code, 'status': 'error',
                'reason': f'{data_dir}/{code}_daily.csv 或 _events.csv 不存在，'
                          f'请先用 process_m3_target.py 建立初始文件'}
    daily_path, events_path, old_rows, old_event_rows = loaded
    old_dates = [r.split(',', 1)[0] for r in old_rows]
    last_date = old_dates[-1] if old_dates else None

    end = end_date or datetime.now().strftime('%Y-%m-%d')

    raw_map = fetch_series(sym, '', START_DATE, end)
    hfq_map = fetch_series(sym, 'hfq', START_DATE, end)
    dates = sorted(set(raw_map) & set(hfq_map))
    if not dates:
        return {'code': code, 'status': 'no_data',
                'reason': '腾讯接口本次抓取无重叠原始价/复权价数据（可能是接口临时故障）'}

    O = [float(raw_map[d][1]) for d in dates]
    C = [float(raw_map[d][2]) for d in dates]
    H = [float(raw_map[d][3]) for d in dates]
    L = [float(raw_map[d][4]) for d in dates]
    V = [int(float(raw_map[d][5])) for d in dates]
    HC = [float(hfq_map[d][2]) for d in dates]

    events, _seg_bounds, _seg_params, _residual_log = extract_events(dates, C, HC)
    events = apply_external_anchors(events, sym)
    for e in events:
        e['D'] = round(e['D'], ROUND_DP)
        e['s'] = round(e['s'], ROUND_DP)
    A = build_adj_close(dates, C, events)

    new_daily_lines = [format_daily_row(dates[i], O[i], H[i], L[i], C[i], V[i], A[i])
                        for i in range(len(dates))]
    new_event_lines = [format_event_row(e['date'], e['D'], e['s']) for e in events]

    # ---- 衔接处连续性检查：重算出的历史段必须与磁盘上旧文件逐字节一致 ----
    overlap_n = len(old_rows)
    if len(new_daily_lines) < overlap_n:
        return {'code': code, 'status': 'error',
                'reason': f'重算行数({len(new_daily_lines)}) < 旧文件行数({overlap_n})，'
                          f'腾讯接口本次返回的历史比已存档的还短，拒绝覆盖'}
    drift = []
    for i in range(overlap_n):
        if new_daily_lines[i] != old_rows[i]:
            drift.append({'line': i + 2, 'date': old_dates[i],
                           'old': old_rows[i], 'new': new_daily_lines[i]})
            if len(drift) >= 5:
                break
    if drift:
        return {'code': code, 'status': 'error',
                'reason': '旧数据段与重算结果不一致（上游历史数据被修改，或算法非确定性）——'
                          '静默漂移是模拟盘的头号敌人，拒绝写入',
                'first_drift': drift[0], 'drift_rows_shown': len(drift)}
    events_overlap_n = len(old_event_rows)
    if new_event_lines[:events_overlap_n] != old_event_rows:
        return {'code': code, 'status': 'error',
                'reason': '旧事件表与重算结果不一致（历史公司行为判定发生了变化）',
                'old_events_tail': old_event_rows[-3:], 'new_events_tail': new_event_lines[:events_overlap_n][-3:]}

    # ---- 找出真正新增的日期段 / 事件 ----
    new_rows_only = new_daily_lines[overlap_n:]
    new_dates_only = dates[overlap_n:]
    new_events_only = [e for e in events if last_date is None or e['date'] > last_date]

    if not new_rows_only:
        return {'code': code, 'status': 'no_new_data', 'rows_added': 0, 'last_date': last_date}

    if new_events_only and not confirm_events:
        return {
            'code': code, 'status': 'blocked_new_events',
            'reason': '检出新公司行为事件（送转/分红），默认中止——请人工核对公告后用 '
                      '--confirm-events 放行，未确认前不写入任何文件',
            'new_events': [{'ex_date': e['date'], 'cash_per_share': e['D'],
                             'share_ratio': e['s'], 'kind': e['kind']} for e in new_events_only],
            'rows_pending': len(new_rows_only),
        }

    # ---- 数据质检（既有四项，只查新增段）----
    violations = []
    for i in range(overlap_n, len(dates)):
        if L[i] > H[i] or not (L[i] - 1e-9 <= O[i] <= H[i] + 1e-9) or not (L[i] - 1e-9 <= C[i] <= H[i] + 1e-9):
            violations.append(f"{dates[i]}: OHLC 逻辑违规")
        if C[i] <= 0 or O[i] <= 0 or H[i] <= 0 or L[i] <= 0 or V[i] <= 0:
            violations.append(f"{dates[i]}: 非正价格或 volume<=0")
        if i > 0 and dates[i] <= dates[i - 1]:
            violations.append(f"{dates[i]}: 日期未严格递增")
    if violations:
        return {'code': code, 'status': 'error', 'reason': '新增段质检违规，拒绝写入',
                'violations': violations[:10]}

    # ---- 追加写入（旧字节不动，只在文件末尾 append）----
    # 顺序很重要：events.csv 先写，daily.csv 后写。如果两次写入之间进程被杀掉，
    # "events 领先于 daily" 是可检测的良性状态（SPEC-M2 §2 本来就会对"ex_date
    # 不在 daily.csv 交易日集合里"报警）；反过来"daily 领先于 events"会让磁盘上
    # 出现已经反映了某笔事件的 adj_close、却没有对应 events.csv 记录的行——
    # 下一次跑重构检验会静默算出错误的 adj_close，而不是报错。
    if new_events_only:
        with open(events_path, 'a') as f:
            for e in new_events_only:
                f.write(format_event_row(e['date'], e['D'], e['s']) + '\n')
    with open(daily_path, 'a') as f:
        for line in new_rows_only:
            f.write(line + '\n')

    return {
        'code': code, 'status': 'updated',
        'rows_added': len(new_rows_only),
        'date_range_added': [new_dates_only[0], new_dates_only[-1]],
        'last_date': dates[-1],
        'new_events': [{'ex_date': e['date'], 'cash_per_share': e['D'],
                         'share_ratio': e['s'], 'kind': e['kind']} for e in new_events_only],
    }


def main():
    parser = argparse.ArgumentParser(description='SPEC-M6 §1 数据侧增量更新管道')
    parser.add_argument('codes', nargs='*',
                         help='要更新的标的代码（默认：data/ashare/ 目录下扫描到的全部标的）')
    parser.add_argument('--confirm-events', action='store_true',
                         help='放行本次检出的新公司行为事件（默认不放行，中止等待人工确认）')
    parser.add_argument('--end-date', default=None,
                         help='仅用于自检/回放：锁定抓取截止日期（默认今天）')
    parser.add_argument('--data-dir', default=None,
                         help='覆盖默认的 data/ashare/ 目录（黄金测试等场景用副本目录，'
                              '不污染真实数据）')
    args = parser.parse_args()

    data_dir = Path(args.data_dir) if args.data_dir else DATA_DIR
    symbol_map = discover_symbol_map(data_dir)
    codes = args.codes or sorted(symbol_map.keys())
    results = {}
    for i, code in enumerate(codes):
        if i > 0:
            time.sleep(INTER_SYMBOL_THROTTLE_SECONDS)
        sym = symbol_map.get(code)
        if not sym:
            results[code] = {'code': code, 'status': 'error',
                              'reason': f'未知标的代码 {code}，{data_dir} 下没有扫描到 '
                                        f'{code}_daily.csv，或代码前缀不属于已知市场'}
            continue
        try:
            results[code] = update_target(code, sym, confirm_events=args.confirm_events,
                                           end_date=args.end_date, data_dir=data_dir)
        except Exception as ex:
            results[code] = {'code': code, 'status': 'error', 'reason': f'{type(ex).__name__}: {ex}'}

    print(json.dumps(results, indent=2, ensure_ascii=False))

    statuses = {r['status'] for r in results.values()}
    # 'no_data' can only happen if the raw/hfq intersection over the ENTIRE
    # 2015-to-today range came back empty -- unlike 'no_new_data' (which just
    # means no bar exists past last_date, the normal non-trading-day case),
    # this means the interface is down/rate-limited/symbol gone. Treat it as
    # a hard error, not a quiet "nothing to do" -- paper_daily.sh must not be
    # told it's safe to proceed to the paper step on a failed fetch.
    if 'error' in statuses or 'no_data' in statuses:
        sys.exit(2)
    if 'blocked_new_events' in statuses:
        sys.exit(1)
    sys.exit(0)


if __name__ == '__main__':
    main()
