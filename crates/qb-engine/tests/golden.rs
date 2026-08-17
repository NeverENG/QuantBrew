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
use qb_core::{Bar, CorporateEvent, Side, Symbol};
use qb_engine::{AShareCost, AShareRules, Engine};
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
        assert!((eq - eeq).abs() < EPS, "equity on {date}: got {eq}, want {eeq}");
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
    assert!((ev.shares_before - 500.0).abs() < EPS, "应按开盘前持仓 500 股计算");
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
    assert!((sell.fee - 7.40).abs() < EPS, "佣金5.00+印花税2.40=7.40，got {}", sell.fee);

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
        assert!((eq - eeq).abs() < EPS, "equity on {date}: got {eq}, want {eeq}");
    }

    assert_eq!(out.corporate_events.len(), 1, "应恰好一笔送转处理记录: {:?}", out.corporate_events);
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
    assert!((pos.sellable - 750.0).abs() < EPS, "sellable 应同比例缩放到 750（全额可卖）");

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
    let (aaa, bbb, ccc) = (Symbol::from("AAA"), Symbol::from("BBB"), Symbol::from("CCC"));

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
                    qb_core::Signal { symbol: aaa.clone(), target_weight: 0.20 },
                    qb_core::Signal { symbol: bbb.clone(), target_weight: 0.30 },
                    qb_core::Signal { symbol: ccc.clone(), target_weight: 0.25 },
                ],
            ),
            (
                d(2),
                vec![qb_core::Signal { symbol: bbb.clone(), target_weight: 0.0 }],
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
        assert!((eq - eeq).abs() < EPS, "equity on {date}: got {eq}, want {eeq}");
    }

    let expected_holdings = [(d(1), 0usize), (d(2), 3), (d(3), 3), (d(4), 3)];
    for ((date, n), (edate, en)) in out.holdings_curve.iter().zip(expected_holdings.iter()) {
        assert_eq!(date, edate);
        assert_eq!(n, en, "holdings on {date}: got {n}, want {en}");
    }

    // --- 成交记录：d2 三笔买单 ---
    assert_eq!(out.fills.len(), 3, "应恰好三笔成交（都在 d2）: {:?}", out.fills);
    let by_symbol_fill: BTreeMap<Symbol, &qb_core::Fill> = out.fills.iter().map(|f| (f.symbol.clone(), f)).collect();
    assert!((by_symbol_fill[&aaa].shares - 2000.0).abs() < EPS);
    assert!((by_symbol_fill[&aaa].fee - 5.00).abs() < EPS);
    assert!((by_symbol_fill[&bbb].shares - 1500.0).abs() < EPS);
    assert!((by_symbol_fill[&bbb].fee - 7.50).abs() < EPS);
    assert!((by_symbol_fill[&ccc].shares - 1000.0).abs() < EPS);
    assert!((by_symbol_fill[&ccc].fee - 6.25).abs() < EPS);
    let total_fee: f64 = out.fills.iter().map(|f| f.fee).sum();
    assert!((total_fee - 18.75).abs() < EPS);

    // --- 拒单记录：停牌拒单 ---
    assert_eq!(out.rejections.len(), 1, "应恰好一笔拒单: {:?}", out.rejections);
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

    // --- 公司行为：停牌期间照常入账 ---
    assert_eq!(out.corporate_events.len(), 1, "应恰好一笔公司行为处理记录: {:?}", out.corporate_events);
    let ev = &out.corporate_events[0];
    assert_eq!(ev.symbol, bbb);
    assert_eq!(ev.date, d(3));
    assert!((ev.shares_before - 1500.0).abs() < EPS);
    assert!((ev.cash - 750.00).abs() < EPS);
    assert!((ev.shares_after - 1500.0).abs() < EPS, "share_ratio=1.0，股数不变");

    // --- 期末账户状态：BBB 因为卖单被拒，仍然持有 ---
    assert!((out.final_portfolio.cash - 25_731.25).abs() < EPS);
    let bbb_pos = out.final_portfolio.positions.get(&bbb).expect("BBB 卖单被拒，应仍持有");
    assert!((bbb_pos.shares - 1500.0).abs() < EPS);
    assert!((bbb_pos.sellable - 1500.0).abs() < EPS, "停牌不影响 sellable 本身的数值");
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
    assert_eq!(out.equity_curve.len(), 3, "d1/d2 是预热期，不应该出现在权益曲线里");
    for ((date, eq), (edate, eeq)) in out.equity_curve.iter().zip(expected_equity.iter()) {
        assert_eq!(date, edate);
        assert!((eq - eeq).abs() < EPS, "equity on {date}: got {eq}, want {eeq}");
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

    assert_eq!(out.fills.len(), 1, "预热期的信号被丢弃，只有 d3 那笔信号真正成交");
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
    let pos = out.final_portfolio.positions.get(&symbol).expect("应持有 AAA");
    assert!((pos.shares - 1000.0).abs() < EPS);
}
