#!/usr/bin/env python3
"""
M3 标的池扩容 - 批量驱动脚本

对 SPEC-M3-增量.md §1 的 8 个新标的依次调用 process_m3_target.process_target()
（真实的抓取 -> 分层事件提取 -> adj_close 构造 -> 四项验证 -> 写 CSV 流程，
不是占位框架）。任一标的触发"配股"签名（s>1 且 D<0）或数据质检违规即被该
标的自身的 process_target() 隔离（不写文件、返回 status='isolated'），批量
继续处理其余标的，不中断整批。

输出仅打印到 stdout（结果表 + 隔离清单），不在仓库根目录写报告文件——
数据文件的落地位置是 data/ashare/，规范笔记见 docs/P2-数据源笔记.md。

用法：
    python3 scripts/batch_process_m3.py
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from process_m3_target import process_target  # noqa: E402

TARGETS = [
    ('510500', 'sh510500', '中证500ETF'),
    ('600036', 'sh600036', '招商银行'),
    ('601318', 'sh601318', '中国平安'),
    ('601988', 'sh601988', '中国银行'),
    ('000858', 'sz000858', '五粮液'),
    ('000001', 'sz000001', '平安银行'),
    ('002594', 'sz002594', '比亚迪'),
    ('600276', 'sh600276', '恒瑞医药'),
]


def main():
    passed, isolated = [], []

    print("=" * 78)
    print("M3 标的池扩容 - 批量处理")
    print("=" * 78)

    for code, sym, name in TARGETS:
        print(f"\n处理 {code} {name} ({sym}) ...", flush=True)
        result = process_target(code, sym, name)
        if result['status'] == 'passed':
            passed.append((code, name, result))
            print(f"  通过：{result['rows']} 行，{result['date_range'][0]}~{result['date_range'][1]}，"
                  f"{len(result['events'])} 事件，最大重构偏差 {result['max_reconstruction_rel_dev']:.2e}")
        else:
            isolated.append((code, name, result))
            print(f"  隔离：{result.get('reason', '未知原因')}")

    print("\n" + "=" * 78)
    print(f"结果：{len(passed)}/{len(TARGETS)} 合格")
    print("=" * 78)
    for code, name, r in passed:
        rel_diff = r['anchor']['rel_diff']
        anchor_str = f"{rel_diff*100:.2f}%" if rel_diff is not None else "N/A(实时行情抓取失败)"
        print(f"  {code} {name:8s} | {r['rows']:5d}行 | {r['date_range'][0]}~{r['date_range'][1]} | "
              f"{len(r['events']):2d}事件 | 重构偏差{r['max_reconstruction_rel_dev']:.2e} | "
              f"锚点差{anchor_str}")

    if isolated:
        print(f"\n隔离标的（{len(isolated)}个，不阻塞其余标的的处理）：")
        for code, name, r in isolated:
            print(f"  {code} {name}: {r.get('reason')}")

    # 隔离是数据质检设计好的正常结果（SPEC-M3 §2 "失败即隔离，不阻塞整批"），
    # 不代表脚本本身出错，因此这里始终返回 0；隔离清单已经打印在上面。
    return 0


if __name__ == '__main__':
    sys.exit(main())
