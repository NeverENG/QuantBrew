//! 交易历史与逐笔分析（SPEC-M17-增量.md）：回合（round trip）配对是纯函数，`run`/
//! `paper` 两个 CLI 入口共用同一份逻辑（契约原文："配对逻辑放 qb-report，CLI 只做
//! 编排"）。
//!
//! **胜率口径一致性**（契约原文的第一条易错点，M17.5 达成最终形态）：
//! [`crate::compute_win_rate`]（`Metrics.win_rate` 的唯一实现）内部直接调用本模块
//! 的 [`build_round_trips`] + [`round_trip_win_rate`]——不是"两份独立实现、写测试
//! 断言碰巧相等"，而是**只有一处配对逻辑**，`quantbrew run`/`walkforward` 报告表
//! 的胜率和 `quantbrew trades` 回合分析的胜率永远读同一个数字。`is_win` 的判定
//! 公式（`sell_proceeds - buy_cost > 0.0`，不含分红）是这唯一实现里的既定行为：
//! 分红仍然会被计入回合的**净盈亏额**（`net_pnl`）用于展示（契约原文"分红现金按
//! 持有期归入对应回合收益"），只是不参与胜负判定——一个回合完全可能"净盈亏额
//! （含分红）为正，但判定为负"（分红覆盖了交易本身的亏损），这是刻意的口径选择，
//! 不是遗留缺陷。
//!
//! （历史记录：M17 阶段 `compute_win_rate` 还是自己另一套不处理送转的"position-depth"
//! 累计，标的持仓期间发生送转会让它的份额永远回不到 0、从此漏计该标的后续全部
//! 回合——`momentum_10.toml` 真实数据验证过，真实回合数 113，旧实现只数出 81。
//! M17.5 正式授权修复：废弃旧实现，改为复用本模块。）
//!
//! 回合边界与账务规则严格镜像 `qb-engine::Engine::run` 的真实实现（步骤 0"公司行为
//! 在开盘撮合之前，按今日开盘前持仓处理"）：同一天的公司行为先于当天成交生效；
//! 分红只在"当天开盘前持仓 > EPS"时计入现金，送转只缩放股数（成本基础不变，
//! 现金分红/买入成本都是绝对金额，不随 `share_ratio` 缩放）；分红/送转本身不产生
//! 回合边界（"送转只调股数不切回合"）。

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use qb_core::{CorporateEventRecord, Fill, Side, Symbol};

/// 一个已配对完成（或仍在进行中）的回合。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RoundTrip {
    /// 1-based，按 `(open_date, symbol)` 全局排序编号——供交易流水表的"关联回合号"
    /// 列跟这张回合表互相对照。
    pub round_id: usize,
    pub symbol: Symbol,
    pub open_date: NaiveDate,
    /// `None` = 期末仍未平仓（"持仓中"）。
    pub close_date: Option<NaiveDate>,
    pub is_open: bool,
    /// 持有交易日数：`trading_dates`（调用方传入的完整交易日轴）里落在
    /// `[open_date, close_date 或数据末尾]` 闭区间内的天数。
    pub holding_days: usize,
    /// 净盈亏额（含分红，`None` = 仍持仓且调用方没能提供现价，无法估浮盈）。
    pub net_pnl: Option<f64>,
    /// `net_pnl / 累计买入成本`，`None` 的条件同 `net_pnl`（或买入成本为 0，不该
    /// 发生但防御性处理）。
    pub return_pct: Option<f64>,
    /// 本回合期间收到的分红现金合计（0 = 没有分红事件，不是"未知"）。
    pub dividends: f64,
    /// 本回合买卖成交的手续费合计（买入+卖出双向）。
    pub fee_total: f64,
    /// 是否"胜"——只对已平仓回合有定义（`None` = 仍持仓，胜负要等平仓才算数）；
    /// 判定公式**不含分红**，见模块文档"胜率口径一致性"。
    pub is_win: Option<bool>,
}

struct RoundAccum {
    open_date: NaiveDate,
    shares_open: f64,
    buy_cost: f64,
    sell_proceeds: f64,
    dividends: f64,
    fee_total: f64,
}

/// 按标的把成交/公司行为配对成回合（SPEC-M17-增量.md §2-B）。
///
/// - `trading_dates`：完整交易日轴（升序，仅用于计算 `holding_days`——`run` 报告的
///   调用方传 `equity_curve` 的日期列；`paper` 台账的调用方传全部台账记录的日期列，
///   两者语义都是"这段时间内实际存在数据的交易日"）。
/// - `latest_close`：标的 -> 现价，仅用于给仍持仓的回合估浮盈；查不到的标的对应
///   回合的 `net_pnl`/`return_pct` 为 `None`（"持仓中，浮盈未知"，不是 0）。
pub fn build_round_trips(
    fills: &[Fill],
    corporate_events: &[CorporateEventRecord],
    trading_dates: &[NaiveDate],
    latest_close: &BTreeMap<Symbol, f64>,
) -> Vec<RoundTrip> {
    let mut fills_by_symbol: BTreeMap<Symbol, Vec<&Fill>> = BTreeMap::new();
    for f in fills {
        fills_by_symbol.entry(f.symbol.clone()).or_default().push(f);
    }
    let mut events_by_symbol: BTreeMap<Symbol, Vec<&CorporateEventRecord>> = BTreeMap::new();
    for e in corporate_events {
        events_by_symbol
            .entry(e.symbol.clone())
            .or_default()
            .push(e);
    }

    let last_date = trading_dates.last().copied();
    let mut rounds: Vec<RoundTrip> = Vec::new();

    for (symbol, sym_fills) in &fills_by_symbol {
        let sym_events = events_by_symbol
            .get(symbol)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let mut dates: BTreeSet<NaiveDate> = BTreeSet::new();
        for f in sym_fills {
            dates.insert(f.date);
        }
        for e in sym_events {
            dates.insert(e.date);
        }

        let mut accum: Option<RoundAccum> = None;

        for &date in &dates {
            // 步骤 0：公司行为先于当天成交生效（镜像引擎顺序）。
            for e in sym_events.iter().filter(|e| e.date == date) {
                if let Some(acc) = accum.as_mut()
                    && acc.shares_open > qb_core::EPS
                {
                    acc.dividends += e.cash;
                    acc.shares_open *= e.share_ratio;
                }
                // 无持仓（`accum` 为 `None` 或份额≈0）：跟引擎一样，跳过、不产生记录。
            }

            // 步骤 1：当天成交。
            for f in sym_fills.iter().filter(|f| f.date == date) {
                match f.side {
                    Side::Buy => {
                        let acc = accum.get_or_insert(RoundAccum {
                            open_date: date,
                            shares_open: 0.0,
                            buy_cost: 0.0,
                            sell_proceeds: 0.0,
                            dividends: 0.0,
                            fee_total: 0.0,
                        });
                        acc.shares_open += f.shares;
                        acc.buy_cost += f.shares * f.price + f.fee;
                        acc.fee_total += f.fee;
                    }
                    Side::Sell => {
                        let Some(acc) = accum.as_mut() else {
                            // 无持仓却收到卖出成交：数据不该出现这种情况（引擎会拒单），
                            // 防御性地忽略而不是 panic——`trades` 是纯读取端，遇到异常
                            // 输入不应该让整个命令崩溃。
                            continue;
                        };
                        acc.shares_open -= f.shares;
                        acc.sell_proceeds += f.shares * f.price - f.fee;
                        acc.fee_total += f.fee;
                        if acc.shares_open.abs() < qb_core::EPS {
                            let closed = accum.take().expect("刚判断过 Some");
                            let pnl_ex_dividend = closed.sell_proceeds - closed.buy_cost;
                            let net_pnl = pnl_ex_dividend + closed.dividends;
                            rounds.push(RoundTrip {
                                round_id: 0, // 全部配对完成后统一重新编号
                                symbol: symbol.clone(),
                                open_date: closed.open_date,
                                close_date: Some(date),
                                is_open: false,
                                holding_days: count_trading_days(
                                    trading_dates,
                                    closed.open_date,
                                    date,
                                ),
                                net_pnl: Some(net_pnl),
                                return_pct: if closed.buy_cost > 0.0 {
                                    Some(net_pnl / closed.buy_cost)
                                } else {
                                    None
                                },
                                dividends: closed.dividends,
                                fee_total: closed.fee_total,
                                is_win: Some(pnl_ex_dividend > 0.0),
                            });
                        }
                    }
                }
            }
        }

        if let Some(acc) = accum {
            let end_date = last_date.unwrap_or(acc.open_date);
            let mark = latest_close.get(symbol).copied();
            let net_pnl = mark
                .map(|p| acc.sell_proceeds + acc.shares_open * p - acc.buy_cost + acc.dividends);
            rounds.push(RoundTrip {
                round_id: 0,
                symbol: symbol.clone(),
                open_date: acc.open_date,
                close_date: None,
                is_open: true,
                holding_days: count_trading_days(trading_dates, acc.open_date, end_date),
                net_pnl,
                return_pct: net_pnl.and_then(|p| {
                    if acc.buy_cost > 0.0 {
                        Some(p / acc.buy_cost)
                    } else {
                        None
                    }
                }),
                dividends: acc.dividends,
                fee_total: acc.fee_total,
                is_win: None,
            });
        }
    }

    rounds.sort_by(|a, b| {
        a.open_date
            .cmp(&b.open_date)
            .then_with(|| a.symbol.cmp(&b.symbol))
    });
    for (i, r) in rounds.iter_mut().enumerate() {
        r.round_id = i + 1;
    }
    rounds
}

fn count_trading_days(trading_dates: &[NaiveDate], start: NaiveDate, end: NaiveDate) -> usize {
    trading_dates
        .iter()
        .filter(|&&d| d >= start && d <= end)
        .count()
}

/// 给交易流水表用："这笔成交属于哪个回合"——回合按标的+时间区间互不重叠（同一标的
/// 在任意时刻至多一个"进行中"的回合），线性扫描找区间包含该日期的那一个即可。
pub fn round_id_for_fill(rounds: &[RoundTrip], symbol: &Symbol, date: NaiveDate) -> Option<usize> {
    rounds
        .iter()
        .find(|r| {
            &r.symbol == symbol && r.open_date <= date && r.close_date.is_none_or(|c| date <= c)
        })
        .map(|r| r.round_id)
}

/// 用回合列表重算胜率——只统计已平仓回合（`is_win.is_some()`），胜负判定公式跟
/// [`crate::compute_win_rate`] 一致（都是 `sell_proceeds - buy_cost > 0.0`，不含
/// 分红）。
///
/// **M17.5 之后就是 `compute_win_rate` 的实现本体**（该函数直接调用
/// `build_round_trips` + 本函数），不再是"两份独立实现、写测试断言碰巧相等"——
/// `quantbrew trades` 的回合分析和 `quantbrew run`/`walkforward` 报告表的
/// `Metrics.win_rate` 永远读同一套逻辑算出来的同一个数字（"不引入第二种口径"
/// 的终极形态：只有一种口径）。
pub fn round_trip_win_rate(rounds: &[RoundTrip]) -> Option<f64> {
    let closed: Vec<bool> = rounds.iter().filter_map(|r| r.is_win).collect();
    if closed.is_empty() {
        return None;
    }
    let wins = closed.iter().filter(|w| **w).count();
    Some(wins as f64 / closed.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qb_core::Side;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
    }

    fn fill(symbol: &str, side: Side, shares: f64, price: f64, fee: f64, date: NaiveDate) -> Fill {
        Fill {
            symbol: Symbol::from(symbol),
            side,
            shares,
            price,
            fee,
            date,
        }
    }

    fn all_dates() -> Vec<NaiveDate> {
        (1..=20).map(d).collect()
    }

    /// 黄金测试（契约要求"手算一段含加仓/减仓/清仓/分红/送转的成交序列"）：
    ///
    /// 标的 AAA，全程只有一个回合，依次发生：
    ///   d1  买 100 股 @ 10.00，费 5    -> 持仓 100，买入成本 1005
    ///   d3  买  50 股 @ 11.00，费 3    -> 持仓 150，买入成本 1005+553=1558（加仓）
    ///   d5  送转 share_ratio=2.0（无现金）-> 持仓 300（150×2），买入成本不变 1558
    ///   d7  卖 100 股 @  7.00，费 4    -> 持仓 200，卖出所得 696（减仓，仍持仓）
    ///   d9  分红 cash_per_share=0.20，当日持仓 200 -> 分红 40 元（累计分红 40）
    ///   d12 卖 200 股 @  8.00，费 6    -> 卖出所得 1594（100×7-4 + 200×8-6 = 696+1594=2290），
    ///       持仓归零 -> 回合平仓
    ///
    /// 手算净盈亏（含分红）= 卖出所得合计(696+1594=2290) - 买入成本(1558) + 分红(40)
    ///                    = 2290 - 1558 + 40 = 772
    /// 手算胜负判定（不含分红，口径同 compute_win_rate）= 2290 - 1558 = 732 > 0 -> 赢
    /// 手算收益率 = 772 / 1558 ≈ 0.49551...
    /// 手算持有天数（d1~d12 之间在 all_dates() 里的天数）= 12
    #[test]
    fn golden_round_trip_with_add_reduce_dividend_split_then_close() {
        let fills = vec![
            fill("AAA", Side::Buy, 100.0, 10.00, 5.0, d(1)),
            fill("AAA", Side::Buy, 50.0, 11.00, 3.0, d(3)),
            fill("AAA", Side::Sell, 100.0, 7.00, 4.0, d(7)),
            fill("AAA", Side::Sell, 200.0, 8.00, 6.0, d(12)),
        ];
        let events = vec![
            // d5：纯送转（无现金），此刻持仓 150（d3 买完之后、d7 卖之前）。
            CorporateEventRecord {
                symbol: Symbol::from("AAA"),
                date: d(5),
                shares_before: 150.0,
                cash_per_share: 0.0,
                cash: 0.0,
                share_ratio: 2.0,
                shares_after: 300.0,
            },
            // d9：纯分红，此刻持仓 200（d7 卖出减仓之后）。
            CorporateEventRecord {
                symbol: Symbol::from("AAA"),
                date: d(9),
                shares_before: 200.0,
                cash_per_share: 0.20,
                cash: 40.0,
                share_ratio: 1.0,
                shares_after: 200.0,
            },
        ];

        let rounds = build_round_trips(&fills, &events, &all_dates(), &BTreeMap::new());
        assert_eq!(rounds.len(), 1, "全程只应该配对出一个回合: {rounds:?}");
        let r = &rounds[0];
        assert_eq!(r.symbol, Symbol::from("AAA"));
        assert_eq!(r.open_date, d(1));
        assert_eq!(r.close_date, Some(d(12)));
        assert!(!r.is_open);
        assert_eq!(r.holding_days, 12);
        assert!(
            (r.net_pnl.unwrap() - 772.0).abs() < 1e-9,
            "net_pnl={:?}",
            r.net_pnl
        );
        assert_eq!(r.is_win, Some(true));
        assert!((r.dividends - 40.0).abs() < 1e-9);
        assert!((r.fee_total - (5.0 + 3.0 + 4.0 + 6.0)).abs() < 1e-9);
        let expected_return = 772.0 / 1558.0;
        assert!((r.return_pct.unwrap() - expected_return).abs() < 1e-9);
    }

    #[test]
    fn open_round_uses_latest_close_to_estimate_unrealized_pnl() {
        let fills = vec![fill("BBB", Side::Buy, 100.0, 10.0, 5.0, d(1))];
        let mut latest_close = BTreeMap::new();
        latest_close.insert(Symbol::from("BBB"), 12.0);
        let rounds = build_round_trips(&fills, &[], &all_dates(), &latest_close);
        assert_eq!(rounds.len(), 1);
        let r = &rounds[0];
        assert!(r.is_open);
        assert_eq!(r.close_date, None);
        assert_eq!(r.is_win, None, "仍持仓的回合不该有胜负判定");
        // net_pnl = 100*12 - (100*10+5) = 1200 - 1005 = 195
        assert!((r.net_pnl.unwrap() - 195.0).abs() < 1e-9);
    }

    #[test]
    fn open_round_without_latest_close_reports_unknown_pnl_not_zero() {
        let fills = vec![fill("BBB", Side::Buy, 100.0, 10.0, 5.0, d(1))];
        let rounds = build_round_trips(&fills, &[], &all_dates(), &BTreeMap::new());
        assert_eq!(
            rounds[0].net_pnl, None,
            "没有现价时应该是 N/A，不是伪造的 0"
        );
        assert_eq!(rounds[0].return_pct, None);
    }

    #[test]
    fn multiple_rounds_for_same_symbol_are_numbered_separately() {
        let fills = vec![
            fill("CCC", Side::Buy, 100.0, 10.0, 1.0, d(1)),
            fill("CCC", Side::Sell, 100.0, 11.0, 1.0, d(2)),
            fill("CCC", Side::Buy, 50.0, 9.0, 1.0, d(4)),
            fill("CCC", Side::Sell, 50.0, 8.0, 1.0, d(5)),
        ];
        let rounds = build_round_trips(&fills, &[], &all_dates(), &BTreeMap::new());
        assert_eq!(rounds.len(), 2);
        assert_eq!(rounds[0].round_id, 1);
        assert_eq!(rounds[1].round_id, 2);
        assert_eq!(
            rounds[0].is_win,
            Some(true),
            "100*11-1 - (100*10+1) = 1099-1001=98>0"
        );
        assert_eq!(
            rounds[1].is_win,
            Some(false),
            "50*8-1 - (50*9+1) = 399-451=-52<0"
        );
    }

    #[test]
    fn round_id_for_fill_finds_the_containing_round() {
        let fills = vec![
            fill("CCC", Side::Buy, 100.0, 10.0, 1.0, d(1)),
            fill("CCC", Side::Sell, 100.0, 11.0, 1.0, d(2)),
            fill("CCC", Side::Buy, 50.0, 9.0, 1.0, d(4)),
        ];
        let rounds = build_round_trips(&fills, &[], &all_dates(), &BTreeMap::new());
        assert_eq!(
            round_id_for_fill(&rounds, &Symbol::from("CCC"), d(1)),
            Some(1)
        );
        assert_eq!(
            round_id_for_fill(&rounds, &Symbol::from("CCC"), d(2)),
            Some(1)
        );
        assert_eq!(
            round_id_for_fill(&rounds, &Symbol::from("CCC"), d(4)),
            Some(2)
        );
        assert_eq!(
            round_id_for_fill(&rounds, &Symbol::from("CCC"), d(10)),
            Some(2),
            "d4 开仓后未平仓，之后任意日期都仍属于回合2"
        );
    }

    /// M17.5：`compute_win_rate` 内部就是"`build_round_trips` + `round_trip_win_rate`"
    /// （单一事实源，见 `compute_win_rate` 文档），这条测试锁死两者**永远相等**——
    /// 不再是"碰巧应该相等、写测试断言一下"，而是同一段代码路径的必然结果；纯交易
    /// 序列 + 独立注入的分红事件都不应该让胜率数字产生分歧（胜负判定本来就不含
    /// 分红，两条路径共用同一个判定公式）。
    #[test]
    fn round_trips_win_rate_matches_compute_win_rate_with_and_without_dividends() {
        let fills = vec![
            fill("DDD", Side::Buy, 100.0, 10.0, 1.0, d(1)),
            fill("DDD", Side::Sell, 100.0, 9.0, 1.0, d(2)), // 输
            fill("DDD", Side::Buy, 100.0, 10.0, 1.0, d(3)),
            fill("DDD", Side::Buy, 50.0, 10.0, 1.0, d(4)),
            fill("DDD", Side::Sell, 80.0, 12.0, 1.0, d(5)), // 减仓，未平
            fill("DDD", Side::Sell, 70.0, 13.0, 1.0, d(6)), // 平仓，赢
        ];
        let events = vec![CorporateEventRecord {
            symbol: Symbol::from("DDD"),
            date: d(5),
            shares_before: 150.0,
            cash_per_share: 0.5,
            cash: 75.0,
            share_ratio: 1.0,
            shares_after: 150.0,
        }];

        let rounds_no_div = build_round_trips(&fills, &[], &all_dates(), &BTreeMap::new());
        let rounds_with_div = build_round_trips(&fills, &events, &all_dates(), &BTreeMap::new());

        assert_eq!(
            round_trip_win_rate(&rounds_no_div),
            crate::compute_win_rate(&fills, &[])
        );
        assert_eq!(
            round_trip_win_rate(&rounds_with_div),
            crate::compute_win_rate(&fills, &events),
            "分红事件不应该改变胜率口径（胜负判定不含分红，见模块文档）"
        );
    }

    /// M17.5 黄金测试（契约第 4 条："含送转标的的胜率手算场景，借 M17 已有手算数据
    /// 即可"）：这是 M17 阶段发现"`compute_win_rate` 不处理送转会永久漏计回合"的
    /// 最小复现场景，当时用来证明两者会分歧；修复后（`compute_win_rate` 复用
    /// `build_round_trips`）这条测试反过来证明两者**手算一致**——单一事实源之后，
    /// 不再存在"分歧"这个状态。
    ///
    /// 手算：标的 EEE，d1 买 1000 股 @10（成本 10001，含手续费 1），d2 送转 1:1.2
    /// （份额变 1200，成本不变），d3 卖出全部 1200 股 @11（所得 13199，含手续费 1）。
    /// 净盈亏 = 13199 - 10001 = 3198 > 0 -> 赢；份额从 1000（买入）经送转到 1200、
    /// 再被 1200 股的卖出精确清零 -> 回合正确平仓，不是"从未平仓"。
    #[test]
    fn golden_win_rate_matches_hand_calculation_with_a_split_during_the_round() {
        let fills = vec![
            fill("EEE", Side::Buy, 1000.0, 10.0, 1.0, d(1)),
            // d2：送转 1:1.2（持仓变 1200 股）。
            fill("EEE", Side::Sell, 1200.0, 11.0, 1.0, d(3)), // 卖出全部真实份额，完全平仓、赢
        ];
        let events = vec![CorporateEventRecord {
            symbol: Symbol::from("EEE"),
            date: d(2),
            shares_before: 1000.0,
            cash_per_share: 0.0,
            cash: 0.0,
            share_ratio: 1.2,
            shares_after: 1200.0,
        }];

        let rounds = build_round_trips(&fills, &events, &all_dates(), &BTreeMap::new());
        assert_eq!(rounds.len(), 1);
        assert!(!rounds[0].is_open, "送转不该阻止回合正确平仓");
        assert_eq!(round_trip_win_rate(&rounds), Some(1.0));

        // 单一事实源之后，compute_win_rate 必须给出完全相同的结果——不再是"已知
        // 缺陷", 而是同一份配对逻辑的必然结果。
        assert_eq!(
            crate::compute_win_rate(&fills, &events),
            Some(1.0),
            "M17.5 修复后：compute_win_rate 应该正确处理送转，跟 round_trip_win_rate 手算一致"
        );
    }
}
