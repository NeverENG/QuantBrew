//! 互证黄金测试（SPEC-M5-增量.md §2）："单因子 momentum 的 FactorCombo 与既有 CsMomentum
//! 在同一数据上的选股序列完全一致——这是新旧实现互证的黄金测试"。
//!
//! 数学依据：z-score 是严格单调的仿射变换（当截面方差>0时，`z=(x-mean)/std`，
//! `std>0`），不改变同一截面内的相对排序；当方差=0（截面全部同分）时，FactorCombo
//! 的 z 分全体退化为 0，跟 CsMomentum 直接对相同分数排序一样，两者都会走到同一条
//! "按 Symbol 字典序打破平局"规则——所以无论截面方差是否为 0，两个实现在任意一天的
//! 排序结果都必须完全一致，这个测试逐日、逐标的断言这一点，不只是抽样检查。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{Ctx, Portfolio, Strategy, Symbol};
use qb_strategies::{CsMomentum, FactorCombo, FactorSpec, SizingSpec};

fn build_pool(
    symbols: &[&str],
    n_days: usize,
    seed_base: u64,
    start_price_base: f64,
) -> BTreeMap<Symbol, Vec<qb_core::Bar>> {
    let start = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    let mut pool = BTreeMap::new();
    for (i, &s) in symbols.iter().enumerate() {
        let bars = qb_testkit::random_walk_bars(
            n_days,
            seed_base + i as u64,
            start,
            start_price_base + i as f64 * 7.0,
        );
        pool.insert(Symbol::from(s), bars);
    }
    pool
}

/// 跑一整段数据，逐日调用两个策略，断言每一天返回的信号集合（symbol -> target_weight）
/// 完全一致。两个策略必须用相同的 lookback/top_k/rebalance_days/weight 构造
/// （FactorCombo 只配一个 momentum 因子、权重为正），否则比较没有意义。
fn assert_signals_match_every_day(
    mut cs: CsMomentum,
    mut fc: FactorCombo,
    pool: &BTreeMap<Symbol, Vec<qb_core::Bar>>,
) {
    let portfolio = Portfolio::new(1_000_000.0);
    let n_days = pool.values().next().expect("池非空").len();
    for day_idx in 0..n_days {
        let mut bars = BTreeMap::new();
        let mut date = None;
        for (sym, series) in pool {
            let b = series[day_idx];
            date = Some(b.date);
            bars.insert(sym.clone(), b);
        }
        let ctx = Ctx {
            date: date.expect("池非空"),
            bars: &bars,
            portfolio: &portfolio,
            equity: 1_000_000.0,
            min_tradable_shares: 0.0,
        };
        let mut sig_cs = cs.on_session_close(&ctx);
        let mut sig_fc = fc.on_session_close(&ctx);
        sig_cs.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        sig_fc.sort_by(|a, b| a.symbol.cmp(&b.symbol));

        assert_eq!(
            sig_cs.len(),
            sig_fc.len(),
            "day_idx={day_idx} date={:?}: CsMomentum 发了 {} 条信号，FactorCombo 发了 {} 条",
            date,
            sig_cs.len(),
            sig_fc.len()
        );
        for (a, b) in sig_cs.iter().zip(sig_fc.iter()) {
            assert_eq!(
                a.symbol, b.symbol,
                "day_idx={day_idx}: 广播的标的集合不一致"
            );
            assert!(
                (a.target_weight - b.target_weight).abs() < 1e-9,
                "day_idx={day_idx} date={:?} symbol={}: CsMomentum={} FactorCombo={}",
                date,
                a.symbol,
                a.target_weight,
                b.target_weight
            );
        }
    }
}

#[test]
fn factor_combo_single_momentum_factor_matches_cs_momentum_stock_picks() {
    let lookback = 20;
    let top_k = 3;
    let rebalance_days = 10;
    let weight = 0.9;

    let cs = CsMomentum::new(
        lookback,
        top_k,
        rebalance_days,
        weight,
        0,
        0,
        SizingSpec::default(),
    )
    .unwrap();
    let fc = FactorCombo::new(
        vec![FactorSpec {
            name: "momentum".to_string(),
            lookback,
            weight: 1.0,
        }],
        top_k,
        rebalance_days,
        weight,
        0,
        0,
        SizingSpec::default(),
    )
    .unwrap();

    let symbols = ["AAA", "BBB", "CCC", "DDD", "EEE"];
    let pool = build_pool(&symbols, 300, 1_000, 50.0);
    assert_signals_match_every_day(cs, fc, &pool);
}

#[test]
fn factor_combo_single_momentum_factor_matches_cs_momentum_with_different_positive_factor_weight() {
    // 因子权重不要求归一（SPEC §2）：这里用 factor weight=3.7（任意正数）而不是 1.0，
    // 证明"排序不变"跟因子权重的具体正数值无关，只要符号是正的。
    let lookback = 60;
    let top_k = 2;
    let rebalance_days = 15;
    let weight = 0.8;

    let cs = CsMomentum::new(
        lookback,
        top_k,
        rebalance_days,
        weight,
        0,
        0,
        SizingSpec::default(),
    )
    .unwrap();
    let fc = FactorCombo::new(
        vec![FactorSpec {
            name: "momentum".to_string(),
            lookback,
            weight: 3.7,
        }],
        top_k,
        rebalance_days,
        weight,
        0,
        0,
        SizingSpec::default(),
    )
    .unwrap();

    let symbols = ["AAA", "BBB", "CCC", "DDD", "EEE", "FFF", "GGG"];
    let pool = build_pool(&symbols, 250, 2_000, 30.0);
    assert_signals_match_every_day(cs, fc, &pool);
}
