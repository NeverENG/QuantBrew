#!/usr/bin/env python3
"""
A股数据验证脚本
验证CSV文件的格式、数据完整性和逻辑一致性
"""

import sys
import csv
from datetime import datetime

def validate_csv(filepath, ticker_name=None):
    """
    验证CSV文件的数据质量

    Args:
        filepath: CSV文件路径
        ticker_name: 标的名称（用于输出）

    Returns:
        (valid: bool, errors: list, stats: dict)
    """

    if ticker_name is None:
        ticker_name = filepath.split('/')[-1].replace('_daily.csv', '')

    print(f"\n{'='*70}")
    print(f"验证: {ticker_name} ({filepath})")
    print(f"{'='*70}")

    try:
        rows = []
        with open(filepath, 'r', encoding='utf-8') as f:
            reader = csv.DictReader(f)
            rows = list(reader)
    except FileNotFoundError:
        print(f"✗ 文件不存在: {filepath}")
        return False, ["文件不存在"], {}
    except Exception as e:
        print(f"✗ 读取文件失败: {e}")
        return False, [str(e)], {}

    print(f"总行数: {len(rows)}")

    if len(rows) == 0:
        print(f"✗ 文件为空")
        return False, ["文件为空"], {}

    print(f"日期范围: {rows[0]['date']} 至 {rows[-1]['date']}")

    errors = []

    # 检查表头（v2 契约：原始价 OHLCVA + adj_close 自建总回报列，见 SPEC-M2 §1.1）
    required_headers = {'date', 'open', 'high', 'low', 'close', 'volume', 'amount'}
    allowed_headers = required_headers | {'adj_close'}
    actual_headers = set(rows[0].keys()) if len(rows) > 0 else set()

    for row in rows:
        row_headers = set(row.keys())
        if not required_headers.issubset(row_headers) or not row_headers.issubset(allowed_headers):
            errors.append(f"表头错误: 期望 {required_headers} (可选 adj_close), 得到 {row_headers}")
            break

    # 检查数据行
    for idx in range(len(rows)):
        row = rows[idx]
        line_num = idx + 2  # CSV行号（1=header, 2=第一条数据）

        try:
            date_str = row['date']
            o = float(row['open'])
            h = float(row['high'])
            l = float(row['low'])
            c = float(row['close'])
            v = int(row['volume'])
            a = float(row['amount'])

            # 检查日期格式
            try:
                curr_date = datetime.strptime(date_str, '%Y-%m-%d')
            except ValueError:
                errors.append(f"行{line_num}: 日期格式错误 '{date_str}'")
                continue

            # 检查 HLOC 关系
            if l > h:
                errors.append(f"行{line_num}: low({l:.6f}) > high({h:.6f})")

            if not (l <= o <= h):
                errors.append(f"行{line_num}: open({o:.6f}) 不在 [{l:.6f}, {h:.6f}]")

            if not (l <= c <= h):
                errors.append(f"行{line_num}: close({c:.6f}) 不在 [{l:.6f}, {h:.6f}]")

            if v <= 0:
                errors.append(f"行{line_num}: volume({v}) <= 0")

            if a <= 0:
                errors.append(f"行{line_num}: amount({a:.0f}) <= 0")

            if 'adj_close' in row and row['adj_close'] not in (None, ''):
                adj = float(row['adj_close'])
                if adj <= 0:
                    errors.append(f"行{line_num}: adj_close({adj:.6f}) <= 0")

            # 检查日期递增
            if idx > 0:
                prev_date = datetime.strptime(rows[idx-1]['date'], '%Y-%m-%d')
                if curr_date <= prev_date:
                    errors.append(
                        f"行{line_num}: date({date_str}) 不递增 "
                        f"(prev={rows[idx-1]['date']})"
                    )

        except ValueError as e:
            errors.append(f"行{line_num}: 数值转换错误 - {e}")
        except KeyError as e:
            errors.append(f"行{line_num}: 缺少字段 {e}")
        except Exception as e:
            errors.append(f"行{line_num}: 解析错误 - {e}")

    # 生成统计信息
    stats = {}
    if len(rows) > 0:
        try:
            closes = [float(r['close']) for r in rows]
            volumes = [int(r['volume']) for r in rows]
            stats = {
                'record_count': len(rows),
                'start_date': rows[0]['date'],
                'end_date': rows[-1]['date'],
                'price_min': min(closes),
                'price_max': max(closes),
                'price_first': float(rows[0]['close']),
                'price_last': float(rows[-1]['close']),
                'volume_min': min(volumes),
                'volume_max': max(volumes),
            }
        except Exception as e:
            errors.append(f"统计计算错误: {e}")

    # 输出结果
    if errors:
        print(f"✗ 发现 {len(errors)} 个错误:")
        for err in errors[:15]:
            print(f"  {err}")
        if len(errors) > 15:
            print(f"  ... 还有 {len(errors)-15} 个错误")
    else:
        print(f"✓ 数据验证通过")

    # 显示统计
    if stats:
        print(f"\n数据统计:")
        print(f"  记录数: {stats['record_count']}")
        print(f"  日期范围: {stats['start_date']} ~ {stats['end_date']}")
        print(f"  收盘价: {stats['price_min']:.3f} ~ {stats['price_max']:.3f}")
        print(f"    首日: {stats['price_first']:.3f}")
        print(f"    末日: {stats['price_last']:.3f}")
        print(f"  成交量: {stats['volume_min']} ~ {stats['volume_max']}")

    print(f"{'='*70}\n")

    return len(errors) == 0, errors, stats

def main():
    if len(sys.argv) < 2:
        print("用法: python3 validate_ashare.py <CSV文件1> [CSV文件2] ...")
        print("")
        print("示例:")
        print("  python3 validate_ashare.py data/ashare/510300_daily.csv")
        print("  python3 validate_ashare.py data/ashare/*.csv")
        sys.exit(1)

    all_valid = True
    all_stats = {}

    for filepath in sys.argv[1:]:
        valid, errors, stats = validate_csv(filepath)
        all_valid = all_valid and valid

        ticker = filepath.split('/')[-1].replace('_daily.csv', '')
        all_stats[ticker] = {'valid': valid, 'stats': stats}

    print(f"\n{'='*70}")
    print("验证总结:")
    for ticker, info in all_stats.items():
        status = "✓" if info['valid'] else "✗"
        count = info['stats'].get('record_count', 0) if info['stats'] else 0
        print(f"  {status} {ticker}: {count} 条记录")

    if all_valid:
        print("\n✓ 所有文件验证通过")
        sys.exit(0)
    else:
        print("\n✗ 发现数据问题")
        sys.exit(1)

if __name__ == '__main__':
    main()
