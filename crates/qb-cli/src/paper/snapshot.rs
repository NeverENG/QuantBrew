//! 共享快照渲染（SPEC-M11-增量.md §2）：`quantbrew paper step`（内存里刚重跑出的
//! 结果）和 `quantbrew paper status`（纯读台账）此前各自手写了一套几乎重复、措辞
//! 略有出入的排版代码（`print_snapshot`/旧版 `status_cmd`）。这次重排把"渲染"这件事
//! 抽成三个不碰数据来源的纯函数——`step`/`status` 只需要把各自拥有的数据整理成
//! 这几个函数要的形状（`BTreeMap<Symbol, f64>` 现价表，其余都是台账/重跑结果里
//! 现成的字段），调用之后拼起来即可，不会再让两条路径的排版分头漂移。
//!
//! 布局对应 SPEC 原文四点：
//! 1. `render_overview_line`——顶部一行大字概览：日期 | 权益及当日变动% | 相对基准；
//! 2. `render_positions_table`——持仓表：每票现价/成本/盈亏%/仓位%；
//! 3. `render_plan_block`——"明日操作计划"视觉突出；
//! 4. 三个函数各自在"没有内容"时都退化成一行，不刷屏（不需要单独的第四个函数）。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{Order, Position, Symbol};

use crate::color;

/// SPEC-M11-增量.md §2 第 1 条。`prev_equity`/`benchmark_equity` 为 `None`
/// （没有前一天记录 / 没配基准权益）时对应那一格显示 "N/A"，不是 0% ——"没有可比对象"
/// 和"变动恰好是 0%"是两件不同的事，不能含糊。
pub fn render_overview_line(
    date: NaiveDate,
    equity: f64,
    cash: f64,
    prev_equity: Option<f64>,
    benchmark_equity: Option<f64>,
    color_on: bool,
) -> String {
    let day_change = match prev_equity {
        Some(p) if p > 0.0 => {
            let chg = equity / p - 1.0;
            color::sign(chg, &format!("{:+.2}%", chg * 100.0), color_on)
        }
        _ => "N/A".to_string(),
    };
    let vs_bench = match benchmark_equity {
        Some(be) if be > 0.0 => {
            let excess = equity / be - 1.0;
            color::sign(excess, &format!("{:+.2}%", excess * 100.0), color_on)
        }
        _ => "N/A".to_string(),
    };
    format!(
        "{date} | 权益 {equity:.2}（当日变动 {day_change}） | 现金 {cash:.2} | 相对基准 {vs_bench}"
    )
}

/// SPEC-M11-增量.md §2 第 2 条：持仓表每票现价/成本/盈亏%/仓位%。
///
/// `prices`：调用方各自准备的"标的 -> 现价"表——`step` 从内存里 `sliced.bar_on` 现取，
/// `status` 从单独加载的一份行情数据里现取（见 `paper::status_cmd` 的加载与降级
/// 说明）；查不到现价的标的（数据缺口/加载失败）该行退化为"N/A"，不是整表失败——
/// 现价只是这张表的锦上添花列，不是台账本身携带的字段（`Position` 只有
/// shares/avg_cost/sellable）。
pub fn render_positions_table(
    positions: &BTreeMap<Symbol, Position>,
    prices: &BTreeMap<Symbol, f64>,
    total_equity: f64,
    color_on: bool,
) -> String {
    if positions.is_empty() {
        return "持仓: 空仓\n".to_string();
    }
    let mut out = format!("持仓 ({} 个标的):\n", positions.len());
    out.push_str(&format!(
        "  {:<10}{:>12}{:>12}{:>12}{:>11}{:>10}\n",
        "标的", "股数", "成本", "现价", "盈亏%", "仓位%"
    ));
    for (symbol, pos) in positions {
        match prices.get(symbol) {
            Some(&price) if pos.avg_cost > 0.0 && price > 0.0 => {
                let pnl = price / pos.avg_cost - 1.0;
                let weight_pct = if total_equity > 0.0 {
                    price * pos.shares / total_equity * 100.0
                } else {
                    0.0
                };
                let pnl_cell = color::sign(pnl, &format!("{:>10.2}%", pnl * 100.0), color_on);
                out.push_str(&format!(
                    "  {:<10}{:>12.1}{:>12.3}{:>12.3}{pnl_cell}{:>9.2}%\n",
                    symbol, pos.shares, pos.avg_cost, price, weight_pct
                ));
            }
            _ => {
                out.push_str(&format!(
                    "  {:<10}{:>12.1}{:>12.3}{:>12}{:>11}{:>10}\n",
                    symbol, pos.shares, pos.avg_cost, "N/A", "N/A", "N/A"
                ));
            }
        }
    }
    out
}

/// M19 D18 改进（`docs/PROCESSING.md` D18："暂估不是错，不声明才是错"）：`step`/
/// `status` 共用的横截面完整性提示。`stale` 是当日在标的池里、但查不到当天 bar 的
/// 标的清单（`paper::mod::compute_stale_symbols`）——原因不区分（数据源滞后到货/
/// 停牌/退市都会让当天没有一根 K 线），本函数不诊断原因，只如实标注"这些标的今天
/// 用的是最近一次已知价格估值，不是当天真实成交价"。空 slice 返回 `None`（不刷屏——
/// 绝大多数交易日横截面是完整的，不需要这行提示）。
pub fn render_provisional_notice(stale: &[Symbol], color_on: bool) -> Option<String> {
    if stale.is_empty() {
        return None;
    }
    let list = stale
        .iter()
        .map(|s| s.0.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(color::warn(
        &format!(
            "⚠ {} 个标的数据未到（{list}），今日权益为暂估值（沿用最近一次已知价格）",
            stale.len()
        ),
        color_on,
    ))
}

/// SPEC-M11-增量.md §2 第 3 条："明日操作计划"区块视觉突出（这是用户要执行的部分）。
/// `ref_prices`：参考价表（当日收盘价），查不到时该笔订单显示参考价 0.0（同旧版
/// `print_snapshot` 的既有退化行为，不是新增的容错——之前就是 `unwrap_or(0.0)`）。
pub fn render_plan_block(
    planned: &[Order],
    ref_prices: &BTreeMap<Symbol, f64>,
    color_on: bool,
) -> String {
    if planned.is_empty() {
        return "明日操作计划: 无\n".to_string();
    }
    let header = format!(
        "=== 明日操作计划（{} 笔待执行，参考价=当日收盘价）===",
        planned.len()
    );
    let footer = "=".repeat(header.chars().count());
    let mut out = String::new();
    out.push_str(&color::bold(&header, color_on));
    out.push('\n');
    for o in planned {
        let ref_price = ref_prices.get(&o.symbol).copied().unwrap_or(0.0);
        out.push_str(&format!(
            "  {:<4} {:<8} x {:>10.1}  参考价 {:>10.3}\n",
            o.side, o.symbol, o.shares, ref_price
        ));
    }
    out.push_str(&color::bold(&footer, color_on));
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    #[test]
    fn overview_line_shows_na_when_no_previous_day_or_benchmark() {
        let line = render_overview_line(d(1), 100_000.0, 5_000.0, None, None, false);
        assert!(line.contains("N/A"));
        assert!(
            !line.contains("+0.00%"),
            "没有前一天记录不应该被误判成 0% 变动: {line}"
        );
    }

    #[test]
    fn overview_line_computes_day_change_and_benchmark_excess() {
        let line = render_overview_line(
            d(2),
            110_000.0,
            5_000.0,
            Some(100_000.0),
            Some(105_000.0),
            false,
        );
        assert!(line.contains("+10.00%"), "{line}");
        // 相对基准 = 110000/105000 - 1 ≈ 4.76%
        assert!(line.contains("+4.76%"), "{line}");
    }

    #[test]
    fn positions_table_collapses_to_one_line_when_empty() {
        let table = render_positions_table(&BTreeMap::new(), &BTreeMap::new(), 100_000.0, false);
        assert_eq!(table, "持仓: 空仓\n");
    }

    #[test]
    fn positions_table_computes_pnl_and_weight_when_price_known() {
        let mut positions = BTreeMap::new();
        positions.insert(
            Symbol::from("SYN"),
            Position {
                shares: 100.0,
                avg_cost: 10.0,
                sellable: 100.0,
            },
        );
        let mut prices = BTreeMap::new();
        prices.insert(Symbol::from("SYN"), 11.0);
        let table = render_positions_table(&positions, &prices, 1_100.0, false);
        assert!(table.contains("10.00%"), "盈亏% = 11/10-1 = 10%: {table}");
        assert!(
            table.contains("100.00%"),
            "仓位% = 11*100/1100 = 100%: {table}"
        );
    }

    #[test]
    fn positions_table_degrades_to_na_when_price_missing() {
        let mut positions = BTreeMap::new();
        positions.insert(
            Symbol::from("SYN"),
            Position {
                shares: 100.0,
                avg_cost: 10.0,
                sellable: 100.0,
            },
        );
        let table = render_positions_table(&positions, &BTreeMap::new(), 1_100.0, false);
        assert!(table.contains("N/A"), "{table}");
    }

    #[test]
    fn provisional_notice_is_none_when_no_stale_symbols() {
        assert!(render_provisional_notice(&[], false).is_none());
    }

    #[test]
    fn provisional_notice_names_count_and_symbols_when_stale() {
        let stale = vec![Symbol::from("601318"), Symbol::from("601988")];
        let notice = render_provisional_notice(&stale, false).expect("应该有提示");
        assert!(notice.contains('2'), "{notice}");
        assert!(notice.contains("601318"), "{notice}");
        assert!(notice.contains("601988"), "{notice}");
        assert!(notice.contains("暂估"), "{notice}");
    }

    #[test]
    fn plan_block_collapses_to_one_line_when_empty() {
        assert_eq!(
            render_plan_block(&[], &BTreeMap::new(), false),
            "明日操作计划: 无\n"
        );
    }

    #[test]
    fn plan_block_lists_orders_with_reference_price() {
        let order = Order {
            symbol: Symbol::from("SYN"),
            side: qb_core::Side::Buy,
            shares: 100.0,
            signal_date: d(1),
        };
        let mut ref_prices = BTreeMap::new();
        ref_prices.insert(Symbol::from("SYN"), 12.34);
        let block = render_plan_block(std::slice::from_ref(&order), &ref_prices, false);
        assert!(block.contains("明日操作计划"));
        assert!(block.contains("SYN"));
        assert!(
            block.contains("12.340") || block.contains("12.34"),
            "{block}"
        );
    }

    #[test]
    fn colored_cells_do_not_change_visible_width_or_content() {
        // 上色只包裹，不应该改变数字本身——剥掉 ANSI 之后应该跟不上色版本逐字节相同。
        fn strip_ansi(s: &str) -> String {
            let mut out = String::new();
            let mut chars = s.chars();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    for c2 in chars.by_ref() {
                        if c2 == 'm' {
                            break;
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        let mut positions = BTreeMap::new();
        positions.insert(
            Symbol::from("SYN"),
            Position {
                shares: 100.0,
                avg_cost: 10.0,
                sellable: 100.0,
            },
        );
        let mut prices = BTreeMap::new();
        prices.insert(Symbol::from("SYN"), 11.0);
        let plain = render_positions_table(&positions, &prices, 1_100.0, false);
        let colored = render_positions_table(&positions, &prices, 1_100.0, true);
        assert!(colored.contains('\x1b'));
        assert_eq!(strip_ansi(&colored), plain);
    }
}
