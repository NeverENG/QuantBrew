#!/usr/bin/env python3
"""
A股历史数据抓取脚本 —— 已被 scripts/process_m3_target.py 取代，仅作历史参考保留。
数据源：腾讯财经 ifzq.gtimg.cn
仅依赖 Python 标准库 (urllib, json, datetime)

⚠️ 已废弃：本脚本输出的 adj_factor（单一乘法复权因子）列不是仓库实际使用的契约。
腾讯复权口径是仿射变换 adj=α×raw+β 而非单一乘法因子（docs/PROCESSING.md D9），
单一 adj_factor 列无法正确表达公司行为；实际落地的 data/ashare/*_daily.csv 用的是
"原始价 + 自建总回报 adj_close + events.csv 公司行为事件表"（SPEC-M2 §1）。
新标的请使用 scripts/process_m3_target.py（分层事件提取 + 自建 adj_close + 四项验证）。

v2 格式说明（本脚本，仅供参考）：
- OHLC：不复权原始价（空 fq 参数，返回键名 "day"）
- adj_factor：后复权因子 = hfq_close / raw_close
"""

import sys
import json
import urllib.request
import urllib.error
from datetime import datetime, timedelta
import time

def fetch_kline_data_v2(symbol, output_path, start_date='2015-01-01'):
    """
    从腾讯财经 API 获取两套 K 线数据并生成 v2 CSV
    - 不复权原始价（空 fq 参数）
    - 后复权价（hfq）
    按日期对齐，计算复权因子

    Args:
        symbol: 股票代码，格式 "sh510300" (上海) 或 "sz000001" (深圳)
        output_path: 输出 CSV 文件路径
        start_date: 开始日期，格式 YYYY-MM-DD
    """

    headers = {
        'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
    }

    print(f"正在获取 {symbol} 数据（v2 格式：原始价 + hfq）...")
    print(f"起始日期: {start_date}")

    start_dt = datetime.strptime(start_date, '%Y-%m-%d')
    today_dt = datetime.now()

    # 分别累积两套数据
    raw_klines = {}  # date -> raw_data
    hfq_klines = {}  # date -> hfq_data

    # 按年分段请求
    current_dt = start_dt

    while current_dt < today_dt:
        next_year = current_dt.replace(year=current_dt.year + 1, day=1)
        segment_end_dt = min(next_year - timedelta(days=1), today_dt)

        segment_start = current_dt.strftime('%Y-%m-%d')
        segment_end = segment_end_dt.strftime('%Y-%m-%d')

        # 获取不复权原始价（空 fq 参数，键名为 "day"）
        print(f"  获取 {segment_start} 到 {segment_end}...", end='', flush=True)

        url_raw = (f"https://web.ifzq.gtimg.cn/appstock/app/fqkline/get?"
                   f"param={symbol},day,{segment_start},{segment_end},300,")

        try:
            request = urllib.request.Request(url_raw, headers=headers)
            with urllib.request.urlopen(request, timeout=30) as response:
                data_raw = json.loads(response.read().decode('utf-8'))

            code_key = symbol
            if data_raw.get('data') and data_raw['data'].get(code_key):
                klines_raw = data_raw['data'][code_key].get('day', [])
                for kline in klines_raw:
                    date_str = kline[0]
                    raw_klines[date_str] = kline

        except Exception as e:
            print(f" raw错误: {e}")
            return False

        # 获取后复权价（hfq）
        url_hfq = (f"https://web.ifzq.gtimg.cn/appstock/app/fqkline/get?"
                   f"param={symbol},day,{segment_start},{segment_end},300,hfq")

        try:
            request = urllib.request.Request(url_hfq, headers=headers)
            with urllib.request.urlopen(request, timeout=30) as response:
                data_hfq = json.loads(response.read().decode('utf-8'))

            if data_hfq.get('data') and data_hfq['data'].get(code_key):
                klines_hfq = data_hfq['data'][code_key].get('hfqday', [])
                for kline in klines_hfq:
                    date_str = kline[0]
                    hfq_klines[date_str] = kline

                print(f" {len(klines_raw)} raw + {len(klines_hfq)} hfq")

        except Exception as e:
            print(f" hfq错误: {e}")
            return False

        current_dt = segment_end_dt + timedelta(days=1)
        time.sleep(0.5)

    print(f"总共获取 {len(raw_klines)} 条原始价，{len(hfq_klines)} 条后复权价")

    # 对齐两个序列
    aligned_dates = sorted(set(raw_klines.keys()) & set(hfq_klines.keys()))
    print(f"对齐后: {len(aligned_dates)} 条记录")

    if not aligned_dates:
        print("错误: 两个序列没有公共日期")
        return False

    # 生成 v2 CSV
    rows = [['date', 'open', 'high', 'low', 'close', 'volume', 'amount', 'adj_factor']]

    for date_str in aligned_dates:
        raw = raw_klines[date_str]
        hfq = hfq_klines[date_str]

        raw_open = float(raw[1])
        raw_close = float(raw[2])
        raw_high = float(raw[3])
        raw_low = float(raw[4])
        volume = int(float(raw[5]))

        hfq_close = float(hfq[2])

        # 计算复权因子
        if raw_close <= 0:
            print(f"警告: {date_str} 原始收盘价 <= 0: {raw_close}")
            continue

        adj_factor = hfq_close / raw_close

        # 成交额估算：收盘价 × 成交量 × 100
        amount = raw_close * volume * 100

        rows.append([
            date_str,
            f"{raw_open:.3f}",
            f"{raw_high:.3f}",
            f"{raw_low:.3f}",
            f"{raw_close:.3f}",
            str(volume),
            f"{amount:.0f}",
            f"{adj_factor:.8f}"
        ])

    # 按日期排序（应该已经排序）
    rows[1:] = sorted(rows[1:], key=lambda x: x[0])

    # 去重
    seen = set()
    unique_rows = [rows[0]]
    for row in rows[1:]:
        if row[0] not in seen:
            seen.add(row[0])
            unique_rows.append(row)

    # 写入 CSV
    with open(output_path, 'w', encoding='utf-8') as f:
        for row in unique_rows:
            f.write(','.join(row) + '\n')

    print(f"✓ v2 CSV 已保存到 {output_path}")
    print(f"  行数: {len(unique_rows) - 1}")
    if len(unique_rows) > 1:
        print(f"  日期范围: {unique_rows[1][0]} 至 {unique_rows[-1][0]}")
        print(f"  最新收盘价: {unique_rows[-1][4]} 元（原始价）")
        print(f"  最新复权因子: {unique_rows[-1][7]}")

    return True

def main():
    if len(sys.argv) != 3:
        print("用法: python3 fetch_ashare.py <symbol> <输出路径>")
        print("")
        print("示例:")
        print("  python3 fetch_ashare.py sh510300 data/ashare/510300_daily.csv")
        print("  python3 fetch_ashare.py sh600519 data/ashare/600519_daily.csv")
        print("")
        print("输出: v2 格式 CSV（原始价 + adj_factor）")
        sys.exit(1)

    symbol = sys.argv[1]
    output_path = sys.argv[2]

    success = fetch_kline_data_v2(symbol, output_path)
    sys.exit(0 if success else 1)

if __name__ == '__main__':
    main()
