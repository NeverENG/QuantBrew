//! M16 技术打磨专项：`qb_report::Metrics::rejections_by_reason` 的端到端场景测试。
//!
//! 背景：一次资金敏感性分析里，"不足一手拒单"曾经只能靠 `Rejection.reason` 字符串
//! 匹配统计——违反 CLAUDE.md 禁令 1（语义不能靠字符串匹配承载）。这里用真实
//! `Engine::run` 跑出一个会触发 `RejectReason::BelowOneLot` 的场景（高价股 + 小额
//! 初始资金：`BuyAndHold` 全仓买入时目标股数长期不足一手），验证
//! `qb_report::compute_metrics` 产出的 `rejections_by_reason` 分类计数与手工按
//! `reason_kind` 过滤出的条数一致，且 `halt_rejections` 与
//! `rejections_by_reason[&RejectReason::Halt]` 保持向后兼容的恒等关系。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{RejectReason, Symbol};
use qb_data::{CheckMode, load_market_data};
use qb_engine::{AShareCost, AShareRules, Engine};
use qb_report::{RunResult, compute_metrics};
use qb_strategies::BuyAndHold;

#[test]
fn below_one_lot_rejections_are_classified_correctly_in_metrics() {
    let dir = std::env::temp_dir().join(format!("qb-cli-below-one-lot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("HIGH_daily.csv");

    // 高价股（起始价 20000）：30 根合成 bar，全程价格量级不变。
    let bars = qb_testkit::random_walk_bars(
        30,
        7,
        NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
        20_000.0,
    );
    qb_testkit::write_bars_csv(&csv_path, &bars).unwrap();

    let symbol = Symbol::from("HIGH");
    let mut files = BTreeMap::new();
    files.insert(symbol.clone(), csv_path.clone());
    let market_data = load_market_data(&files, CheckMode::Strict, None).unwrap();

    // 小额初始资金：5000 元全仓买入 20000 元/股的标的，目标股数 = 5000/20000 = 0.25
    // 股，远不足一手（100 股/手），撞 RejectReason::BelowOneLot。
    let initial_cash = 5_000.0;
    let mut strategy = BuyAndHold::new(1.0).unwrap();
    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let engine = Engine::new(&market_data, rules, cost, 2.0);
    let out = engine.run(&mut strategy, initial_cash);

    // 场景前提检查：确实撞了至少一条 BelowOneLot 拒单，否则本测试没有测到目标场景
    // （场景本身失效应该让测试先在这里失败，而不是让后面的断言静默通过一个空场景）。
    let expected_below_one_lot = out
        .rejections
        .iter()
        .filter(|r| r.reason_kind == RejectReason::BelowOneLot)
        .count();
    assert!(
        expected_below_one_lot > 0,
        "场景设计失效：高价股+小资金应至少触发一次 BelowOneLot 拒单，实际 0 条：{:?}",
        out.rejections
    );

    let result = RunResult {
        name: "strategy(buy_and_hold_high_price)".to_string(),
        equity_curve: out.equity_curve,
        holdings_curve: out.holdings_curve,
        fills: out.fills,
        rejections: out.rejections,
        corporate_events: out.corporate_events,
        risk_events: out.risk_events,
        exit_events: out.exit_events,
        universe_exit_events: out.universe_exit_events,
        initial_cash,
        cash_curve: out.cash_curve,
        final_portfolio: out.final_portfolio,
        pending_orders: out.pending_orders,
        attribution: out.attribution,
        rebalance_weight_checks: out.rebalance_weight_checks,
        total_cash_interest: out.total_cash_interest,
    };

    let metrics = compute_metrics(&result);

    assert_eq!(
        metrics.rejections_by_reason[&RejectReason::BelowOneLot],
        expected_below_one_lot,
        "rejections_by_reason[BelowOneLot] 应该等于手工按 reason_kind 过滤出的条数"
    );
    assert_eq!(
        metrics.halt_rejections,
        metrics.rejections_by_reason[&RejectReason::Halt],
        "halt_rejections 必须与 rejections_by_reason 里 Halt 类的值一致（向后兼容承诺）"
    );

    // 这个场景（只买不卖、无停牌、无涨跌停）不应该触发其余任何拒单原因。
    for reason in [
        RejectReason::Halt,
        RejectReason::PriceLimit,
        RejectReason::InsufficientSellable,
        RejectReason::NoPosition,
        RejectReason::NonPositiveShares,
        RejectReason::InsufficientCash,
    ] {
        assert_eq!(
            metrics.rejections_by_reason[&reason], 0,
            "场景不应触发 {reason:?} 拒单，rejections_by_reason 应为 0"
        );
    }

    // 全枚举分类：即便这个场景里从未发生，7 个变体的 key 也都要存在。
    assert_eq!(metrics.rejections_by_reason.len(), 7);

    std::fs::remove_dir_all(&dir).ok();
}
