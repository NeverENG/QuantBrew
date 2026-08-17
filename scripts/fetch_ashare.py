#!/usr/bin/env python3
"""
A股历史数据抓取脚本（前复权日线）
数据源：腾讯财经 ifzq.gtimg.cn (qfq 前复权接口)
仅依赖 Python 标准库 (urllib, json, datetime)
"""

import sys
import json
import urllib.request
import urllib.error
from datetime import datetime, timedelta
import time

def fetch_kline_data(symbol, output_path, start_date='2015-01-01', fqmode='qfq'):
    """
    从腾讯财经 API 获取 K 线数据并保存为 CSV
    采用分段请求策略避免超时

    Args:
        symbol: 股票代码，格式 "sh510300" (上海) 或 "sz000001" (深圳)
        output_path: 输出 CSV 文件路径
        start_date: 开始日期，格式 YYYY-MM-DD
        fqmode: 复权模式 "qfq"(前复权) 或 "hfq"(后复权)
    """

    # User-Agent
    headers = {
        'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
    }

    print(f"正在获取 {symbol} 数据（{fqmode}）...")
    print(f"起始日期: {start_date}")

    # 解析日期
    start_dt = datetime.strptime(start_date, '%Y-%m-%d')
    today_dt = datetime.now()

    # 用于累积所有数据
    all_klines = []

    # 按年分段请求
    current_dt = start_dt

    while current_dt < today_dt:
        # 计算当年的结束日期 (或今天，取较小值)
        next_year = current_dt.replace(year=current_dt.year + 1, day=1)
        segment_end_dt = min(next_year - timedelta(days=1), today_dt)

        segment_start = current_dt.strftime('%Y-%m-%d')
        segment_end = segment_end_dt.strftime('%Y-%m-%d')

        print(f"  获取 {segment_start} 到 {segment_end}...", end='', flush=True)

        # 腾讯接口 URL
        # param 格式: {市场代码}{股票代码},day,{起始日},{结束日},{条数},{复权模式}
        # 每年约 250 个交易日，建议条数 300
        url = (f"https://ifzq.gtimg.cn/appstock/app/fqkline/get?"
               f"param={symbol},day,{segment_start},{segment_end},300,{fqmode}")

        try:
            request = urllib.request.Request(url, headers=headers)
            with urllib.request.urlopen(request, timeout=30) as response:
                data = json.loads(response.read().decode('utf-8'))

            # 腾讯接口结构: data.{代码}.{mode}day
            # 代码格式: sh510300 -> 代码部分是 sh510300
            # 根据复权模式选择相应的数据key
            code_key = symbol

            if not data.get('data') or not data['data'].get(code_key):
                print(f" 无数据")
            else:
                # 尝试获取对应复权模式的数据
                day_key = f"{fqmode}day"  # 如 "qfqday" 或 "hfqday"
                klines = data['data'][code_key].get(day_key, [])

                if klines:
                    all_klines.extend(klines)
                    print(f" {len(klines)}条")
                else:
                    print(f" 无 {day_key}")

        except urllib.error.URLError as e:
            print(f" 网络错误: {e}")
            return False
        except json.JSONDecodeError as e:
            print(f" JSON解析错误: {e}")
            return False
        except Exception as e:
            print(f" 异常: {e}")
            return False

        # 移动到下一个分段
        current_dt = segment_end_dt + timedelta(days=1)

        # 间隔请求，避免过快
        time.sleep(0.5)

    if not all_klines:
        print("错误: 没有获取到数据")
        return False

    print(f"总共获取 {len(all_klines)} 条记录")

    # 解析并转换数据
    # 腾讯接口每条是数组: ["日期", "开", "收", "高", "低", "成交量", ...]
    # 字段顺序: 开,收,高,低 (与东财相同的陷阱!)
    # 需要转换为: date,open,high,low,close,volume,amount

    rows = [['date', 'open', 'high', 'low', 'close', 'volume', 'amount']]

    for kline in all_klines:
        if not isinstance(kline, list) or len(kline) < 6:
            print(f"警告: 行数据格式异常: {kline}")
            continue

        try:
            date_str = kline[0]
            open_price = float(kline[1])
            close_price = float(kline[2])
            high_price = float(kline[3])
            low_price = float(kline[4])
            volume_raw = int(float(kline[5]))

            # 验证日期格式 YYYY-MM-DD
            try:
                datetime.strptime(date_str, '%Y-%m-%d')
            except ValueError:
                print(f"警告: 日期格式错误: {date_str}")
                continue

            # 过滤无效数据: 腾讯接口对某些股票的早期前复权数据返回负数
            # 这是数据源的问题，需要过滤
            if open_price <= 0 or close_price <= 0 or high_price <= 0 or low_price <= 0:
                continue

            # 成交量处理: 腾讯可能以"手"为单位 (100股 = 1手)
            # 按原始值保留，笔记中说明
            volume = volume_raw

            # 成交额估算: 收盘价 × 成交量 × 100 (假设成交量单位是手)
            amount = close_price * volume * 100

            rows.append([
                date_str,
                f"{open_price:.3f}",
                f"{high_price:.3f}",
                f"{low_price:.3f}",
                f"{close_price:.3f}",
                str(volume),
                f"{amount:.0f}"
            ])

        except (ValueError, IndexError, TypeError) as e:
            print(f"警告: 行解析错误 {kline} - {e}")
            continue

    # 去重 (按date)
    seen = set()
    unique_rows = [rows[0]]
    for row in rows[1:]:
        if row[0] not in seen:
            seen.add(row[0])
            unique_rows.append(row)

    print(f"去重后: {len(unique_rows) - 1} 条记录")

    # 按日期排序 (升序)
    unique_rows[1:] = sorted(unique_rows[1:], key=lambda x: x[0])

    # 写入 CSV 文件
    with open(output_path, 'w', encoding='utf-8') as f:
        for row in unique_rows:
            f.write(','.join(row) + '\n')

    print(f"✓ 数据已保存到 {output_path}")
    print(f"  行数: {len(unique_rows) - 1}")
    if len(unique_rows) > 1:
        print(f"  日期范围: {unique_rows[1][0]} 至 {unique_rows[-1][0]}")
        print(f"  最新收盘价: {unique_rows[-1][4]}")

    return True

def main():
    if len(sys.argv) < 3:
        print("用法: python3 fetch_ashare.py <symbol> <输出路径> [复权模式]")
        print("")
        print("示例:")
        print("  python3 fetch_ashare.py sh510300 data/ashare/510300_daily.csv")
        print("  python3 fetch_ashare.py sh600519 data/ashare/600519_daily.csv hfq")
        print("")
        print("说明:")
        print("  symbol: 股票代码，格式 sh=上海，sz=深圳")
        print("          例: sh510300 (上海), sh600519 (上海)")
        print("  输出路径: CSV文件保存位置")
        print("  复权模式: qfq(前复权，默认) 或 hfq(后复权)")
        sys.exit(1)

    symbol = sys.argv[1]
    output_path = sys.argv[2]
    fqmode = sys.argv[3] if len(sys.argv) > 3 else 'qfq'

    success = fetch_kline_data(symbol, output_path, fqmode=fqmode)
    sys.exit(0 if success else 1)

if __name__ == '__main__':
    main()
