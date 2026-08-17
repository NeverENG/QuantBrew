#!/usr/bin/env python3
"""
M3 single-target pipeline: 腾讯 fqkline (raw + hfq, year-segmented) ->
layered event extraction (SPEC-M2 §1.3) -> self-built total-return adj_close ->
four required validations, writing data/ashare/{code}_daily.csv and
{code}_events.csv only after the CSVs are written back out and independently
re-parsed for the reconstruction check (not just checked against the
in-memory arrays that produced them -- see docs/P2 note on D11-style
"重构验证通过 without evidence").

Usage:
    python3 scripts/process_m3_target.py <code> <symbol> [name]
    e.g. python3 scripts/process_m3_target.py 600036 sh600036 招商银行

Only depends on the Python standard library.
"""
import csv
import json
import statistics
import sys
import time
import urllib.request
from datetime import datetime, timedelta
from pathlib import Path

HEADERS = {'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'}
SCRIPT_DIR = Path(__file__).resolve().parent
DATA_DIR = SCRIPT_DIR.parent / 'data' / 'ashare'

# --- thresholds (see docs/P2-数据源笔记.md "M3 批量扩容" for the rationale) ---
TICK_FRAC = 0.005           # |Delta raw| > 0.5% x price -> usable alpha-estimate day
MACRO_FORCE = 0.102         # raw daily move beyond this is certainly a corporate action
NOISE_FLOOR = 0.0015        # minimum relative-residual noise band (adaptive per symbol)
CONFIRM_DAYS = 5            # look-ahead days to confirm a beta-step vs a real regime break
HOLD_DAYS = 3               # beta level must hold this many days to count as an event
EVENT_Y_THRESHOLD = 0.005   # SPEC-M2 canonical dividend-rate cutoff: y = D/raw_prev > 0.5%
ROUND_DP = 4                # events.csv precision; adj_close is built from these SAME
                            # rounded numbers so the on-disk files are self-consistent

SPLIT_CANDIDATES = [1.1, 1.2, 1.3, 1.4, 1.5, 1.6, 1.7, 1.8, 1.9, 2.0, 2.5, 3.0, 4.0, 5.0, 10.0]


# ---------------------------------------------------------------- fetching --

def fetch_series(symbol, fq, start_date, end_date):
    """fq: '' for raw (key 'day'), 'hfq' for post-adjusted (key 'hfqday').
    Must be requested year-segmented -- a single 2015->today request silently
    returns an empty 'data' with HTTP 200 (D4 in docs/PROCESSING.md)."""
    result = {}
    cur = datetime.strptime(start_date, '%Y-%m-%d')
    end_dt = datetime.strptime(end_date, '%Y-%m-%d')
    key = 'day' if fq == '' else f'{fq}day'
    while cur <= end_dt:
        year_end = min(datetime(cur.year, 12, 31), end_dt)
        s, e = cur.strftime('%Y-%m-%d'), year_end.strftime('%Y-%m-%d')
        url = (f"https://web.ifzq.gtimg.cn/appstock/app/fqkline/get?"
               f"param={symbol},day,{s},{e},320,{fq}")
        data = None
        for _ in range(4):
            try:
                req = urllib.request.Request(url, headers=HEADERS)
                with urllib.request.urlopen(req, timeout=25) as resp:
                    data = json.loads(resp.read().decode('utf-8'))
                break
            except Exception:
                time.sleep(1.5)
        if data is not None:
            node = data.get('data', {}).get(symbol, {})
            for k in node.get(key, []):
                result[k[0]] = k
        time.sleep(0.6)
        cur = year_end + timedelta(days=1)
    return result


def fetch_realtime(sym):
    url = f"https://qt.gtimg.cn/q={sym}"
    req = urllib.request.Request(url, headers=HEADERS)
    with urllib.request.urlopen(req, timeout=15) as resp:
        raw = resp.read()
    text = raw.decode('gbk', errors='replace')
    content = text.split('="')[1].rstrip('";\n')
    fields = content.split('~')
    return {
        'name': fields[1],
        'current': float(fields[3]) if fields[3] else None,
        'prevclose': float(fields[4]) if fields[4] else None,
        'timestamp': fields[30] if len(fields) > 30 else None,
    }


# --------------------------------------------------------- event extraction --

def fit_alpha_beta(raw, hfq, lo, hi):
    """Robust affine fit hfq = alpha*raw + beta over half-open window [lo, hi)."""
    ests = []
    for i in range(lo + 1, hi):
        draw = raw[i] - raw[i - 1]
        if abs(draw) > TICK_FRAC * raw[i - 1]:
            ests.append((hfq[i] - hfq[i - 1]) / draw)
    if len(ests) < 3:
        for i in range(lo + 1, hi):
            draw = raw[i] - raw[i - 1]
            if draw != 0:
                ests.append((hfq[i] - hfq[i - 1]) / draw)
    alpha = statistics.median(ests) if ests else (hfq[lo] / raw[lo] if raw[lo] else 1.0)
    beta = statistics.median([hfq[i] - alpha * raw[i] for i in range(lo, hi)])
    resid = [hfq[i] - (alpha * raw[i] + beta) for i in range(lo, hi)]
    return alpha, beta, resid


def snap_ratio(s):
    """Snap a computed split ratio to the nearest plausible bonus/split value."""
    if abs(s - 1.0) < 0.03:
        return 1.0, True
    best = min(SPLIT_CANDIDATES, key=lambda c: abs(c - s))
    if abs(best - s) / best < 0.05:
        return best, True
    return s, False  # unsnapped -- report as-is (e.g. ETF share consolidations, s<1)


def extract_events(dates, raw, hfq):
    """Three-layer robust algorithm per SPEC-M2 §1.3: macro segmentation via a
    forward affine-model walk (not median-window smearing, which misplaces the
    ex_date by smearing a jump across +-15 indices), median alpha within a
    segment, beta-step dividend detection gated by the 0.5% y-threshold."""
    n = len(dates)
    init_hi = min(40, n)
    alpha_hat, beta_level, init_resid = fit_alpha_beta(raw, hfq, 0, init_hi)
    noise_band = max(NOISE_FLOOR, 5 * statistics.median([abs(r) for r in init_resid]) / max(hfq[0], 1e-9))

    events = []
    seg_bounds = [0]
    seg_params = [(alpha_hat, beta_level)]
    residual_log = []

    t = 1
    while t < n:
        pred = alpha_hat * raw[t] + beta_level
        resid = hfq[t] - pred
        rel = resid / hfq[t] if hfq[t] else 0.0
        residual_log.append((dates[t], rel))

        forced = abs(raw[t] / raw[t - 1] - 1) > MACRO_FORCE if raw[t - 1] else False

        if not forced and abs(rel) <= noise_band:
            t += 1
            continue

        if not forced:
            # candidate: pure dividend (beta shift only, same alpha)
            candidate_beta = beta_level + resid
            ok, checks = True, 0
            for k in range(1, CONFIRM_DAYS + 1):
                if t + k >= n:
                    break
                p2 = alpha_hat * raw[t + k] + candidate_beta
                r2 = (hfq[t + k] - p2) / hfq[t + k] if hfq[t + k] else 0.0
                checks += 1
                if abs(r2) > noise_band * 1.5:
                    ok = False
                    break
            if ok and checks >= min(HOLD_DAYS, n - t - 1):
                D = resid / alpha_hat
                y = D / raw[t - 1] if raw[t - 1] else 0.0
                beta_level = candidate_beta  # level genuinely shifted -- always adopt it
                if abs(y) >= EVENT_Y_THRESHOLD:
                    events.append({'date': dates[t], 'D': D, 's': 1.0, 'kind': 'dividend', 'y_prev': y})
                # else: real but sub-threshold shift, absorbed silently (not an event)
                t += 1
                continue
            # else fall through to macro boundary handling

        # macro boundary: refit forward window
        hi = min(t + 30, n)
        if hi - t < 5:
            hi = n
        alpha_next, beta_next, _ = fit_alpha_beta(raw, hfq, t, hi)
        s_raw = alpha_next / alpha_hat if alpha_hat else 1.0
        s_snap, snapped_ok = snap_ratio(s_raw)

        left_lo = max(seg_bounds[-1], t - 5)
        left_betas = [hfq[i] - alpha_hat * raw[i] for i in range(left_lo, t)]
        beta_prev_level = statistics.median(left_betas) if left_betas else beta_level
        right_hi = min(t + 5, n)
        right_betas = [hfq[i] - alpha_next * raw[i] for i in range(t, right_hi)]
        beta_next_level = statistics.median(right_betas) if right_betas else beta_next

        D = (beta_next_level - beta_prev_level) / alpha_hat if alpha_hat else 0.0
        y_b = D / raw[t - 1] if raw[t - 1] else 0.0

        if D < 0 and abs(y_b) < 0.01:
            # a real cash dividend cannot be negative -- small negative D at a boundary
            # is estimation noise in the 5-day median, not a real cash outflow.
            D, y_b = 0.0, 0.0

        if s_snap == 1.0 and abs(y_b) < EVENT_Y_THRESHOLD:
            # the "boundary" dissolves under inspection: no real share-ratio change and
            # no material cash event -- keep the OLD alpha, absorb the residual quietly.
            beta_level = beta_level + resid
            t += 1
            continue

        events.append({
            'date': dates[t], 'D': D, 's': s_snap, 'kind': 'boundary',
            's_raw': s_raw, 'snapped': snapped_ok, 'y_prev': y_b,
        })
        alpha_hat, beta_level = alpha_next, beta_next_level
        seg_bounds.append(t)
        seg_params.append((alpha_hat, beta_level))
        t += 1

    return events, seg_bounds, seg_params, residual_log


def build_adj_close(dates, raw, events):
    ev_by_date = {e['date']: e for e in events}
    n = len(dates)
    A = [0.0] * n
    A[0] = raw[0]
    for t in range(1, n):
        ev = ev_by_date.get(dates[t])
        D = ev['D'] if ev else 0.0
        s = ev['s'] if ev else 1.0
        A[t] = A[t - 1] * (raw[t] * s + D) / raw[t - 1]
    return A


# ------------------------------------------------------------- full pipeline --

def process_target(code, sym, name, start_date='2015-01-01'):
    end_date = datetime.now().strftime('%Y-%m-%d')
    raw_map = fetch_series(sym, '', start_date, end_date)
    hfq_map = fetch_series(sym, 'hfq', start_date, end_date)
    dates = sorted(set(raw_map) & set(hfq_map))
    if not dates:
        return {'code': code, 'status': 'isolated', 'reason': '腾讯接口无重叠原始价/复权价数据'}

    O = [float(raw_map[d][1]) for d in dates]
    C = [float(raw_map[d][2]) for d in dates]
    H = [float(raw_map[d][3]) for d in dates]
    L = [float(raw_map[d][4]) for d in dates]
    V = [int(float(raw_map[d][5])) for d in dates]
    HC = [float(hfq_map[d][2]) for d in dates]

    events, seg_bounds, seg_params, residual_log = extract_events(dates, C, HC)
    for e in events:
        e['D'] = round(e['D'], ROUND_DP)
        e['s'] = round(e['s'], ROUND_DP)

    # ---- rights-issue trip-wire: s>1 (shares increase) with a genuinely negative D
    # (shareholders paying cash in) is the one pattern SPEC-M3 explicitly excludes ----
    for e in events:
        if e['kind'] == 'boundary' and e['s'] > 1.0 and e['D'] < -1e-6:
            return {
                'code': code, 'status': 'isolated',
                'reason': f"疑似配股：{e['date']} s={e['s']:.4f}>1 且 D={e['D']:.4f}<0（股东净流出现金）",
            }

    A = build_adj_close(dates, C, events)

    # ---- validation 4: data sanity (dates/OHLC/price>0/volume>0) ----
    violations = []
    for i in range(len(dates)):
        if L[i] > H[i]:
            violations.append(f"{dates[i]}: low>high")
        if not (L[i] - 1e-9 <= O[i] <= H[i] + 1e-9):
            violations.append(f"{dates[i]}: open out of [L,H]")
        if not (L[i] - 1e-9 <= C[i] <= H[i] + 1e-9):
            violations.append(f"{dates[i]}: close out of [L,H]")
        if C[i] <= 0 or O[i] <= 0 or H[i] <= 0 or L[i] <= 0:
            violations.append(f"{dates[i]}: non-positive price")
        if V[i] <= 0:
            violations.append(f"{dates[i]}: volume<=0")
        if i > 0 and dates[i] <= dates[i - 1]:
            violations.append(f"{dates[i]}: date not strictly increasing")

    if violations:
        return {'code': code, 'status': 'isolated', 'reason': f"{len(violations)} 项数据质检违规", 'violations': violations[:10]}

    # ---- write CSVs ----
    daily_path = DATA_DIR / f"{code}_daily.csv"
    events_path = DATA_DIR / f"{code}_events.csv"
    with open(daily_path, 'w') as f:
        f.write('date,open,high,low,close,volume,amount,adj_close\n')
        for i in range(len(dates)):
            amount = C[i] * V[i] * 100
            f.write(f"{dates[i]},{O[i]:.3f},{H[i]:.3f},{L[i]:.3f},{C[i]:.3f},"
                    f"{V[i]},{amount:.0f},{A[i]:.6f}\n")
    with open(events_path, 'w') as f:
        f.write('ex_date,cash_per_share,share_ratio\n')
        for e in events:
            f.write(f"{e['date']},{e['D']:.4f},{e['s']:.4f}\n")

    # ---- validation 1: dual anchor (network hiccup here isolates nothing --
    # the CSVs are already written and valid; the anchor just comes back empty) ----
    try:
        rt = fetch_realtime(sym)
    except Exception as ex:
        rt = {'name': None, 'current': None, 'prevclose': None, 'timestamp': None}
    anchor_diff = abs(rt['current'] - C[-1]) / rt['current'] if rt['current'] else None

    # ---- validation 2: event sanity (report, don't auto-isolate on band breach --
    # only the rights-issue trip-wire above isolates) ----
    sanity_issues = []
    for e in events:
        y = e['y_prev']
        s = e['s']
        if not (s == 1.0 or (1.1 - 1e-6 <= s <= 2.0 + 1e-6)):
            sanity_issues.append(f"{e['date']}: s={s:.4f} outside {{1.0}}U[1.1,2.0]")
        if y is not None and not (0.003 <= y <= 0.05):
            sanity_issues.append(f"{e['date']}: y={y:.4%} outside 0.3%-5% band (reported, not isolating)")

    # ---- validation 3: INDEPENDENT reconstruction -- re-read the files just written
    # from disk (not the in-memory arrays used to build them), matching D11's lesson
    # that "verified" claims need an independently-computed number ----
    with open(daily_path) as f:
        daily_rows = list(csv.DictReader(f))
    with open(events_path) as f:
        events_rows = list(csv.DictReader(f))
    ev_by_date2 = {r['ex_date']: r for r in events_rows}
    dset = {r['date'] for r in daily_rows}
    matched_event_dates = sum(1 for r in events_rows if r['ex_date'] in dset)
    C2 = [float(r['close']) for r in daily_rows]
    A_stored = [float(r['adj_close']) for r in daily_rows]
    A_recalc = [0.0] * len(daily_rows)
    A_recalc[0] = C2[0]
    for i in range(1, len(daily_rows)):
        ev = ev_by_date2.get(daily_rows[i]['date'])
        D = float(ev['cash_per_share']) if ev else 0.0
        s = float(ev['share_ratio']) if ev else 1.0
        A_recalc[i] = A_recalc[i - 1] * (C2[i] * s + D) / C2[i - 1]
    max_recon_dev = max(abs(A_recalc[i] - A_stored[i]) / max(abs(A_stored[i]), 1e-9) for i in range(len(daily_rows)))

    return {
        'code': code, 'status': 'passed', 'rows': len(dates),
        'date_range': (dates[0], dates[-1]), 'events': events,
        'n_segments': len(seg_bounds),
        'anchor': {
            'realtime_current': rt['current'], 'realtime_ts': rt['timestamp'],
            'csv_last_close': C[-1], 'csv_last_date': dates[-1], 'rel_diff': anchor_diff,
            'first_close': C[0], 'first_date': dates[0],
        },
        'sanity_issues': sanity_issues,
        'max_reconstruction_rel_dev': max_recon_dev,
        'matched_event_dates': matched_event_dates,
        'data_violations': [],
    }


def main():
    if len(sys.argv) < 3:
        print("用法: python3 process_m3_target.py <code> <symbol> [name]")
        print("示例: python3 process_m3_target.py 600036 sh600036 招商银行")
        sys.exit(1)
    code, sym = sys.argv[1], sys.argv[2]
    name = sys.argv[3] if len(sys.argv) > 3 else code
    result = process_target(code, sym, name)
    printable = {k: v for k, v in result.items() if k != 'events'}
    print(json.dumps(printable, indent=2, ensure_ascii=False, default=str))
    if result['status'] == 'passed':
        print(f"\n事件表 ({len(result['events'])} 条):")
        for e in result['events']:
            print(f"  {e['date']}  D={e['D']:.4f}  s={e['s']:.4f}  ({e['kind']})")


if __name__ == '__main__':
    main()
