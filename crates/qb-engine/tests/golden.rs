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
use qb_core::{Bar, CorporateEvent, RiskEventKind, Side, Symbol};
use qb_engine::{AShareCost, AShareRules, DrawdownConfig, Engine, RiskConfig};
use qb_testkit::ScriptedStrategy;

fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
}

/// SPEC-M2-增量.md v2：Bar 新增 adj_close 字段（复权收盘价直存）。这个既有黄金测试
/// 场景全程不涉及公司行为，adj_close 就设成等于 close（两者语义上确实相等——没有
/// 公司行为时复权价就是原始价），因此原有手算数字**完全不用重新推导**：现金/持仓/
/// 费用计算只依赖 open/high/low/close/volume/amount，这些一个没变。
fn bar(date: NaiveDate, open: f64, high: f64, low: f64, close: f64) -> Bar {
    Bar {
        date,
        open,
        high,
        low,
        close,
        volume: 100_000.0,
        amount: 1_000_000.0,
        adj_close: close,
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
        assert!(
            (eq - eeq).abs() < EPS,
            "equity on {date}: got {eq}, want {eeq}"
        );
    }

    // --- 成交记录：T+1 开盘成交 + 手数取整 + 印花税 ---
    assert_eq!(out.fills.len(), 2, "应恰好两笔成交: {:?}", out.fills);

    let buy = &out.fills[0];
    assert_eq!(buy.date, d(2), "买单应在 d2 开盘成交（T+1）");
    assert_eq!(buy.side, Side::Buy);
    assert!(
        (buy.shares - 500.0).abs() < EPS,
        "手数取整：506 -> 500，got {}",
        buy.shares
    );
    assert!((buy.price - 10.00).abs() < EPS);
    assert!(
        (buy.fee - 5.00).abs() < EPS,
        "最低佣金 5.00，got {}",
        buy.fee
    );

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
    assert_eq!(
        out.rejections.len(),
        1,
        "应恰好一笔拒单: {:?}",
        out.rejections
    );
    let rej = &out.rejections[0];
    assert_eq!(rej.date, d(3));
    assert_eq!(rej.order.side, Side::Buy);
    assert!((rej.order.shares - 1499.50).abs() < EPS);
    assert!(
        rej.reason.contains("涨停"),
        "拒单原因应提及涨停: {}",
        rej.reason
    );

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

    assert_eq!(
        out.rejections.len(),
        0,
        "满仓买入应缩量成交而非被拒: {:?}",
        out.rejections
    );
    assert_eq!(out.fills.len(), 1);
    let fill = &out.fills[0];
    // 目标股数 = 20000/10 = 2000，取整到手 2000（恰好整手），notional=20000，
    // 佣金 max(20000*0.00025,5)=5.0，总成本 20005 > 现金 20000 -> 需缩量一手到 1900。
    assert!(
        (fill.shares - 1900.0).abs() < EPS,
        "应缩量到 1900 股，got {}",
        fill.shares
    );
    let notional = fill.shares * fill.price;
    assert!(
        notional + fill.fee <= 20_000.00 + EPS,
        "缩量后总成本不应超过现金"
    );
}

/// SPEC-M2-增量.md v2 §5 第 1 条 a)：黄金测试新增"现金分红"场景。手算含"除息日现金
/// 入账 + 原始价撮合"的 4 bar 样例。
///
/// ============================== 手算过程 ==============================
///
/// 参数：initial_cash = 10,000.00；AShareRules::default()；AShareCost::default()
/// {commission_bps=2.5, min_commission=5.0, stamp_bps=5.0}；slippage_bps=0。单品种 "DDD"。
/// 固定信号序列：d1 收盘 -> Signal{weight=0.5}；d3 收盘 -> Signal{weight=0.0}。
/// 公司行为事件（v2：从独立事件文件加载，这里直接手工构造，不再从任何价格因子反推）：
///   CorporateEvent{symbol:DDD, ex_date:d3, cash_per_share:0.48, share_ratio:1.0}
///   （share_ratio=1.0 表示纯分红，不涉及送转）。
///
/// bar 数据（原始价）：
///   d1: O=H=L=C=10.00
///   d2: O=H=L=C=10.00   （买单 T+1 成交日）
///   d3: O=H=L=C=9.60    （除息日，ex_date；原始价的除息缺口不影响任何计算——
///                          现金分红金额是独立输入 0.48，不需要从价格反推）
///   d4: O=H=L=C=9.60    （卖单 T+1 成交日）
///
/// --- Day d1 ---
/// 无挂单、无持仓、无事件。equity = cash(10,000.00) = 10,000.00。
/// Signal{weight=0.5}：目标市值=10,000.00×0.5=5,000.00；目标股数(按 d1 收盘10.00估算)
///   =5,000.00/10.00=500.00；差额=500.00 -> Buy 500 股，入队 d2 开盘处理。
/// equity_curve[d1] = 10,000.00。
///
/// --- Day d2 ---
/// 无事件（d2 不是 ex_date）。开盘撮合 Buy 500：prev_close=d1.close=10.00，
///   today_bar.open=10.00，涨幅 0%，不触发涨跌停；500 股已整手，Pass。
///   成交价=10.00，notional=500×10.00=5,000.00。
///   佣金=max(5,000.00×0.00025, 5.00)=max(1.25, 5.00)=5.00（买入不收印花税）。
///   cash = 10,000.00 − 5,000.00 − 5.00 = 4,995.00。
///   position(DDD): shares=500, avg_cost=10.00, sellable=0（T+1，今日买入今日不可卖）。
/// 日终解锁：sellable = shares = 500。
/// 收盘 equity = cash(4,995.00) + 500×close(d2=10.00) = 4,995.00 + 5,000.00 = 9,995.00。
/// 无信号（脚本在 d2 未安排信号）。
/// equity_curve[d2] = 9,995.00。
///
/// --- Day d3（除息日）---
/// 步骤 0（公司行为，在开盘撮合之前）：DDD 在 d3 有事件，cash_per_share=0.48,
///   share_ratio=1.0。开盘前持仓 = 500 股（d2 收盘时的持仓，本日任何挂单尚未处理）。
///   cash += 500×0.48 = 240.00。cash = 4,995.00 + 240.00 = 5,235.00。
///   share_ratio=1.0 -> shares/avg_cost/sellable 都不变（500/10.00/500）。
/// 步骤 1（开盘撮合）：无挂单（d2 未生成订单）。
/// 日终解锁：sellable = shares = 500（不变）。
/// 收盘 equity = cash(5,235.00) + 500×close(d3=9.60) = 5,235.00 + 4,800.00 = 10,035.00。
/// Signal{weight=0.0}：目标股数=0；差额=0−500=−500 -> Sell 500股（清仓），入队 d4 开盘。
/// equity_curve[d3] = 10,035.00。
///
/// --- Day d4 ---
/// 无事件。开盘撮合 Sell 500：prev_close=d3.close=9.60，today_bar.open=9.60，跌幅 0%，
///   不触发跌停；sellable(500)>=500 且等于全部持仓 -> 清仓，Pass。
///   成交价=9.60，notional=500×9.60=4,800.00。
///   佣金=max(4,800.00×0.00025, 5.00)=max(1.20, 5.00)=5.00。
///   印花税(仅卖出)=4,800.00×0.0005=2.40。fee=5.00+2.40=7.40。
///   cash += 4,800.00 − 7.40 = 4,792.60。cash = 5,235.00 + 4,792.60 = 10,027.60。
///   position(DDD) 清空，从 map 移除。
/// 日终解锁：无持仓。收盘 equity = cash(10,027.60) + 0 = 10,027.60。无信号。
/// equity_curve[d4] = 10,027.60。
///
/// 汇总：fills=[Buy 500股@10.00 fee5.00(d2), Sell 500股@9.60 fee7.40(d4)]；
/// corporate_events=[DDD date=d3 shares_before=500 cash_per_share=0.48 cash=240.00
///   share_ratio=1.0 shares_after=500]；
/// 期末 cash=10,027.60，无持仓；总收益率=(10,027.60−10,000.00)/10,000.00=0.276%。
///
/// 现金流独立核对（不依赖上面逐日推演，从三笔现金流直接相加验证同一个期末现金）：
///
/// - 起始 10,000.00
/// - 买入 notional 5,000.00、买入佣金 5.00（d2，减项）
/// - 分红 240.00（d3，加项）
/// - 卖出 notional 4,800.00、卖出费用 7.40（d4，卖出净得 4,792.60，加项）
///
/// 合计：10,000.00 − 5,005.00 + 240.00 + 4,792.60 = 10,027.60，与逐日推演一致。
/// ======================================================================
#[test]
fn golden_cash_dividend_credited_before_open_auction() {
    let symbol = Symbol::from("DDD");

    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 9.60, 9.60, 9.60, 9.60),
        bar(d(4), 9.60, 9.60, 9.60, 9.60),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let events = vec![CorporateEvent {
        symbol: symbol.clone(),
        ex_date: d(3),
        cash_per_share: 0.48,
        share_ratio: 1.0,
    }];
    let market_data = qb_data::MarketData::from_series(raw).with_corporate_events(events);

    let mut strategy = ScriptedStrategy::new(
        "dividend-script",
        vec![
            (
                d(1),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.5,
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
    let out = engine.run(&mut strategy, 10_000.00);

    let expected_equity = [
        (d(1), 10_000.00),
        (d(2), 9_995.00),
        (d(3), 10_035.00),
        (d(4), 10_027.60),
    ];
    assert_eq!(out.equity_curve.len(), expected_equity.len());
    for ((date, eq), (edate, eeq)) in out.equity_curve.iter().zip(expected_equity.iter()) {
        assert_eq!(date, edate);
        assert!(
            (eq - eeq).abs() < EPS,
            "equity on {date}: got {eq}, want {eeq}"
        );
    }

    assert_eq!(
        out.corporate_events.len(),
        1,
        "应恰好一笔公司行为处理记录: {:?}",
        out.corporate_events
    );
    let ev = &out.corporate_events[0];
    assert_eq!(ev.symbol, symbol);
    assert_eq!(ev.date, d(3), "应在除息日当天、开盘撮合之前处理");
    assert!(
        (ev.shares_before - 500.0).abs() < EPS,
        "应按开盘前持仓 500 股计算"
    );
    assert!((ev.cash_per_share - 0.48).abs() < EPS);
    assert!((ev.cash - 240.00).abs() < EPS);
    assert!((ev.share_ratio - 1.0).abs() < EPS);
    assert!((ev.shares_after - 500.0).abs() < EPS, "纯分红不改变股数");

    assert_eq!(out.fills.len(), 2);
    let buy = &out.fills[0];
    assert_eq!(buy.date, d(2));
    assert_eq!(buy.side, Side::Buy);
    assert!((buy.shares - 500.0).abs() < EPS);
    assert!((buy.fee - 5.00).abs() < EPS);

    let sell = &out.fills[1];
    assert_eq!(sell.date, d(4));
    assert_eq!(sell.side, Side::Sell);
    assert!((sell.price - 9.60).abs() < EPS);
    assert!(
        (sell.fee - 7.40).abs() < EPS,
        "佣金5.00+印花税2.40=7.40，got {}",
        sell.fee
    );

    assert!(out.final_portfolio.positions.is_empty());
    assert!(
        (out.final_portfolio.cash - 10_027.60).abs() < EPS,
        "期末现金应为 10,027.60，got {}",
        out.final_portfolio.cash
    );
}

/// SPEC-M2-增量.md v2 §5 第 1 条 b)：黄金测试新增"送转"场景。手算股数与均价的调整
/// （share_ratio=1.5）。刻意在送转当日结束场景（不再安排后续卖出信号），这样可以
/// 直接从 `final_portfolio` 读出送转后的持仓字段做断言，不需要额外的报告通道。
///
/// ============================== 手算过程 ==============================
///
/// 参数：initial_cash = 10,000.00；AShareRules::default()；AShareCost::default()；
/// slippage_bps=0。单品种 "EEE"。固定信号序列：仅 d1 收盘 -> Signal{weight=0.5}。
/// 公司行为事件：CorporateEvent{symbol:EEE, ex_date:d3, cash_per_share:0.0, share_ratio:1.5}
/// （纯送转：每 10 股送转后变 15 股，不涉及现金）。
///
/// bar 数据（原始价）：
///   d1: O=H=L=C=10.00
///   d2: O=H=L=C=10.00   （买单 T+1 成交日）
///   d3: O=H=L=C=8.00    （送转日；价格数值与 1.5 的比例没有强制的数学关系——
///                          送转对价格的影响是市场行为，不是本测试要验证的对象，
///                          这里只是取一个"看起来像送转后价格"的干净数字）
///
/// --- Day d1 ---
/// 无挂单、无持仓、无事件。equity = cash(10,000.00) = 10,000.00。
/// Signal{weight=0.5}：目标市值=5,000.00；目标股数(按d1收盘10.00估算)=500.00；
///   差额=500.00 -> Buy 500 股，入队 d2 开盘处理。
/// equity_curve[d1] = 10,000.00。
///
/// --- Day d2 ---
/// 无事件。开盘撮合 Buy 500：prev_close=10.00，open=10.00，涨幅0%，500股整手，Pass。
///   成交价=10.00，notional=5,000.00，佣金=max(1.25,5.00)=5.00。
///   cash = 10,000.00 − 5,000.00 − 5.00 = 4,995.00。
///   position(EEE): shares=500, avg_cost=10.00, sellable=0。
/// 日终解锁：sellable=500。
/// 收盘 equity = 4,995.00 + 500×10.00 = 9,995.00。无信号。
/// equity_curve[d2] = 9,995.00。
///
/// --- Day d3（送转日）---
/// 步骤 0（公司行为，在开盘撮合之前）：EEE 在 d3 有事件，cash_per_share=0.0,
///   share_ratio=1.5。开盘前持仓 shares_before = 500（d2 收盘时的持仓）。
///   cash += 500×0.0 = 0（不变，仍为 4,995.00）。
///   shares_after = 500×1.5 = 750。
///   avg_cost_after = avg_cost_before / share_ratio = 10.00 / 1.5 = 6.666666666666667
///     （成本基础不变的验证：shares_before×avg_cost_before = 500×10.00 = 5,000.00；
///      shares_after×avg_cost_after = 750×6.666666666666667 = 5,000.00 ✓）。
///   sellable_after = sellable_before(500，来自 d2 日终解锁) × 1.5 = 750
///     （送转前已经可卖的仓位，送转后依旧是同一笔持仓，理应全额可卖）。
/// 步骤 1（开盘撮合）：无挂单。
/// 日终解锁：sellable = shares = 750（不变，已经是 750）。
/// 收盘 equity = cash(4,995.00) + 750×close(d3=8.00) = 4,995.00 + 6,000.00 = 10,995.00。
/// 无信号（脚本未在 d3 安排信号，场景到此结束）。
/// equity_curve[d3] = 10,995.00。
///
/// 汇总：fills=[Buy 500股@10.00 fee5.00(d2)]；corporate_events=[EEE date=d3
///   shares_before=500 cash_per_share=0.0 cash=0.0 share_ratio=1.5 shares_after=750]；
/// 期末持仓：shares=750, avg_cost=6.666666666666667, sellable=750；cash=4,995.00。
/// ======================================================================
#[test]
fn golden_share_split_adjusts_shares_and_avg_cost() {
    let symbol = Symbol::from("EEE");

    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 8.00, 8.00, 8.00, 8.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let events = vec![CorporateEvent {
        symbol: symbol.clone(),
        ex_date: d(3),
        cash_per_share: 0.0,
        share_ratio: 1.5,
    }];
    let market_data = qb_data::MarketData::from_series(raw).with_corporate_events(events);

    let mut strategy = ScriptedStrategy::single("split-script", d(1), symbol.clone(), 0.5);

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 10_000.00);

    let expected_equity = [(d(1), 10_000.00), (d(2), 9_995.00), (d(3), 10_995.00)];
    assert_eq!(out.equity_curve.len(), expected_equity.len());
    for ((date, eq), (edate, eeq)) in out.equity_curve.iter().zip(expected_equity.iter()) {
        assert_eq!(date, edate);
        assert!(
            (eq - eeq).abs() < EPS,
            "equity on {date}: got {eq}, want {eeq}"
        );
    }

    assert_eq!(
        out.corporate_events.len(),
        1,
        "应恰好一笔送转处理记录: {:?}",
        out.corporate_events
    );
    let ev = &out.corporate_events[0];
    assert_eq!(ev.date, d(3));
    assert!((ev.shares_before - 500.0).abs() < EPS);
    assert!((ev.cash - 0.0).abs() < EPS, "纯送转不涉及现金");
    assert!((ev.share_ratio - 1.5).abs() < EPS);
    assert!((ev.shares_after - 750.0).abs() < EPS);

    let pos = out
        .final_portfolio
        .positions
        .get(&symbol)
        .expect("送转后仍持有 EEE");
    assert!((pos.shares - 750.0).abs() < EPS, "股数应放大到 750");
    let expected_avg_cost = 10.00_f64 / 1.5;
    assert!(
        (pos.avg_cost - expected_avg_cost).abs() < EPS,
        "均价应缩小到 10.00/1.5={expected_avg_cost}，got {}",
        pos.avg_cost
    );
    assert!(
        (pos.shares * pos.avg_cost - 500.0 * 10.00).abs() < 1e-6,
        "成本基础应守恒：750*avg_cost 应等于 500*10.00"
    );
    assert!(
        (pos.sellable - 750.0).abs() < EPS,
        "sellable 应同比例缩放到 750（全额可卖）"
    );

    assert!((out.final_portfolio.cash - 4_995.00).abs() < EPS);
}

/// SPEC-M3-增量.md §3.2/§3.4：黄金测试新增停牌/缺口场景。手工构造 3 标的 × 4 bar，
/// 其中 BBB 在 d3 停牌（当日无 bar），手算再平衡目标股数、停牌拒单、权益回退。
///
/// ============================== 手算过程 ==============================
///
/// 参数：initial_cash = 100,000.00；AShareRules::default()；AShareCost::default()
/// {commission_bps=2.5, min_commission=5.0, stamp_bps=5.0}；slippage_bps=0。
/// 三个标的 "AAA"/"BBB"/"CCC"。固定信号序列：
///   d1 收盘 -> Signal{AAA,0.20}, Signal{BBB,0.30}, Signal{CCC,0.25}
///   d2 收盘 -> Signal{BBB,0.0}（清仓 BBB，此时还不知道 d3 BBB 会停牌）
///   d3、d4 收盘 -> 无信号
///
/// bar 数据（原始价，全程 O=H=L=C，简化手算）：
///   d1: AAA=10.00  BBB=20.00  CCC=25.00
///   d2: AAA=10.00  BBB=20.00  CCC=25.00
///   d3: AAA=10.00  BBB=**无 bar（停牌）**  CCC=25.00
///   d4: AAA=10.00  BBB=20.50（复牌）      CCC=25.00
///
/// 公司行为：CorporateEvent{BBB, ex_date=d3, cash_per_share=0.50, share_ratio=1.0}
/// （纯现金分红，停牌当天照常入账——SPEC §3.2 明确"停牌期间的 CorporateEvent 照常入账"）。
///
/// --- Day d1 ---
/// 无挂单、无持仓、无事件。equity = cash(100,000.00) = 100,000.00。
/// 三个 Signal 分别换算（按 d1 收盘估算目标股数，当前持仓均为 0）：
///   AAA: 目标市值=100,000×0.20=20,000.00；目标股数=20,000.00/10.00=2000.00 -> Buy 2000。
///   BBB: 目标市值=100,000×0.30=30,000.00；目标股数=30,000.00/20.00=1500.00 -> Buy 1500。
///   CCC: 目标市值=100,000×0.25=25,000.00；目标股数=25,000.00/25.00=1000.00 -> Buy 1000。
/// 三张 Buy 单入队，d2 开盘处理。equity_curve[d1] = 100,000.00。
///
/// --- Day d2 ---
/// 开盘撮合（按品种字典序 AAA→BBB→CCC 处理，互不影响，顺序不影响结果）：
///   AAA: prev_close=10.00, open=10.00, 涨幅0%；2000 股已整手，Pass。
///     成交价=10.00，notional=2000×10.00=20,000.00。
///     佣金=max(20,000.00×0.00025, 5.00)=max(5.00,5.00)=5.00。cash -= 20,005.00。
///   BBB: prev_close=20.00, open=20.00, 涨幅0%；1500 股已整手，Pass。
///     成交价=20.00，notional=1500×20.00=30,000.00。
///     佣金=max(30,000.00×0.00025, 5.00)=max(7.50,5.00)=7.50。cash -= 30,007.50。
///   CCC: prev_close=25.00, open=25.00, 涨幅0%；1000 股已整手，Pass。
///     成交价=25.00，notional=1000×25.00=25,000.00。
///     佣金=max(25,000.00×0.00025, 5.00)=max(6.25,5.00)=6.25。cash -= 25,006.25。
///   cash = 100,000.00 − 20,005.00 − 30,007.50 − 25,006.25 = 24,981.25。
///   持仓：AAA{2000,10.00,sellable0} BBB{1500,20.00,sellable0} CCC{1000,25.00,sellable0}
///   （T+1：三笔都是今日买入，今日不可卖）。
/// 日终解锁：三个 sellable 都变成对应的 shares（2000/1500/1000）。
/// 收盘 equity = cash(24,981.25) + 2000×10.00 + 1500×20.00 + 1000×25.00
///             = 24,981.25 + 20,000.00 + 30,000.00 + 25,000.00 = 99,981.25。
/// Signal{BBB,0.0}：目标股数=0；当前持仓1500；差额=0−1500=−1500 -> Sell 1500股（清仓），
///   入队 d3 开盘处理。
/// equity_curve[d2] = 99,981.25。
///
/// --- Day d3（BBB 停牌日）---
/// 步骤 0（公司行为，在开盘撮合之前，且不看 BBB 今天有没有 bar）：
///   BBB 开盘前持仓 shares_before=1500（d2 收盘时的持仓，尚未被本日挂单改动）。
///   cash += 1500×0.50 = 750.00。cash = 24,981.25 + 750.00 = 25,731.25。
///   share_ratio=1.0 -> BBB 的 shares/avg_cost/sellable 都不变（1500/20.00/1500）。
/// 步骤 1（开盘撮合）：处理 Sell BBB 1500 股订单。BBB 今日无 bar（停牌）——
///   撮合前直接显式拒单，原因含"停牌"字样，不检查涨跌停/T+1（当日无行情，无法撮合），
///   portfolio 不变（BBB 仍持有 1500 股，现金也不受这笔被拒订单影响）。
/// 日终解锁：sellable 都保持不变（AAA 2000, BBB 1500, CCC 1000）。
/// 收盘：equity = cash(25,731.25) + AAA(2000×10.00=20,000.00)
///              + BBB(权益快照回退到最近已知收盘=d2的20.00：1500×20.00=30,000.00)
///              + CCC(1000×25.00=25,000.00)
///              = 25,731.25 + 20,000.00 + 30,000.00 + 25,000.00 = 100,731.25。
/// 无信号。equity_curve[d3] = 100,731.25。
///
/// --- Day d4（BBB 复牌）---
/// 无事件、无挂单（d3 未生成新订单）。
/// 收盘：equity = cash(25,731.25) + AAA(2000×10.00=20,000.00) + BBB(1500×20.50=30,750.00)
///              + CCC(1000×25.00=25,000.00) = 25,731.25+20,000.00+30,750.00+25,000.00
///              = 101,481.25。无信号。
/// equity_curve[d4] = 101,481.25。
///
/// 汇总：fills=[Buy AAA 2000@10.00 fee5.00, Buy BBB 1500@20.00 fee7.50,
///   Buy CCC 1000@25.00 fee6.25]（均在 d2）；总费用=5.00+7.50+6.25=18.75；
/// rejections=[Sell BBB 1500股 停牌拒单（d3）]；
/// corporate_events=[BBB date=d3 shares_before=1500 cash_per_share=0.50 cash=750.00
///   share_ratio=1.0 shares_after=1500]；
/// 期末持仓：AAA{2000,10.00,2000} BBB{1500,20.00,1500} CCC{1000,25.00,1000}；
/// 期末 cash=25,731.25（d3 之后再无现金流变化）；
/// holdings_curve = [(d1,0), (d2,3), (d3,3), (d4,3)]（BBB 卖单被拒，持仓数不变）。
/// ======================================================================
#[test]
fn golden_halt_gap_rejects_orders_and_falls_back_equity_snapshot() {
    let (aaa, bbb, ccc) = (
        Symbol::from("AAA"),
        Symbol::from("BBB"),
        Symbol::from("CCC"),
    );

    let aaa_bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 10.00, 10.00, 10.00, 10.00),
        bar(d(4), 10.00, 10.00, 10.00, 10.00),
    ];
    // BBB 在 d3 没有 bar：这就是"停牌缺口"的构造方式——per-symbol 的 bar 序列里
    // 直接不含那一天，全局交易日轴（由 AAA/CCC 在 d3 有 bar）依然包含 d3。
    let bbb_bars = vec![
        bar(d(1), 20.00, 20.00, 20.00, 20.00),
        bar(d(2), 20.00, 20.00, 20.00, 20.00),
        bar(d(4), 20.50, 20.50, 20.50, 20.50),
    ];
    let ccc_bars = vec![
        bar(d(1), 25.00, 25.00, 25.00, 25.00),
        bar(d(2), 25.00, 25.00, 25.00, 25.00),
        bar(d(3), 25.00, 25.00, 25.00, 25.00),
        bar(d(4), 25.00, 25.00, 25.00, 25.00),
    ];

    let mut raw = BTreeMap::new();
    raw.insert(aaa.clone(), aaa_bars);
    raw.insert(bbb.clone(), bbb_bars);
    raw.insert(ccc.clone(), ccc_bars);

    let events = vec![CorporateEvent {
        symbol: bbb.clone(),
        ex_date: d(3),
        cash_per_share: 0.50,
        share_ratio: 1.0,
    }];
    let market_data = qb_data::MarketData::from_series(raw).with_corporate_events(events);

    let mut strategy = ScriptedStrategy::new(
        "halt-gap-script",
        vec![
            (
                d(1),
                vec![
                    qb_core::Signal {
                        symbol: aaa.clone(),
                        target_weight: 0.20,
                    },
                    qb_core::Signal {
                        symbol: bbb.clone(),
                        target_weight: 0.30,
                    },
                    qb_core::Signal {
                        symbol: ccc.clone(),
                        target_weight: 0.25,
                    },
                ],
            ),
            (
                d(2),
                vec![qb_core::Signal {
                    symbol: bbb.clone(),
                    target_weight: 0.0,
                }],
            ),
        ],
    );

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 100_000.00);

    // 全局交易日轴应该是 d1..d4（BBB 缺的那天由 AAA/CCC 补上，不会让 d3 从轴上消失）。
    assert_eq!(out.equity_curve.len(), 4);

    let expected_equity = [
        (d(1), 100_000.00),
        (d(2), 99_981.25),
        (d(3), 100_731.25),
        (d(4), 101_481.25),
    ];
    for ((date, eq), (edate, eeq)) in out.equity_curve.iter().zip(expected_equity.iter()) {
        assert_eq!(date, edate);
        assert!(
            (eq - eeq).abs() < EPS,
            "equity on {date}: got {eq}, want {eeq}"
        );
    }

    let expected_holdings = [(d(1), 0usize), (d(2), 3), (d(3), 3), (d(4), 3)];
    for ((date, n), (edate, en)) in out.holdings_curve.iter().zip(expected_holdings.iter()) {
        assert_eq!(date, edate);
        assert_eq!(n, en, "holdings on {date}: got {n}, want {en}");
    }

    // --- 成交记录：d2 三笔买单 ---
    assert_eq!(
        out.fills.len(),
        3,
        "应恰好三笔成交（都在 d2）: {:?}",
        out.fills
    );
    let by_symbol_fill: BTreeMap<Symbol, &qb_core::Fill> =
        out.fills.iter().map(|f| (f.symbol.clone(), f)).collect();
    assert!((by_symbol_fill[&aaa].shares - 2000.0).abs() < EPS);
    assert!((by_symbol_fill[&aaa].fee - 5.00).abs() < EPS);
    assert!((by_symbol_fill[&bbb].shares - 1500.0).abs() < EPS);
    assert!((by_symbol_fill[&bbb].fee - 7.50).abs() < EPS);
    assert!((by_symbol_fill[&ccc].shares - 1000.0).abs() < EPS);
    assert!((by_symbol_fill[&ccc].fee - 6.25).abs() < EPS);
    let total_fee: f64 = out.fills.iter().map(|f| f.fee).sum();
    assert!((total_fee - 18.75).abs() < EPS);

    // --- 拒单记录：停牌拒单 ---
    assert_eq!(
        out.rejections.len(),
        1,
        "应恰好一笔拒单: {:?}",
        out.rejections
    );
    let rej = &out.rejections[0];
    assert_eq!(rej.date, d(3));
    assert_eq!(rej.order.symbol, bbb);
    assert_eq!(rej.order.side, Side::Sell);
    assert!((rej.order.shares - 1500.0).abs() < EPS);
    assert!(
        rej.reason.contains("停牌") || rej.reason.contains("无行情"),
        "拒单原因应提及停牌/无行情: {}",
        rej.reason
    );
    // M7.5 架构巡检：光有字符串还不够——结构化原因（`reason_kind`）才是统计
    // （`halt_rejections`）真正依赖的东西，这里钉住它确实是 `Halt`。
    assert_eq!(rej.reason_kind, qb_core::RejectReason::Halt);

    // --- 公司行为：停牌期间照常入账 ---
    assert_eq!(
        out.corporate_events.len(),
        1,
        "应恰好一笔公司行为处理记录: {:?}",
        out.corporate_events
    );
    let ev = &out.corporate_events[0];
    assert_eq!(ev.symbol, bbb);
    assert_eq!(ev.date, d(3));
    assert!((ev.shares_before - 1500.0).abs() < EPS);
    assert!((ev.cash - 750.00).abs() < EPS);
    assert!(
        (ev.shares_after - 1500.0).abs() < EPS,
        "share_ratio=1.0，股数不变"
    );

    // --- 期末账户状态：BBB 因为卖单被拒，仍然持有 ---
    assert!((out.final_portfolio.cash - 25_731.25).abs() < EPS);
    let bbb_pos = out
        .final_portfolio
        .positions
        .get(&bbb)
        .expect("BBB 卖单被拒，应仍持有");
    assert!((bbb_pos.shares - 1500.0).abs() < EPS);
    assert!(
        (bbb_pos.sellable - 1500.0).abs() < EPS,
        "停牌不影响 sellable 本身的数值"
    );
}

/// SPEC-M4-增量.md §5（"指标预热期"）：黄金测试。5 bar，`trade_start_date = d3`
/// （d1/d2 是预热期，d3/d4/d5 是可交易期）。手算：预热期内的信号被丢弃、
/// trade_start 当日起可交易、权益曲线起点正确（第一条记录必须恰好等于 initial_cash）。
///
/// ============================== 手算过程 ==============================
///
/// 参数：initial_cash = 20,000.00；AShareRules::default()；AShareCost::default()
/// {commission_bps=2.5, min_commission=5.0, stamp_bps=5.0}；slippage_bps=0；单品种
/// "AAA"；`trade_start_date = d3`。固定信号序列：
///   d1 收盘 -> Signal{weight=0.5}（预热期内，必须被引擎丢弃，不生成任何订单）
///   d3 收盘 -> Signal{weight=0.5}（可交易期，正常生成 d4 开盘的 Buy 单）
/// bar 数据：d1..d5 全部 O=H=L=C=10.00（价格不变，只测预热开关本身，不引入涨跌停/
/// 手数取整之类的额外变量——那些已经在别的黄金测试里验证过）。
///
/// --- Day d1（预热期，is_warmup=true，因为 d1 < d3）---
/// 策略正常被调用（算子/策略"正常喂"），发出 Signal{weight=0.5}；但引擎在这里直接丢弃
/// 这个信号——不调用 signals_to_orders，`pending` 保持空。
/// 不快照：equity_curve 不记录 d1 这一行。
///
/// --- Day d2（预热期，is_warmup=true）---
/// 脚本没有安排信号，`pending` 仍然是空（d1 的信号从未变成挂单）。不快照。
///
/// --- Day d3（trade_start_date 当天，is_warmup=false，因为 d3 < d3 不成立）---
/// 开盘撮合：`pending` 为空（d1/d2 都没有产生真正的挂单），无事发生。
/// 收盘：equity = cash(20,000.00) + 0 = 20,000.00（预热期从未交易，账户原封未动）。
/// Signal{weight=0.5}：目标市值=20,000.00×0.5=10,000.00；目标股数(按d3收盘10.00估算)
///   =10,000.00/10.00=1,000.00；当前持仓0；差额=1,000.00 -> Buy 1,000股，入队 d4 开盘。
/// 快照（trade_start_date 当天起记录，这是 equity_curve 的第一条）：
///   equity_curve[0] = (d3, 20,000.00) —— 恰好等于 initial_cash，验证"以初始资金开始
///   记录"这条要求。
///
/// --- Day d4 ---
/// 开盘撮合 Buy 1,000：prev_close=d3.close=10.00，open=10.00，涨幅0%，1000股整手，Pass。
///   成交价=10.00，notional=1,000×10.00=10,000.00。
///   佣金=max(10,000.00×0.00025, 5.00)=max(2.50,5.00)=5.00（走最低佣金）。
///   cash = 20,000.00 − 10,000.00 − 5.00 = 9,995.00。
///   position(AAA): shares=1000, avg_cost=10.00, sellable=0（T+1）。
/// 日终解锁：sellable=1000。
/// 收盘 equity = cash(9,995.00) + 1000×close(d4=10.00) = 9,995.00 + 10,000.00 = 19,995.00。
/// 无新信号。equity_curve[1] = (d4, 19,995.00)。
///
/// --- Day d5 ---
/// 无挂单、无信号。equity 不变 = 19,995.00。equity_curve[2] = (d5, 19,995.00)。
///
/// 汇总：equity_curve 恰好 3 条（d1/d2 预热期不记录）；holdings_curve 同步 3 条
/// [(d3,0),(d4,1),(d5,1)]；fills=[Buy 1000股@10.00 fee5.00(d4)]（d1 的信号被丢弃，
/// 从未产生订单，也就没有对应的 Rejection 记录——不是"被拒"，是"根本没被尝试"）。
/// ======================================================================
#[test]
fn golden_warmup_discards_pre_trade_start_signals_and_snapshots_from_trade_start() {
    let symbol = Symbol::from("AAA");

    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 10.00, 10.00, 10.00, 10.00),
        bar(d(4), 10.00, 10.00, 10.00, 10.00),
        bar(d(5), 10.00, 10.00, 10.00, 10.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let mut strategy = ScriptedStrategy::new(
        "warmup-script",
        vec![
            (
                d(1),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.5,
                }],
            ),
            (
                d(3),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.5,
                }],
            ),
        ],
    );

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let engine = Engine::new(&market_data, rules, cost, 0.0).with_trade_start_date(d(3));
    let out = engine.run(&mut strategy, 20_000.00);

    let expected_equity = [(d(3), 20_000.00), (d(4), 19_995.00), (d(5), 19_995.00)];
    assert_eq!(
        out.equity_curve.len(),
        3,
        "d1/d2 是预热期，不应该出现在权益曲线里"
    );
    for ((date, eq), (edate, eeq)) in out.equity_curve.iter().zip(expected_equity.iter()) {
        assert_eq!(date, edate);
        assert!(
            (eq - eeq).abs() < EPS,
            "equity on {date}: got {eq}, want {eeq}"
        );
    }
    assert!(
        (out.equity_curve[0].1 - 20_000.00).abs() < EPS,
        "权益曲线第一条必须恰好等于 initial_cash"
    );

    let expected_holdings = [(d(3), 0usize), (d(4), 1), (d(5), 1)];
    for ((date, n), (edate, en)) in out.holdings_curve.iter().zip(expected_holdings.iter()) {
        assert_eq!(date, edate);
        assert_eq!(n, en);
    }

    assert_eq!(
        out.fills.len(),
        1,
        "预热期的信号被丢弃，只有 d3 那笔信号真正成交"
    );
    let fill = &out.fills[0];
    assert_eq!(fill.date, d(4), "T+1：d3 收盘信号在 d4 开盘成交");
    assert!((fill.shares - 1000.0).abs() < EPS);
    assert!((fill.fee - 5.00).abs() < EPS);

    assert!(
        out.rejections.is_empty(),
        "预热期的信号是被丢弃、根本没生成订单，不是被拒单，不应该有 Rejection 记录"
    );

    assert!(
        (out.final_portfolio.cash - 9_995.00).abs() < EPS,
        "期末现金应为 20,000.00-10,000.00-5.00=9,995.00，got {}",
        out.final_portfolio.cash
    );
    let pos = out
        .final_portfolio
        .positions
        .get(&symbol)
        .expect("应持有 AAA");
    assert!((pos.shares - 1000.0).abs() < EPS);
}

/// SPEC-M5-增量.md §3：风控叠加层——回撤熔断黄金测试。7 根 bar，手算熔断触发日、
/// 冷静期两天、恢复日的持仓与权益（`RiskOverlay` 本身的状态机已经在
/// `crates/qb-engine/src/risk.rs` 的单测里独立验证过，这里是"过完整引擎一遍"的
/// 端到端交叉验证：真实撮合/费用/T+1 都参与，不是绕过引擎直接调 `apply`）。
///
/// **coordinator 裁决要点**（本场景刻意验证这一点）：熔断触发日 d3，策略脚本**没有**
/// 安排任何信号（`d3` 不在下面的 schedule 里）——模拟 `FactorCombo` 这类只在再平衡日
/// 才广播信号的策略在非再平衡日撞上熔断线的真实场景。风控层必须依然从 `Portfolio`
/// 里把 900 股 AAA 持仓合成清零信号并在 d4 开盘真正卖出，不能因为策略这天沉默就让
/// 裸仓继续裸奔——这是本次修正前"只过滤策略已有信号"那版实现会漏掉的行为，本测试
/// 专门堵住这个洞。T+1 的固有时滞依然存在：熔断信号在 d3 收盘产生，d4 开盘才成交，
/// 这是引擎既有语义（T+1），不是本次修正要消除的东西。
///
/// ============================== 手算过程 ==============================
///
/// 参数：initial_cash = 100,000.00；AShareRules::default()；AShareCost::default()
/// {commission_bps=2.5, min_commission=5.0, stamp_bps=5.0}；slippage_bps=0。单品种
/// "AAA"。风控：`max_drawdown=0.20, cooldown_days=3`（集中度/波动率目标均未配置）。
/// 固定信号序列（脚本回放策略）：
///   d1 收盘 -> Signal{weight=0.90}
///   d6 收盘 -> Signal{weight=0.50}
///   d2/d3/d4/d5/d7 收盘 -> 无信号（d3 故意留空——见上面的裁决要点说明）
///
/// bar 数据（O=H=L=C，全程无滑点，简化手算）：
///   d1: 100.00   d2: 100.00   d3: 70.00（单日"跌破"，模拟组合遭受重大回撤的行情缺口；
///     当天没有任何挂单要在这个价位撮合，只是用来做权益 mark-to-market，不涉及
///     涨跌停校验——那只在有订单要成交时才检查）
///   d4: 70.00   d5: 70.00   d6: 70.00   d7: 70.00
///
/// --- Day d1 ---
/// equity = cash(100,000.00) = 100,000.00。风控层：peak 初始化为 100,000.00，dd=0，
///   不触发。Signal{weight=0.90} 原样放行：目标市值=90,000.00；目标股数(按d1收盘
///   100.00估算)=900.00；差额=900.00 -> Buy 900 股，入队 d2 开盘。
/// equity_curve[d1] = 100,000.00。无风控事件。
///
/// --- Day d2 ---
/// 开盘撮合 Buy 900：prev_close=100.00, open=100.00, 涨幅0%；900股已整手，Pass。
///   成交价=100.00，notional=900×100.00=90,000.00。
///   佣金=max(90,000.00×0.00025, 5.00)=max(22.50,5.00)=22.50（买入不收印花税）。
///   cash = 100,000.00 − 90,000.00 − 22.50 = 9,977.50。
///   position(AAA): shares=900, avg_cost=100.00, sellable=0（T+1）。
/// 日终解锁：sellable=900。
/// 收盘 equity = cash(9,977.50) + 900×close(d2=100.00) = 9,977.50+90,000.00=99,977.50。
/// 风控层：peak=max(100,000.00, 99,977.50)=100,000.00（不变）；
///   dd=(100,000.00−99,977.50)/100,000.00=0.0225% < 20%，不触发。无信号（脚本在
///   d2 未安排），无事发生。
/// equity_curve[d2] = 99,977.50。无风控事件。
///
/// --- Day d3（"跌破"日，策略本身沉默）---
/// 无挂单（d2 未产生新订单）。日终解锁：sellable 仍为 900（不变）。
/// 收盘 equity = cash(9,977.50) + 900×close(d3=70.00) = 9,977.50+63,000.00=72,977.50。
/// 策略这天没有发任何信号（脚本没有安排 d3）——`signals=[]`。
/// 风控层：peak 仍是 100,000.00（72,977.50 < 100,000.00，不刷新）；
///   dd=(100,000.00−72,977.50)/100,000.00=27,022.50/100,000.00=27.0225% > 20% -> 触发！
///   `force_liquidate_signals([], portfolio{AAA:900股}, bars{AAA close=70.00}, equity)`：
///   持仓侧市值权重 = 900×70.00/72,977.50 = 63,000.00/72,977.50 ≈ 0.8636；策略信号为空，
///   union 只有 AAA 这一个标的，合成 Signal{AAA, target_weight=0}（**不是过滤脚本的
///   信号——脚本压根没发，这条信号是风控层凭 `Portfolio` 状态凭空合成的**）；
///   记录 RiskEvent{kind="drawdown_breaker", detail含"AAA: 0.8636->0"}；进入冷静期，
///   cooldown_left=3−1=2（触发日本身算冷静期第一天）。
///   合成信号 target_weight=0：目标股数=0；当前持仓900；差额=0−900=−900 -> Sell 900股
///   （清仓），入队 d4 开盘。
/// equity_curve[d3] = 72,977.50。风控事件：1 条（drawdown_breaker）。
///
/// --- Day d4（冷静期第 2 天）---
/// 开盘撮合 Sell 900：prev_close=d3.close=70.00, open=70.00, 跌幅0%，不触发跌停；
///   sellable(900)>=900 且等于全部持仓 -> 清仓，Pass。
///   成交价=70.00，notional=900×70.00=63,000.00。
///   佣金=max(63,000.00×0.00025,5.00)=max(15.75,5.00)=15.75。
///   印花税(仅卖出)=63,000.00×0.0005=31.50。fee=15.75+31.50=47.25。
///   cash += 63,000.00−47.25=62,952.75。cash=9,977.50+62,952.75=72,930.25。
///   position(AAA) 清空，从 map 移除。
/// 日终解锁：无持仓。
/// 收盘 equity = cash(72,930.25) + 0 = 72,930.25。
/// 风控层：仍在冷静期（cooldown_left=2>0）；脚本在 d4 未安排信号（空列表），此时
///   `Portfolio` 也已经没有持仓（d4 开盘的清仓单刚成交）——`force_liquidate_signals`
///   的持仓侧和信号侧都是空，union 为空，没有可清零的对象，不产生新的 RiskEvent
///   （裁量决定，见 risk.rs 文档注释：只有"确实清零了什么"才记录，避免空转日虚增
///   风控干预次数计数）；cooldown_left递减为1。
/// equity_curve[d4] = 72,930.25。无新增风控事件。
///
/// --- Day d5（冷静期第 3 天，冷静期结束）---
/// 无挂单、无持仓。equity = 72,930.25（不变）。
/// 风控层：cooldown_left=1>0，仍无持仓/信号可清零，不产生事件；cooldown_left递减为0，
///   设置"恢复标记"（下一天恢复放行并重置峰值）。
/// equity_curve[d5] = 72,930.25。
///
/// --- Day d6（恢复日）---
/// 无挂单、无持仓。equity = 72,930.25（不变）。
/// 风控层：cooldown_left=0 且带着"恢复标记" -> 峰值基准重置为**恢复日权益**
///   72,930.25（不是沿用旧峰值100,000.00——SPEC §3 第 3 条"防止立即二次触发"）；
///   dd=(72,930.25−72,930.25)/72,930.25=0，不触发，正常放行（不再合成清仓信号，
///   走正常的集中度钳制/波动率缩放路径——本场景两者都未配置，原样通过）。
///   Signal{weight=0.50}（脚本在 d6 安排）原样通过：目标市值=72,930.25×0.50=
///   36,465.125；目标股数(按d6收盘70.00估算)=36,465.125/70.00=521.216071428571...；
///   当前持仓0；差额=521.216071... -> Buy 订单（取整前），入队 d7 开盘。
/// equity_curve[d6] = 72,930.25。无风控事件（恢复放行不算"干预"）。
///
/// --- Day d7 ---
/// 开盘撮合 Buy（取整前521.216071...股）：prev_close=d6.close=70.00, open=70.00,
///   涨幅0%，不触发涨停。手数取整：floor(521.216071.../100)×100=500 ->
///   Adjusted(521.216... -> 500)。成交价=70.00，notional=500×70.00=35,000.00。
///   佣金=max(35,000.00×0.00025,5.00)=max(8.75,5.00)=8.75（买入不收印花税）。
///   cash = 72,930.25 − 35,000.00 − 8.75 = 37,921.50。
///   position(AAA): shares=500, avg_cost=70.00, sellable=0（T+1）。
/// 日终解锁：sellable=500。
/// 收盘 equity = cash(37,921.50) + 500×close(d7=70.00) = 37,921.50+35,000.00=72,921.50。
/// 风控层：peak仍是72,930.25（72,921.50<72,930.25，不刷新）；
///   dd=(72,930.25−72,921.50)/72,930.25=8.75/72,930.25=0.011998%<20%，不触发。
///   脚本在 d7 未安排信号，无事发生。
/// equity_curve[d7] = 72,921.50。
///
/// 汇总：fills=[Buy 900股@100.00 fee22.50(d2), Sell 900股@70.00 fee47.25(d4),
///   Buy 500股@70.00 fee8.75(d7)]；risk_events=[{date:d3, kind:"drawdown_breaker"}]
///   （恰好 1 条——冷静期内两天都没有持仓/信号可清零，恢复日没有触发，都不产生事件）；
/// 期末持仓：AAA{shares=500, avg_cost=70.00, sellable=500}；期末cash=37,921.50；
/// holdings_curve=[(d1,0),(d2,1),(d3,1),(d4,0),(d5,0),(d6,0),(d7,1)]。
///
/// 与本次修正前的版本对照：数值结果**完全相同**（因为旧脚本恰好在 d3 也安排了一笔
/// {weight=0.90} 的信号，凑巧跟持仓方向一致，掩盖了"策略沉默时旧实现不会真正清仓"
/// 这个洞）；本次把 d3 的信号删掉后，同样的数值结果现在是从 `Portfolio` 状态反查
/// 合成出来的，不再依赖"策略当天恰好说了什么"——这才是本测试真正要证明的地方。
/// ======================================================================
#[test]
fn golden_drawdown_breaker_triggers_cooldown_and_recovers_with_peak_reset() {
    let symbol = Symbol::from("AAA");

    let bars = vec![
        bar(d(1), 100.00, 100.00, 100.00, 100.00),
        bar(d(2), 100.00, 100.00, 100.00, 100.00),
        bar(d(3), 70.00, 70.00, 70.00, 70.00),
        bar(d(4), 70.00, 70.00, 70.00, 70.00),
        bar(d(5), 70.00, 70.00, 70.00, 70.00),
        bar(d(6), 70.00, 70.00, 70.00, 70.00),
        bar(d(7), 70.00, 70.00, 70.00, 70.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let market_data = qb_data::MarketData::from_series(raw);

    // d3 故意不安排信号（对照旧版本：旧脚本在 d3 也发了一笔 weight=0.90 的信号）——
    // 策略在熔断触发日保持沉默，验证风控层依然会从 Portfolio 反查持仓、真正砍仓。
    let mut strategy = ScriptedStrategy::new(
        "drawdown-script",
        vec![
            (
                d(1),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.90,
                }],
            ),
            (
                d(6),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.50,
                }],
            ),
        ],
    );

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let risk_cfg = RiskConfig {
        drawdown: Some(DrawdownConfig {
            max_drawdown: 0.20,
            cooldown_days: 3,
        }),
        ..Default::default()
    };
    let engine = Engine::new(&market_data, rules, cost, 0.0).with_risk_config(risk_cfg);
    let out = engine.run(&mut strategy, 100_000.00);

    let expected_equity = [
        (d(1), 100_000.00),
        (d(2), 99_977.50),
        (d(3), 72_977.50),
        (d(4), 72_930.25),
        (d(5), 72_930.25),
        (d(6), 72_930.25),
        (d(7), 72_921.50),
    ];
    assert_eq!(out.equity_curve.len(), expected_equity.len());
    for ((date, eq), (edate, eeq)) in out.equity_curve.iter().zip(expected_equity.iter()) {
        assert_eq!(date, edate);
        assert!(
            (eq - eeq).abs() < EPS,
            "equity on {date}: got {eq}, want {eeq}"
        );
    }

    let expected_holdings = [
        (d(1), 0usize),
        (d(2), 1),
        (d(3), 1),
        (d(4), 0),
        (d(5), 0),
        (d(6), 0),
        (d(7), 1),
    ];
    for ((date, n), (edate, en)) in out.holdings_curve.iter().zip(expected_holdings.iter()) {
        assert_eq!(date, edate);
        assert_eq!(n, en, "holdings on {date}: got {n}, want {en}");
    }

    assert_eq!(out.fills.len(), 3, "应恰好三笔成交: {:?}", out.fills);
    let buy1 = &out.fills[0];
    assert_eq!(buy1.date, d(2));
    assert_eq!(buy1.side, Side::Buy);
    assert!((buy1.shares - 900.0).abs() < EPS);
    assert!((buy1.fee - 22.50).abs() < EPS);

    let sell = &out.fills[1];
    assert_eq!(sell.date, d(4), "熔断触发后的清仓单应在 d4 开盘成交（T+1）");
    assert_eq!(sell.side, Side::Sell);
    assert!((sell.shares - 900.0).abs() < EPS);
    assert!(
        (sell.fee - 47.25).abs() < EPS,
        "佣金15.75+印花税31.50=47.25，got {}",
        sell.fee
    );

    let buy2 = &out.fills[2];
    assert_eq!(buy2.date, d(7), "恢复日信号应在 d7 开盘成交（T+1）");
    assert_eq!(buy2.side, Side::Buy);
    assert!(
        (buy2.shares - 500.0).abs() < EPS,
        "手数取整：521.216...->500，got {}",
        buy2.shares
    );
    assert!((buy2.fee - 8.75).abs() < EPS);

    assert!(
        out.rejections.is_empty(),
        "本场景不应产生任何拒单: {:?}",
        out.rejections
    );

    assert_eq!(
        out.risk_events.len(),
        1,
        "应恰好一条风控事件（只有触发日有信号可清零): {:?}",
        out.risk_events
    );
    let ev = &out.risk_events[0];
    assert_eq!(ev.date, d(3));
    assert_eq!(ev.kind, RiskEventKind::DrawdownBreaker);

    let pos = out
        .final_portfolio
        .positions
        .get(&symbol)
        .expect("恢复日买回后应持有 AAA");
    assert!((pos.shares - 500.0).abs() < EPS);
    assert!((pos.avg_cost - 70.00).abs() < EPS);
    assert!((pos.sellable - 500.0).abs() < EPS);
    assert!(
        (out.final_portfolio.cash - 37_921.50).abs() < EPS,
        "期末现金应为 37,921.50，got {}",
        out.final_portfolio.cash
    );
}

/// M19 黄金测试：冲击滑点（`ImpactConfig`）——手算一笔"大单吃掉当天成交额相当比例"
/// 的场景，验证冲击确实按 `impact_k × (订单金额/当日成交额)` 计入成交价，同时用
/// 同一份市场数据 + `ImpactConfig::default()`（不启用）复核一遍，锁死"不配置 impact
/// 时价格逐字节不变"这条零回归红线（不能只信 `cargo test` 通过，要真的手算两个数字
/// 对比）。
///
/// ============================== 手算过程 ==============================
/// 参数：initial_cash=200,000.00；AShareRules 默认（lot_size=100, limit_pct=0.099）；
/// AShareCost 默认（commission_bps=2.5, min_commission=5.0, stamp_bps=5.0）；
/// slippage_bps=0（不叠加平坦滑点，只看冲击滑点这一项）；impact_k=200，无封顶。
/// 单品种 "BIG"，2 根 bar：
///   d1: O=10.00 H=10.00 L=10.00 C=10.00，amount=1,000,000（当日成交额）
///   d2: O=10.00 H=10.00 L=10.00 C=10.00，amount=1,000,000
/// d1 收盘 -> Signal{BIG, weight=0.5}。
///
/// --- Day d1 ---
/// 开盘：无挂单。收盘：equity=200,000.00。Signal{weight=0.5}：目标市值=100,000.00；
///   目标股数（按 d1 收盘 10.00 估算）=10,000；差额=10,000 -> Buy 10,000 股，入队 d2。
///
/// --- Day d2（有 impact） ---
/// 开盘撮合：candidate.shares=10,000（手数已整，不需要取整）。
///   订单金额估算 = candidate.shares × today_bar.open = 10,000 × 10.00 = 100,000.00。
///   参与率 = 100,000.00 / 1,000,000.00 = 0.1（10%）。
///   impact_bps = impact_k × 参与率 = 200 × 0.1 = 20.0 bps = 0.002。
///   总滑点 = slippage_bps(0) + impact_bps(20.0) = 20.0 bps。
///   成交价 = open × (1 + 0.002) = 10.00 × 1.002 = 10.02。
///   notional = 10,000 × 10.02 = 100,200.00。
///   佣金 = max(100,200.00×0.00025, 5.00) = max(25.05, 5.00) = 25.05（买入不收印花税）。
///   现金充足（100,200.00+25.05=100,225.05 <= 200,000.00），无需缩量。
///   cash = 200,000.00 - 100,200.00 - 25.05 = 99,774.95。
///
/// --- Day d2（无 impact，对照组，同一份市场数据/信号/其余参数） ---
///   成交价 = open × (1+0) = 10.00（`ImpactConfig::default()` 恒不产生冲击）。
///   notional = 10,000 × 10.00 = 100,000.00。
///   佣金 = max(100,000.00×0.00025, 5.00) = max(25.00, 5.00) = 25.00。
///   cash = 200,000.00 - 100,000.00 - 25.00 = 99,975.00。
/// ======================================================================
#[test]
fn golden_impact_slippage_on_a_large_order_matches_hand_calculation() {
    let symbol = Symbol::from("BIG");
    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let signals = vec![(
        d(1),
        vec![qb_core::Signal {
            symbol: symbol.clone(),
            target_weight: 0.5,
        }],
    )];

    // --- 有 impact ---
    let mut strategy_with_impact = ScriptedStrategy::new("golden-impact", signals.clone());
    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let engine_with_impact =
        Engine::new(&market_data, rules, cost, 0.0).with_impact_config(qb_engine::ImpactConfig {
            impact_k: 200.0,
            cap_bps: None,
        });
    let out_with_impact = engine_with_impact.run(&mut strategy_with_impact, 200_000.00);

    assert_eq!(out_with_impact.fills.len(), 1, "应恰好一笔成交");
    let fill = &out_with_impact.fills[0];
    assert_eq!(fill.date, d(2));
    assert!((fill.shares - 10_000.0).abs() < EPS);
    assert!(
        (fill.price - 10.02).abs() < EPS,
        "有冲击滑点时成交价应为 10.02，got {}",
        fill.price
    );
    assert!(
        (fill.fee - 25.05).abs() < EPS,
        "佣金应为 25.05，got {}",
        fill.fee
    );
    assert!(
        (out_with_impact.final_portfolio.cash - 99_774.95).abs() < EPS,
        "期末现金应为 99,774.95，got {}",
        out_with_impact.final_portfolio.cash
    );

    // --- 无 impact（对照组：同一份数据/信号，只是不调用 with_impact_config，
    //     `ImpactConfig::default()` 生效）---
    let mut strategy_no_impact = ScriptedStrategy::new("golden-no-impact", signals);
    let rules2 = Box::new(AShareRules::default());
    let cost2 = Box::new(AShareCost::default());
    let engine_no_impact = Engine::new(&market_data, rules2, cost2, 0.0);
    let out_no_impact = engine_no_impact.run(&mut strategy_no_impact, 200_000.00);

    let fill2 = &out_no_impact.fills[0];
    assert!(
        (fill2.price - 10.00).abs() < EPS,
        "不启用 impact 时成交价应为原始开盘价 10.00（零回归），got {}",
        fill2.price
    );
    assert!(
        (fill2.fee - 25.00).abs() < EPS,
        "不启用 impact 时佣金应为 25.00，got {}",
        fill2.fee
    );
    assert!(
        (out_no_impact.final_portfolio.cash - 99_975.00).abs() < EPS,
        "不启用 impact 时期末现金应为 99,975.00，got {}",
        out_no_impact.final_portfolio.cash
    );

    // 两组对照：有 impact 的成交价确实更差（买入价更高），价差恰好等于 20bps。
    let price_diff_bps = (fill.price - fill2.price) / fill2.price * 10_000.0;
    assert!(
        (price_diff_bps - 20.0).abs() < 1e-6,
        "两组价差应恰好是 20bps 的冲击滑点，got {price_diff_bps}bps"
    );
}

/// 冲击滑点封顶：同一笔订单，如果 `cap_bps` 比手算出的 20bps 更低（比如 10bps），
/// 应该被压到封顶值，不是原始的 20bps。
#[test]
fn golden_impact_slippage_is_capped_when_configured() {
    let symbol = Symbol::from("BIG");
    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let signals = vec![(
        d(1),
        vec![qb_core::Signal {
            symbol: symbol.clone(),
            target_weight: 0.5,
        }],
    )];
    let mut strategy = ScriptedStrategy::new("golden-impact-capped", signals);
    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    // 同上一个测试完全一样的场景（未封顶时应得 20bps 冲击），这里加一个 10bps 的
    // 封顶——预期成交价被压到 open*(1+0.001)=10.01，而不是 10.02。
    let engine =
        Engine::new(&market_data, rules, cost, 0.0).with_impact_config(qb_engine::ImpactConfig {
            impact_k: 200.0,
            cap_bps: Some(10.0),
        });
    let out = engine.run(&mut strategy, 200_000.00);

    let fill = &out.fills[0];
    assert!(
        (fill.price - 10.01).abs() < EPS,
        "封顶到 10bps 后成交价应为 10.01，got {}",
        fill.price
    );
}

// ============================================================================
// M25（闲置现金收益建模）黄金测试
// ============================================================================

/// 固定现金、全程不交易，20 个交易日的复利手算（SPEC 无独立文档，任务书里的验收
/// 条款#6"数值测试：固定现金无交易场景手算 N 日复利与引擎输出比对到 1e-9"）。
///
/// 参数：initial_cash = 10,000.00，cash_yield_annual_pct = 1.5（年化 1.5%），
/// daily_rate = 1.5/100/252 = 0.00005952380952380952...（252 交易日年化约定，
/// `Engine::with_cash_yield_annual_pct` 文档里的公式）。策略全程不发出任何信号
/// （空 schedule 的 `ScriptedStrategy`），所以现金恒等于全部权益，每个交易日日终都
/// 按 `cash *= 1 + daily_rate` 复利一次——20 天后收盘的闭式解是
/// `cash_20 = cash_0 × (1+daily_rate)^20`，这里独立按这个闭式公式重新算一遍
/// （不是照抄 `qb_engine::Engine::run` 步骤 2.5 的迭代实现），跟引擎输出比对到 1e-9。
#[test]
fn golden_cash_interest_compounds_daily_on_idle_cash_with_no_trading() {
    let symbol = Symbol::from("IDLE");
    let n_days: u32 = 20;
    let bars: Vec<Bar> = (1..=n_days)
        .map(|day| bar(d(day), 10.00, 10.00, 10.00, 10.00))
        .collect();
    let mut raw = BTreeMap::new();
    raw.insert(symbol, bars);
    let market_data = qb_data::MarketData::from_series(raw);

    // 空 schedule：策略全程不发出任何信号，引擎永远不会生成任何订单/成交——
    // "固定现金无交易"场景最直接的构造方式，现金曲线只受计息影响。
    let mut strategy = ScriptedStrategy::new("golden-cash-interest", vec![]);
    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let initial_cash = 10_000.00;
    let annual_pct = 1.5;
    let engine = Engine::new(&market_data, rules, cost, 0.0).with_cash_yield_annual_pct(annual_pct);
    let out = engine.run(&mut strategy, initial_cash);

    let daily_rate = annual_pct / 100.0 / 252.0;
    let expected_cash = initial_cash * (1.0 + daily_rate).powi(n_days as i32);
    let expected_interest = expected_cash - initial_cash;

    assert!(
        out.fills.is_empty(),
        "本场景不应产生任何成交: {:?}",
        out.fills
    );
    assert_eq!(out.equity_curve.len(), n_days as usize);
    assert!(
        (out.final_portfolio.cash - expected_cash).abs() < 1e-9,
        "复利手算期末现金应为 {expected_cash}，got {}",
        out.final_portfolio.cash
    );
    assert!(
        (out.equity_curve.last().unwrap().1 - expected_cash).abs() < 1e-9,
        "期末权益应等于期末现金（无持仓）：{expected_cash}，got {}",
        out.equity_curve.last().unwrap().1
    );
    assert!(
        (out.total_cash_interest - expected_interest).abs() < 1e-9,
        "累计利息应为 {expected_interest}，got {}",
        out.total_cash_interest
    );
    // 权益曲线应逐日严格递增（利息恒为正、无任何其它现金流入/流出）。
    for w in out.equity_curve.windows(2) {
        assert!(
            w[1].1 > w[0].1,
            "闲置现金计息应让权益逐日严格递增: {:?} -> {:?}",
            w[0],
            w[1]
        );
    }
}

/// 不配置 `cash_yield_annual_pct`（即不调用 `with_cash_yield_annual_pct`）时，累计利息
/// 恒为 0——这是"数值上恒为无操作"这一设计的直接验证（跟 `ImpactConfig::default()`
/// 恒不产生冲击滑点是同一种保证）。
#[test]
fn cash_interest_is_zero_when_not_configured() {
    let symbol = Symbol::from("NOYIELD");
    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol, bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let mut strategy = ScriptedStrategy::new("golden-no-yield", vec![]);
    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let initial_cash = 10_000.00;
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, initial_cash);

    assert_eq!(out.total_cash_interest, 0.0);
    for (_, equity) in &out.equity_curve {
        assert_eq!(*equity, initial_cash, "不计息时权益应全程恒为 initial_cash");
    }
}

/// 预热期内不计息（`Engine::with_cash_yield_annual_pct` 文档：预热期账户状态恒为
/// "initial_cash + 空持仓"的既有契约不能被计息悄悄打破）。4 根 bar，
/// `trade_start_date = d(3)`：d1/d2 是预热期，d3/d4 是"真正交易"的两天。
///
/// 如果预热期真的偷偷计了息，d3 当天的现金会是
/// `initial_cash × (1+daily_rate)^3`（3 天累计）；本测试断言 d3 当天现金恰好是
/// `initial_cash × (1+daily_rate)^1`（只有 d3 这一天的利息），证明 d1/d2 两天
/// 全程没有产生任何利息——不是"利息被计算了但没记录进曲线"，是"预热期根本没有
/// 计息这个动作发生过"。
#[test]
fn cash_interest_does_not_accrue_during_warmup() {
    let symbol = Symbol::from("WARMUP");
    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 10.00, 10.00, 10.00, 10.00),
        bar(d(4), 10.00, 10.00, 10.00, 10.00),
    ];
    let mut raw = BTreeMap::new();
    raw.insert(symbol, bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let mut strategy = ScriptedStrategy::new("golden-warmup-no-interest", vec![]);
    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let initial_cash = 10_000.00;
    let annual_pct = 1.5;
    let engine = Engine::new(&market_data, rules, cost, 0.0)
        .with_cash_yield_annual_pct(annual_pct)
        .with_trade_start_date(d(3));
    let out = engine.run(&mut strategy, initial_cash);

    let daily_rate = annual_pct / 100.0 / 252.0;
    let expected_d3 = initial_cash * (1.0 + daily_rate).powi(1);
    let expected_d4 = initial_cash * (1.0 + daily_rate).powi(2);

    assert_eq!(
        out.equity_curve.len(),
        2,
        "预热期(d1,d2)不记录曲线，只有 d3/d4 两条: {:?}",
        out.equity_curve
    );
    assert_eq!(out.equity_curve[0].0, d(3));
    assert!(
        (out.equity_curve[0].1 - expected_d3).abs() < 1e-9,
        "d3 当天现金应只含 d3 这一天的利息（{expected_d3}），如果预热期偷偷计了息 \
         这里会是 initial_cash×(1+r)^3，got {}",
        out.equity_curve[0].1
    );
    assert_eq!(out.equity_curve[1].0, d(4));
    assert!(
        (out.equity_curve[1].1 - expected_d4).abs() < 1e-9,
        "d4 当天现金应是 d3/d4 两天复利（{expected_d4}），got {}",
        out.equity_curve[1].1
    );
}
