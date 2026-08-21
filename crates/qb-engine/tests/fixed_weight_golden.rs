//! 黄金测试（SPEC-M29-增量.md §1）："两标的 60/40 权重、价格漂移后再平衡日回正的目标
//! 股数手算比对"——用真实 `qb_strategies::FixedWeight`（不是 `ScriptedStrategy`）跑真实
//! `Engine`，验证"同一份 target_weight，引擎在再平衡日按当天权益重新换算目标股数"确实
//! 能把因为价格漂移而跑偏的持仓权重拉回目标值。
//!
//! 成本模型全部置零（commission_bps=min_commission=stamp_bps=0，slippage=0），只隔离
//! "权重->股数"这一条换算逻辑本身，不跟费用计算混在一起（费用计算已经在
//! `golden.rs`/`cost.rs` 里验证过）。
//!
//! ============================== 手算过程 ==============================
//! 两标的 AAA(0.6)/BBB(0.4)，rebalance_days=2，initial_cash=100,000.00。
//!
//! --- Day d1（day_index=0，再平衡日：首个可交易日建仓）---
//! bars: AAA O=H=L=C=10.00；BBB O=H=L=C=10.00。
//! equity = cash(100,000) + 0 = 100,000.00。
//! Signal{AAA=0.6, BBB=0.4}：
//!   AAA 目标市值=60,000.00，目标股数(按 d1 close=10.00)=6,000 -> Buy 6,000，入队 d2 开盘。
//!   BBB 目标市值=40,000.00，目标股数(按 d1 close=10.00)=4,000 -> Buy 4,000，入队 d2 开盘。
//!
//! --- Day d2（day_index=1，非再平衡日）---
//! bars: AAA O=10.00(vs 前收 10.00，0%，不触发涨跌停) H=12.00 L=10.00 C=12.00（上涨）；
//!       BBB O=10.00(vs 前收 10.00，0%) H=10.00 L=9.00 C=9.00（下跌）。
//! 开盘撮合：Buy 6,000 AAA @10.00 -> cash -= 60,000；Buy 4,000 BBB @10.00 -> cash -= 40,000。
//!   cash = 100,000 - 60,000 - 40,000 = 0。持仓：AAA=6,000股(avg_cost=10)，BBB=4,000股。
//! 日终解锁：两者 sellable = shares（T+1，本日买入本日日终解锁）。
//! 收盘：equity = cash(0) + 6,000*12.00 + 4,000*9.00 = 72,000 + 36,000 = 108,000.00。
//! 无信号（非再平衡日）。价格漂移导致实际权重偏离目标：AAA 实际权重=72,000/108,000=66.7%
//!   （目标60%），BBB 实际权重=36,000/108,000=33.3%（目标40%）。
//!
//! --- Day d3（day_index=2，再平衡日）---
//! bars: AAA O=12.00(vs 前收 12.00，0%) H=L=C=12.00（持平）；BBB O=9.00(vs 前收 9.00，0%)
//!       H=L=C=9.00（持平）。无挂单可执行（d2 无信号）。
//! 收盘：equity 不变 = cash(0) + 6,000*12.00 + 4,000*9.00 = 108,000.00。
//! Signal{AAA=0.6, BBB=0.4}（同一份目标权重，权重本身没有变过）：
//!   AAA 目标市值 = 108,000*0.6 = 64,800.00，目标股数(按 d3 close=12.00) = 5,400；
//!     当前持仓 6,000 -> 差额 = -600 -> Sell 600，入队 d4 开盘。
//!   BBB 目标市值 = 108,000*0.4 = 43,200.00，目标股数(按 d3 close=9.00) = 4,800；
//!     当前持仓 4,000 -> 差额 = +800 -> Buy 800，入队 d4 开盘。
//!
//! --- Day d4（day_index=3，非再平衡日）---
//! bars: AAA O=12.00(vs 前收 12.00，0%) H=L=C=12.00；BBB O=9.00(vs 前收 9.00，0%) H=L=C=9.00。
//! 开盘撮合：AAA 6,000 股已在 d2 日终解锁，sellable>=600 -> Sell 600 @12.00 -> cash += 7,200；
//!   Buy 800 BBB @9.00 -> cash -= 7,200。cash 净变化 = 0，仍为 0。
//! 期末持仓：**AAA = 6,000 - 600 = 5,400 股；BBB = 4,000 + 800 = 4,800 股**
//!   —— 与上面 d3 手算的目标股数（5,400 / 4,800）完全吻合：这就是"价格漂移后再平衡日
//!   回正的目标股数"。
//! 收盘：equity = cash(0) + 5,400*12.00 + 4,800*9.00 = 64,800 + 43,200 = 108,000.00
//!   （零成本假设下再平衡本身不产生盈亏，权益不变）。
//! ======================================================================

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{Bar, Symbol};
use qb_engine::{AShareCost, AShareRules, Engine};
use qb_strategies::FixedWeight;

const EPS: f64 = 1e-6;

fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 3, day).unwrap()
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
        adj_close: close,
    }
}

fn zero_cost() -> AShareCost {
    AShareCost {
        commission_bps: 0.0,
        min_commission: 0.0,
        stamp_bps: 0.0,
    }
}

#[test]
fn golden_two_symbol_60_40_drift_then_rebalance_day_target_shares() {
    let aaa = Symbol::from("AAA");
    let bbb = Symbol::from("BBB");

    let aaa_bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 12.00, 10.00, 12.00),
        bar(d(3), 12.00, 12.00, 12.00, 12.00),
        bar(d(4), 12.00, 12.00, 12.00, 12.00),
    ];
    let bbb_bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 9.00, 9.00),
        bar(d(3), 9.00, 9.00, 9.00, 9.00),
        bar(d(4), 9.00, 9.00, 9.00, 9.00),
    ];

    let mut raw = BTreeMap::new();
    raw.insert(aaa.clone(), aaa_bars);
    raw.insert(bbb.clone(), bbb_bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let mut targets = BTreeMap::new();
    targets.insert(aaa.clone(), 0.6);
    targets.insert(bbb.clone(), 0.4);
    let mut strategy = FixedWeight::new(targets, 2).unwrap();

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(zero_cost());
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 100_000.00);

    assert!(
        out.rejections.is_empty(),
        "零成本+全程 0% 开盘涨跌幅，不应该有任何拒单: {:?}",
        out.rejections
    );

    let expected_equity = [
        (d(1), 100_000.00),
        (d(2), 108_000.00),
        (d(3), 108_000.00),
        (d(4), 108_000.00),
    ];
    assert_eq!(out.equity_curve.len(), expected_equity.len());
    for ((date, eq), (edate, eeq)) in out.equity_curve.iter().zip(expected_equity.iter()) {
        assert_eq!(date, edate);
        assert!(
            (eq - eeq).abs() < EPS,
            "equity on {date}: got {eq}, want {eeq}"
        );
    }

    let final_aaa = out
        .final_portfolio
        .positions
        .get(&aaa)
        .expect("AAA 应该仍有持仓");
    let final_bbb = out
        .final_portfolio
        .positions
        .get(&bbb)
        .expect("BBB 应该仍有持仓");

    assert!(
        (final_aaa.shares - 5_400.0).abs() < EPS,
        "AAA 应该在 d3 再平衡日回正到手算目标股数 5,400，got {}",
        final_aaa.shares
    );
    assert!(
        (final_bbb.shares - 4_800.0).abs() < EPS,
        "BBB 应该在 d3 再平衡日回正到手算目标股数 4,800，got {}",
        final_bbb.shares
    );

    assert!(
        (out.final_portfolio.cash - 0.0).abs() < EPS,
        "零成本假设下现金应该精确归零（60,000+40,000 建仓后满仓，再平衡换手净额为 0），got {}",
        out.final_portfolio.cash
    );

    // 成交记录：d2 开盘 2 笔建仓 Buy，d4 开盘 1 笔 Sell(AAA) + 1 笔 Buy(BBB) 再平衡换手。
    assert_eq!(out.fills.len(), 4, "应恰好 4 笔成交: {:?}", out.fills);
}

/// SPEC-M29-增量.md §1 停牌跳过测试（引擎集成版）："标的当日无 bar 时该标的当轮跳过
/// （既有停牌语义），不影响其他标的再平衡"——BBB 在再平衡日（d3）当天停牌（当日无
/// bar），AAA 应该照常按目标权重回正；BBB 的停牌期间订单被引擎忽略（既有
/// `signals_to_orders` 语义），不产生任何针对 BBB 的成交，也不影响 AAA 的成交。
#[test]
fn halted_symbol_on_rebalance_day_is_skipped_without_affecting_other_symbol() {
    let aaa = Symbol::from("AAA");
    let bbb = Symbol::from("BBB");

    // AAA 全程正常交易；BBB 只在 d1/d2 有 bar，d3/d4 停牌（不出现在该标的的 bar 序列
    // 里——`MarketData::from_series` 按标的各自的日期序列存储，某标的缺席某天即为
    // "当日无 bar"）。
    let aaa_bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 12.00, 10.00, 12.00),
        bar(d(3), 12.00, 12.00, 12.00, 12.00),
        bar(d(4), 12.00, 12.00, 12.00, 12.00),
    ];
    let bbb_bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 9.00, 9.00),
    ];

    let mut raw = BTreeMap::new();
    raw.insert(aaa.clone(), aaa_bars);
    raw.insert(bbb.clone(), bbb_bars);
    let market_data = qb_data::MarketData::from_series(raw);

    let mut targets = BTreeMap::new();
    targets.insert(aaa.clone(), 0.6);
    targets.insert(bbb.clone(), 0.4);
    let mut strategy = FixedWeight::new(targets, 2).unwrap();

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(zero_cost());
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 100_000.00);

    // d3 再平衡日给 BBB 发的信号（Sell/Buy 差额）因为 d3/d4 都没有 BBB 的 bar，永远
    // 无法转换成真实成交——BBB 的持仓应该原地停在 d2 建仓时的 4,000 股，不多不少。
    let final_bbb = out
        .final_portfolio
        .positions
        .get(&bbb)
        .expect("BBB 应该仍持有 d2 建仓的仓位（停牌期间无法交易，但既有持仓不会消失）");
    assert!(
        (final_bbb.shares - 4_000.0).abs() < EPS,
        "BBB 停牌期间应该原地不动，got {}",
        final_bbb.shares
    );

    // AAA 不受 BBB 停牌影响，仍应该在 d3 再平衡日回正到 5,400 股（跟上一个测试同样的
    // 手算数字：AAA 自己的价格路径完全一样，权重目标从未因为 BBB 缺席而被重新归一化）。
    let final_aaa = out
        .final_portfolio
        .positions
        .get(&aaa)
        .expect("AAA 应该仍有持仓");
    assert!(
        (final_aaa.shares - 5_400.0).abs() < EPS,
        "AAA 的再平衡不应该被 BBB 停牌影响，got {}",
        final_aaa.shares
    );
}
