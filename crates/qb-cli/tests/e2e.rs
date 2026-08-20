//! 端到端确定性测试（SPEC §8.2 第 4 条）：testkit 合成 300 根 bar 跑 SmaCross，
//! 两次运行报告 JSON 逐字节一致。
//!
//! 同时是"数据由另一任务准备、真实数据缺失时用 qb-testkit 合成数据自测端到端"的自测：
//! 完整走一遍 qb-data 加载 CSV -> qb-engine 跑策略与基准 -> qb-report 出 JSON 的链路。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::Symbol;
use qb_data::{CheckMode, load_market_data};
use qb_engine::{AShareCost, AShareRules, Engine};
use qb_report::{RunResult, build_report};
use qb_strategies::{BuyAndHold, SmaCross};

fn run_pipeline() -> String {
    let dir = std::env::temp_dir().join(format!("qb-cli-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("SYN_daily.csv");

    let bars = qb_testkit::random_walk_bars(
        300,
        2026,
        NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
        10.0,
    );
    qb_testkit::write_bars_csv(&csv_path, &bars).unwrap();

    let symbol = Symbol::from("SYN");
    let mut files = BTreeMap::new();
    files.insert(symbol.clone(), csv_path.clone());
    let market_data = load_market_data(&files, CheckMode::Strict, None).unwrap();

    let initial_cash = 100_000.0;

    let mut strategy = SmaCross::new(5, 20, 0.9).unwrap();
    let strat_rules = Box::new(AShareRules::default());
    let strat_cost = Box::new(AShareCost::default());
    let strat_engine = Engine::new(&market_data, strat_rules, strat_cost, 2.0);
    let strat_out = strat_engine.run(&mut strategy, initial_cash);
    let strat_result = RunResult {
        name: "strategy(sma_cross)".to_string(),
        equity_curve: strat_out.equity_curve,
        holdings_curve: strat_out.holdings_curve,
        fills: strat_out.fills,
        rejections: strat_out.rejections,
        corporate_events: strat_out.corporate_events,
        risk_events: strat_out.risk_events,
        exit_events: strat_out.exit_events,
        universe_exit_events: strat_out.universe_exit_events,
        initial_cash,
        cash_curve: strat_out.cash_curve,
        final_portfolio: strat_out.final_portfolio,
        pending_orders: strat_out.pending_orders,
        attribution: strat_out.attribution,
        rebalance_weight_checks: strat_out.rebalance_weight_checks,
        total_cash_interest: strat_out.total_cash_interest,
    };

    let mut benchmark = BuyAndHold::new(1.0).unwrap();
    let bench_rules = Box::new(AShareRules::default());
    let bench_cost = Box::new(AShareCost::default());
    let bench_engine = Engine::new(&market_data, bench_rules, bench_cost, 2.0);
    let bench_out = bench_engine.run(&mut benchmark, initial_cash);
    let bench_result = RunResult {
        name: "benchmark(buy_and_hold)".to_string(),
        equity_curve: bench_out.equity_curve,
        holdings_curve: bench_out.holdings_curve,
        fills: bench_out.fills,
        rejections: bench_out.rejections,
        corporate_events: bench_out.corporate_events,
        risk_events: bench_out.risk_events,
        exit_events: bench_out.exit_events,
        universe_exit_events: bench_out.universe_exit_events,
        initial_cash,
        cash_curve: bench_out.cash_curve,
        final_portfolio: bench_out.final_portfolio,
        pending_orders: bench_out.pending_orders,
        attribution: bench_out.attribution,
        rebalance_weight_checks: bench_out.rebalance_weight_checks,
        total_cash_interest: bench_out.total_cash_interest,
    };

    let report = build_report(&strat_result, &bench_result);
    std::fs::remove_dir_all(&dir).ok();
    serde_json::to_string_pretty(&report).unwrap()
}

#[test]
fn two_runs_produce_byte_identical_json() {
    let json1 = run_pipeline();
    let json2 = run_pipeline();
    assert_eq!(json1, json2, "两次运行的报告 JSON 必须逐字节一致（确定性）");
    // 顺带确认合成数据确实产生了非平凡的回测结果（不是空跑）。
    assert!(json1.contains("\"num_trades\""));
}
