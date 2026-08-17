//! 黄金测试（SPEC §8.2 第 2 条）：5 根 bar 的合成数据 + 固定信号序列，手算每日现金/持仓/
//! 权益/费用。覆盖：T+1 开盘成交、涨停拒单、手数取整、卖出印花税。
//!
//! ============================== 手算过程 ==============================
//!
//! 参数：initial_cash = 20,000.00；AShareRules{lot_size=100, limit_pct=0.099}；
//! AShareCost{commission_bps=2.5, min_commission=5.0, stamp_bps=5.0}；slippage_bps=0。
//! 单品种 "AAA"。固定信号序列（脚本回放策略，不用 SmaCross，避免策略内部状态影响
//! 黄金测试的可手算性）：
//!   d1 收盘 -> Signal{AAA, weight=0.253}
//!   d2 收盘 -> Signal{AAA, weight=1.0}
//!   d3 收盘 -> Signal{AAA, weight=0.0}
//!   d4、d5 收盘 -> 无信号
//!
//! bar 数据：
//!   d1: O=10.00 H=10.00 L=10.00 C=10.00
//!   d2: O=10.00 H=10.00 L=10.00 C=10.00
//!   d3: O=11.10 H=11.10 L=10.90 C=11.00   （相对 d2 收盘 10.00 涨 11.0% -> 涨停拒单）
//!   d4: O=11.00 H=11.00 L=11.00 C=11.00
//!   d5: O=11.00 H=11.00 L=11.00 C=11.00
//!
//! --- Day d1 ---
//! 开盘撮合：无挂单。日终解锁：无持仓。
//! 收盘：equity = cash(20,000.00) + 0 = 20,000.00。
//! Signal{weight=0.253}：目标市值 = 20,000.00*0.253 = 5,060.00；
//!   目标股数（按 d1 收盘 10.00 估算）= 5,060.00/10.00 = 506.00；当前持仓 0；
//!   差额 = 506.00 -> 生成 Buy 506 股的订单，入队 d2 开盘处理。
//! equity_curve[d1] = 20,000.00。
//!
//! --- Day d2 ---
//! 开盘撮合：处理 Buy 506 股订单。prev_close = d1.close = 10.00；today_bar.open = 10.00，
//!   涨幅 0%，不触发涨跌停。手数取整：floor(506/100)*100 = 500 -> Adjusted(506 -> 500)。
//!   成交价 = open*(1+0) = 10.00。notional = 500*10.00 = 5,000.00。
//!   佣金 = max(5,000.00*0.00025, 5.00) = max(1.25, 5.00) = 5.00（走最低佣金）。
//!   买入不收印花税，fee = 5.00。现金充足（5,005.00 <= 20,000.00），无需缩量。
//!   cash = 20,000.00 - 5,000.00 - 5.00 = 14,995.00。
//!   position(AAA): shares=500, avg_cost=10.00, sellable=0（T+1：今日买入今日不可卖）。
//! 日终解锁：sellable = shares = 500。
//! 收盘：equity = cash(14,995.00) + 500*close(d2=10.00) = 14,995.00 + 5,000.00 = 19,995.00。
//! Signal{weight=1.0}：目标市值 = 19,995.00*1.0 = 19,995.00；
//!   目标股数（按 d2 收盘 10.00 估算）= 19,995.00/10.00 = 1,999.50；当前持仓 500；
//!   差额 = 1,999.50 - 500 = 1,499.50 -> 生成 Buy 1,499.50 股的订单，入队 d3 开盘处理。
//! equity_curve[d2] = 19,995.00。
//!
//! --- Day d3 ---
//! 开盘撮合：处理 Buy 1,499.50 股订单。prev_close = d2.close = 10.00；
//!   today_bar.open = 11.10；涨幅 = (11.10-10.00)/10.00 = 11.0% >= 9.9% -> 涨停拒单。
//!   Rejection 记录，portfolio 不变。
//! 日终解锁：sellable = shares = 500（不变，无新增持仓）。
//! 收盘：equity = cash(14,995.00) + 500*close(d3=11.00) = 14,995.00 + 5,500.00 = 20,495.00。
//! Signal{weight=0.0}：目标市值 = 0；目标股数 = 0；当前持仓 500；差额 = -500
//!   -> 生成 Sell 500 股（清仓）的订单，入队 d4 开盘处理。
//! equity_curve[d3] = 20,495.00。
//!
//! --- Day d4 ---
//! 开盘撮合：处理 Sell 500 股订单。prev_close = d3.close = 11.00；today_bar.open = 11.00，
//!   跌幅 0%，不触发跌停。sellable(500) >= 500，且 500 == position.shares -> 清仓，允许
//!   （即使非整手也允许，此处本就整手）。成交价 = 11.00。notional = 500*11.00 = 5,500.00。
//!   佣金 = max(5,500.00*0.00025, 5.00) = max(1.375, 5.00) = 5.00（走最低佣金）。
//!   印花税（仅卖出）= 5,500.00*0.0005 = 2.75。fee = 5.00 + 2.75 = 7.75。
//!   cash = 14,995.00 + 5,500.00 - 7.75 = 20,487.25。position(AAA) 清空，从 map 移除。
//! 日终解锁：无持仓。
//! 收盘：equity = cash(20,487.25) + 0 = 20,487.25。无信号。
//! equity_curve[d4] = 20,487.25。
//!
//! --- Day d5 ---
//! 开盘撮合：无挂单。日终解锁：无持仓。
//! 收盘：equity = 20,487.25（不变）。无信号。
//! equity_curve[d5] = 20,487.25。
//!
//! 汇总：fills = [Buy 500股@10.00 fee5.00 (d2), Sell 500股@11.00 fee7.75 (d4)]；
//! rejections = [Buy 1,499.50股 涨停拒单 (d3)]；总费用 = 5.00+7.75 = 12.75；
//! 期末 cash = 20,487.25，无持仓；总收益率 = (20,487.25-20,000.00)/20,000.00 = 2.43625%。
//! ======================================================================

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{Bar, Side, Symbol};
use qb_engine::{AShareCost, AShareRules, Engine};
use qb_testkit::ScriptedStrategy;

fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
}

fn bar(date: NaiveDate, open: f64, high: f64, low: f64, close: f64) -> Bar {
    Bar {
        date,
        open,
        high,
        low,
        close,
        volume: 100_000.0,
        amount: 1_000_000.0,
    }
}

const EPS: f64 = 1e-6;

#[test]
fn golden_5bar_t_plus_1_limit_up_lot_round_and_stamp_duty() {
    let symbol = Symbol::from("AAA");

    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 11.10, 11.10, 10.90, 11.00),
        bar(d(4), 11.00, 11.00, 11.00, 11.00),
        bar(d(5), 11.00, 11.00, 11.00, 11.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let mut strategy = ScriptedStrategy::new(
        "golden-script",
        vec![
            (
                d(1),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.253,
                }],
            ),
            (
                d(2),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 1.0,
                }],
            ),
            (
                d(3),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.0,
                }],
            ),
        ],
    );

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 20_000.00);

    // --- 权益曲线 ---
    let expected_equity = [
        (d(1), 20_000.00),
        (d(2), 19_995.00),
        (d(3), 20_495.00),
        (d(4), 20_487.25),
        (d(5), 20_487.25),
    ];
    assert_eq!(out.equity_curve.len(), expected_equity.len());
    for ((date, eq), (edate, eeq)) in out.equity_curve.iter().zip(expected_equity.iter()) {
        assert_eq!(date, edate);
        assert!((eq - eeq).abs() < EPS, "equity on {date}: got {eq}, want {eeq}");
    }

    // --- 成交记录：T+1 开盘成交 + 手数取整 + 印花税 ---
    assert_eq!(out.fills.len(), 2, "应恰好两笔成交: {:?}", out.fills);

    let buy = &out.fills[0];
    assert_eq!(buy.date, d(2), "买单应在 d2 开盘成交（T+1）");
    assert_eq!(buy.side, Side::Buy);
    assert!((buy.shares - 500.0).abs() < EPS, "手数取整：506 -> 500，got {}", buy.shares);
    assert!((buy.price - 10.00).abs() < EPS);
    assert!((buy.fee - 5.00).abs() < EPS, "最低佣金 5.00，got {}", buy.fee);

    let sell = &out.fills[1];
    assert_eq!(sell.date, d(4), "卖单应在 d4 开盘成交（T+1）");
    assert_eq!(sell.side, Side::Sell);
    assert!((sell.shares - 500.0).abs() < EPS);
    assert!((sell.price - 11.00).abs() < EPS);
    assert!(
        (sell.fee - 7.75).abs() < EPS,
        "佣金5.00+印花税2.75=7.75，got {}",
        sell.fee
    );

    // --- 拒单记录：涨停拒单 ---
    assert_eq!(out.rejections.len(), 1, "应恰好一笔拒单: {:?}", out.rejections);
    let rej = &out.rejections[0];
    assert_eq!(rej.date, d(3));
    assert_eq!(rej.order.side, Side::Buy);
    assert!((rej.order.shares - 1499.50).abs() < EPS);
    assert!(rej.reason.contains("涨停"), "拒单原因应提及涨停: {}", rej.reason);

    // --- 期末账户状态 ---
    assert!(out.final_portfolio.positions.is_empty(), "d4 已清仓");
    assert!(
        (out.final_portfolio.cash - 20_487.25).abs() < EPS,
        "期末现金应为 20,487.25，got {}",
        out.final_portfolio.cash
    );

    // --- 总费用 ---
    let total_fee: f64 = out.fills.iter().map(|f| f.fee).sum();
    assert!((total_fee - 12.75).abs() < EPS);
}

/// 现金不足缩量测试（补充覆盖，非黄金测试主场景）：weight=1.0 的满仓买入几乎必然因
/// 手续费而超出可用现金，验证 engine 的二分缩量能正确成交而不是整单被拒。
#[test]
fn full_weight_buy_shrinks_to_fit_cash_instead_of_rejecting() {
    let symbol = Symbol::from("BBB");
    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let mut strategy = ScriptedStrategy::single("full-weight", d(1), symbol, 1.0);
    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 20_000.00);

    assert_eq!(out.rejections.len(), 0, "满仓买入应缩量成交而非被拒: {:?}", out.rejections);
    assert_eq!(out.fills.len(), 1);
    let fill = &out.fills[0];
    // 目标股数 = 20000/10 = 2000，取整到手 2000（恰好整手），notional=20000，
    // 佣金 max(20000*0.00025,5)=5.0，总成本 20005 > 现金 20000 -> 需缩量一手到 1900。
    assert!((fill.shares - 1900.0).abs() < EPS, "应缩量到 1900 股，got {}", fill.shares);
    let notional = fill.shares * fill.price;
    assert!(notional + fill.fee <= 20_000.00 + EPS, "缩量后总成本不应超过现金");
}
