//! SPEC-M5-增量.md §3 + coordinator 裁决（M5 收尾）：`[risk].apply_to_benchmark`
//! （默认 `false`）——`[risk]` 默认只作用于 `[strategy]`，不作用于 `[benchmark]`。
//! 黑盒集成测试：通过 `env!("CARGO_BIN_EXE_quantbrew")` 起子进程跑真实编译出来的
//! 二进制（跟 `tests/library.rs` 同一套模式），构造一个真实会触发回撤熔断的合成价格
//! 崩盘场景，对比三份配置的 `report.json`：
//! - 无 `[risk]`（基线）
//! - 有 `[risk]`、`apply_to_benchmark` 缺省（= false）
//! - 有 `[risk]`、`apply_to_benchmark = true`
//!
//! 断言：默认时 benchmark 侧数字与不配 `[risk]` 时逐字节一致、`benchmark_risk_events`
//! 字段不出现；显式 `true` 时 benchmark 侧复现"提前离场、此后现金躺平"的行为
//! （`equal_weight_hold` 只在第一天发一次信号，被强制清仓后永不再入场）。

use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::NaiveDate;
use qb_core::Bar;

fn quantbrew_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_quantbrew"))
}

fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
}

fn bar(date: NaiveDate, close: f64) -> Bar {
    Bar {
        date,
        open: close,
        high: close,
        low: close,
        close,
        volume: 100_000.0,
        amount: 1_000_000.0,
        adj_close: close,
    }
}

/// 单标的 "AAA"：d1/d2 平价 100.00，d3 崩盘到 70.00（-30%，> 20% 熔断线），
/// d4 起长期维持在 70.00（给冷静期 3 天 + 恢复留足空间）。跟
/// `crates/qb-engine/tests/golden.rs` 的黄金测试同一个数字，方便交叉核对。
fn crash_bars() -> Vec<Bar> {
    let mut bars = vec![bar(d(1), 100.00), bar(d(2), 100.00), bar(d(3), 70.00)];
    for day in 4..=15u32 {
        bars.push(bar(d(day), 70.00));
    }
    bars
}

fn setup_dir(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "qb-cli-risk-apply-to-benchmark-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("AAA_daily.csv");
    qb_testkit::write_bars_csv(&csv_path, &crash_bars()).unwrap();
    (dir, csv_path)
}

fn write_config(dir: &Path, csv_path: &Path, risk_block: &str) -> PathBuf {
    let config_path = dir.join(format!("config-{}.toml", risk_block.len()));
    let content = format!(
        r#"
[data]
files = {{ "AAA" = "{csv}" }}

[engine]
initial_cash = 100000.0
rules = "ashare"
slippage_bps = 0.0

[cost]
commission_bps = 2.5
min_commission = 5.0
stamp_bps = 5.0

[strategy]
kind = "equal_weight_hold"
weight = 0.9

[benchmark]
kind = "equal_weight_hold"
weight = 1.0

{risk_block}
"#,
        csv = csv_path.display(),
    );
    std::fs::write(&config_path, content).unwrap();
    config_path
}

fn run_and_parse(config_path: &Path, out_path: &Path) -> serde_json::Value {
    let output = Command::new(quantbrew_bin())
        .args([
            "run",
            config_path.to_str().unwrap(),
            "--out",
            out_path.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run quantbrew");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report_json = std::fs::read_to_string(out_path).unwrap();
    serde_json::from_str(&report_json).unwrap()
}

#[test]
fn apply_to_benchmark_default_false_leaves_benchmark_byte_identical_to_no_risk_config() {
    let (dir, csv_path) = setup_dir("default-false");

    let no_risk_cfg = write_config(&dir, &csv_path, "");
    let no_risk_out = dir.join("no_risk.json");
    let no_risk_report = run_and_parse(&no_risk_cfg, &no_risk_out);

    let default_risk_cfg = write_config(
        &dir,
        &csv_path,
        "[risk]\nmax_drawdown = 0.20\ncooldown_days = 3\n",
    );
    let default_risk_out = dir.join("default_risk.json");
    let default_risk_report = run_and_parse(&default_risk_cfg, &default_risk_out);

    // --- benchmark 侧：默认 apply_to_benchmark=false，跟完全不配 [risk] 时逐字节一致 ---
    assert_eq!(
        no_risk_report["benchmark_metrics"], default_risk_report["benchmark_metrics"],
        "默认不应用风控时，benchmark 的指标应该跟不配 [risk] 完全一致"
    );
    assert_eq!(
        no_risk_report["benchmark_equity_curve"], default_risk_report["benchmark_equity_curve"],
        "默认不应用风控时，benchmark 的权益曲线应该逐点一致"
    );
    assert!(
        default_risk_report.get("benchmark_risk_events").is_none(),
        "默认不应用风控时，benchmark_risk_events 字段不应出现（skip_serializing_if 生效）：{default_risk_report}"
    );

    // --- strategy 侧：[risk] 依然对 strategy 生效（没有被误关掉）---
    assert!(
        default_risk_report.get("strategy_risk_events").is_some(),
        "[risk] 应该仍然对 strategy 生效，strategy_risk_events 不应缺失：{default_risk_report}"
    );
    let strategy_events = default_risk_report["strategy_risk_events"]
        .as_array()
        .unwrap();
    assert!(
        !strategy_events.is_empty(),
        "崩盘场景下 strategy 侧应该至少有一次风控干预"
    );
    assert!(
        strategy_events
            .iter()
            .any(|e| e["kind"] == "drawdown_breaker"),
        "应该能看到回撤熔断事件: {strategy_events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn apply_to_benchmark_true_reproduces_early_exit_on_benchmark() {
    let (dir, csv_path) = setup_dir("apply-true");

    let no_risk_cfg = write_config(&dir, &csv_path, "");
    let no_risk_out = dir.join("no_risk.json");
    let no_risk_report = run_and_parse(&no_risk_cfg, &no_risk_out);

    let applied_cfg = write_config(
        &dir,
        &csv_path,
        "[risk]\nmax_drawdown = 0.20\ncooldown_days = 3\napply_to_benchmark = true\n",
    );
    let applied_out = dir.join("applied.json");
    let applied_report = run_and_parse(&applied_cfg, &applied_out);

    // --- benchmark 侧：显式 apply_to_benchmark=true，应该真的触发熔断、提前离场 ---
    assert!(
        applied_report.get("benchmark_risk_events").is_some(),
        "apply_to_benchmark=true 时 benchmark 应该产生风控事件：{applied_report}"
    );
    let bench_events = applied_report["benchmark_risk_events"].as_array().unwrap();
    assert!(!bench_events.is_empty());
    assert!(
        bench_events.iter().any(|e| e["kind"] == "drawdown_breaker"),
        "应该能看到 benchmark 侧的回撤熔断事件: {bench_events:?}"
    );

    // "提前离场、此后现金躺平"：equal_weight_hold 只在第一天发一次信号，被强制清仓后
    // 不会再重新入场——被风控作用的 benchmark 的总收益率应该明显低于不受风控影响的
    // 版本（没有 [risk] 时，价格从 100 崩到 70 后一直趴着，benchmark 应该是亏损的；
    // 被强制平仓后反而应该比"一直裸持有到底"更早止损、亏得更少，但胜负关系不是本
    // 测试要断言的重点——重点是"数字必须不同"，证明风控确实作用在 benchmark 上了）。
    let no_risk_return = no_risk_report["benchmark_metrics"]["total_return"]
        .as_f64()
        .unwrap();
    let applied_return = applied_report["benchmark_metrics"]["total_return"]
        .as_f64()
        .unwrap();
    assert!(
        (no_risk_return - applied_return).abs() > 1e-9,
        "apply_to_benchmark=true 时 benchmark 的总收益率应该跟不受风控影响时不同: {no_risk_return} vs {applied_return}"
    );

    // 强制清仓后不再重新入场：期末权益曲线应该走平（equal_weight_hold 沉默，
    // 没有信号能让它在冷静期结束后重新买回来）。
    let curve = applied_report["benchmark_equity_curve"].as_array().unwrap();
    let last = curve.last().unwrap()[1].as_f64().unwrap();
    let second_last = curve[curve.len() - 2][1].as_f64().unwrap();
    assert!(
        (last - second_last).abs() < 1e-6,
        "被强制清仓后应该没有持仓、权益曲线走平"
    );

    std::fs::remove_dir_all(&dir).ok();
}
