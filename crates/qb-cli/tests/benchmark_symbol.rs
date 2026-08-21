//! #26 amihud 复测任务书第一步：`[benchmark].symbol`（files 模式单标的基准装配）。
//! 黑盒集成测试：通过 `env!("CARGO_BIN_EXE_quantbrew")` 起子进程跑真实编译出来的
//! 二进制（跟 `tests/risk_apply_to_benchmark.rs`/`tests/walkforward.rs` 同一套模式）。
//!
//! 核心断言不是"没报错"，是"真的只买了这一个标的"：`buy_and_hold` 对 `ctx.bars`
//! 里出现的*每个*标的都会发信号（SPEC §6 澄清的既有语义），所以"多标的池 + 设
//! symbol"跑出来的基准指标必须跟"单独一个只含这个标的的池子"跑出来的基准指标
//! 逐字节相同，且跟"多标的池 + 不设 symbol"（买光整个池子）的基准指标不同——三份
//! 数字互相印证，不是只看"没有 BBB 的成交记录"这一个侧面。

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

/// AAA：从 100 涨到 100+9=109（每天 +1）。
fn aaa_bars() -> Vec<Bar> {
    (1..=10u32)
        .map(|day| bar(d(day), 100.0 + (day - 1) as f64))
        .collect()
}

/// BBB：跟 AAA 同一组交易日，但价格路径完全不同（从 50 跌到 50-9=41），确保
/// "买光整个池子"跟"只买 AAA"的基准表现必须不同——不然测试没有区分力。
fn bbb_bars() -> Vec<Bar> {
    (1..=10u32)
        .map(|day| bar(d(day), 50.0 - (day - 1) as f64))
        .collect()
}

fn setup_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "qb-cli-benchmark-symbol-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_config(dir: &Path, files_toml: &str, benchmark_extra: &str) -> PathBuf {
    let config_path = dir.join(format!("config-{}.toml", benchmark_extra.len()));
    let content = format!(
        r#"
[data]
files = {{ {files_toml} }}

[engine]
initial_cash = 100000.0
rules = "ashare"
slippage_bps = 0.0

[cost]
commission_bps = 0.0
min_commission = 0.0
stamp_bps = 0.0

[strategy]
kind = "buy_and_hold"
weight = 0.5

[benchmark]
kind = "buy_and_hold"
weight = 0.4
{benchmark_extra}
"#,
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

fn run_and_expect_failure(config_path: &Path) -> String {
    let out_path = config_path.with_extension("out.json");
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
        !output.status.success(),
        "这份配置应该被结构化拒绝，但跑成功了"
    );
    String::from_utf8_lossy(&output.stderr).to_string()
}

#[test]
fn benchmark_symbol_isolates_single_symbol_out_of_a_multi_symbol_pool() {
    let dir = setup_dir("isolate");
    let aaa_csv = dir.join("AAA_daily.csv");
    let bbb_csv = dir.join("BBB_daily.csv");
    qb_testkit::write_bars_csv(&aaa_csv, &aaa_bars()).unwrap();
    qb_testkit::write_bars_csv(&bbb_csv, &bbb_bars()).unwrap();

    let files_toml = format!(
        r#""AAA" = "{}", "BBB" = "{}""#,
        aaa_csv.display(),
        bbb_csv.display()
    );

    // 1) 多标的池，不设 symbol：基准买光整个池子（AAA+BBB 等权），现状零回归路径。
    let no_symbol_cfg = write_config(&dir, &files_toml, "");
    let no_symbol_report = run_and_parse(&no_symbol_cfg, &dir.join("no_symbol.json"));

    // 2) 多标的池，设 symbol="AAA"：基准应该只买 AAA。
    let with_symbol_cfg = write_config(&dir, &files_toml, "symbol = \"AAA\"");
    let with_symbol_report = run_and_parse(&with_symbol_cfg, &dir.join("with_symbol.json"));

    // 3) 单独一个只含 AAA 的池子（参照系）：跟 (2) 的基准指标必须逐字节相同。
    let solo_files_toml = format!(r#""AAA" = "{}""#, aaa_csv.display());
    let solo_cfg = write_config(&dir, &solo_files_toml, "");
    let solo_report = run_and_parse(&solo_cfg, &dir.join("solo.json"));

    // --- 核心断言 1：symbol="AAA" 的基准跟"只有 AAA 的独立池子"逐字节相同 ---
    assert_eq!(
        with_symbol_report["benchmark_metrics"], solo_report["benchmark_metrics"],
        "symbol=\"AAA\" 的基准应该跟单独一个只含 AAA 的池子逐字节相同的表现"
    );
    assert_eq!(
        with_symbol_report["benchmark_equity_curve"], solo_report["benchmark_equity_curve"],
        "symbol=\"AAA\" 的基准权益曲线应该跟单独一个只含 AAA 的池子逐点相同"
    );

    // --- 核心断言 2：symbol="AAA" 的基准成交记录里只有 AAA，没有 BBB ---
    let with_symbol_fills = with_symbol_report["benchmark_fills"].as_array().unwrap();
    assert!(
        !with_symbol_fills.is_empty(),
        "buy_and_hold 应该至少有一笔建仓成交"
    );
    assert!(
        with_symbol_fills.iter().all(|f| f["symbol"] == "AAA"),
        "symbol=\"AAA\" 时基准成交记录里不应该出现 BBB: {with_symbol_fills:?}"
    );

    // --- 核心断言 3：不设 symbol 时基准买光整个池子（AAA+BBB 都有成交） ---
    let no_symbol_fills = no_symbol_report["benchmark_fills"].as_array().unwrap();
    let no_symbol_symbols: std::collections::BTreeSet<&str> = no_symbol_fills
        .iter()
        .map(|f| f["symbol"].as_str().unwrap())
        .collect();
    assert_eq!(
        no_symbol_symbols,
        std::collections::BTreeSet::from(["AAA", "BBB"]),
        "不设 symbol 时应该是现状（买光整个池子），零回归: {no_symbol_fills:?}"
    );

    // --- 核心断言 4：两种基准的表现必须不同（AAA 涨、BBB 跌，路径故意设计成分叉） ---
    assert_ne!(
        with_symbol_report["benchmark_metrics"]["total_return"],
        no_symbol_report["benchmark_metrics"]["total_return"],
        "symbol=\"AAA\"（只买涨的 AAA）跟不设 symbol（AAA+BBB 各买一半）的总收益率应该不同"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn benchmark_symbol_not_in_data_files_is_rejected_with_structured_error() {
    let dir = setup_dir("missing-symbol");
    let aaa_csv = dir.join("AAA_daily.csv");
    qb_testkit::write_bars_csv(&aaa_csv, &aaa_bars()).unwrap();
    let files_toml = format!(r#""AAA" = "{}""#, aaa_csv.display());

    let cfg = write_config(&dir, &files_toml, "symbol = \"ZZZ\"");
    let stderr = run_and_expect_failure(&cfg);
    assert!(
        stderr.contains("benchmark.symbol"),
        "错误信息应该指向 benchmark.symbol 字段: {stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn benchmark_symbol_with_non_buy_and_hold_kind_is_rejected_with_structured_error() {
    let dir = setup_dir("kind-conflict");
    let aaa_csv = dir.join("AAA_daily.csv");
    qb_testkit::write_bars_csv(&aaa_csv, &aaa_bars()).unwrap();
    let files_toml = format!(r#""AAA" = "{}""#, aaa_csv.display());

    let config_path = dir.join("config.toml");
    let content = format!(
        r#"
[data]
files = {{ {files_toml} }}

[engine]
initial_cash = 100000.0
rules = "ashare"
slippage_bps = 0.0

[cost]
commission_bps = 0.0
min_commission = 0.0
stamp_bps = 0.0

[strategy]
kind = "buy_and_hold"
weight = 0.5

[benchmark]
kind = "equal_weight_hold"
weight = 1.0
symbol = "AAA"
"#,
    );
    std::fs::write(&config_path, content).unwrap();

    let stderr = run_and_expect_failure(&config_path);
    assert!(
        stderr.contains("benchmark.symbol"),
        "kind != buy_and_hold 时设置 symbol 应该被结构化拒绝，错误信息指向 benchmark.symbol: {stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

// ============================================================================
// `quantbrew walkforward` 路径：真实踩过的坑，专门留一个回归测试钉住。
//
// `crate::backtest::run_backtest` 在 `quantbrew run` 里调用基准时传的 `label` 恰好
// 就是字面量 `"benchmark"`，但在 `quantbrew walkforward` 里传的是 `"wf-bench-w{i}"`
// 这种每窗独立的调试标签——如果"symbol 只能在 role=="benchmark" 时设置"这条规则
// 被下沉到 `validate::build_strategy`（该函数在真实回测时也被复用来构造每个窗口的
// `Strategy` 实例），会在 walk-forward 每个窗口真实跑基准时把自己合法的
// `[benchmark].symbol` 也拒绝掉——这是本任务开发过程中真实触发过的报错（"字段
// wf-bench-w0.symbol 非法"），上面这组只跑 `quantbrew run` 的测试完全没有覆盖到，
// 所以专门留一个跑 `quantbrew walkforward` 的版本。
// ============================================================================

fn bar_trend(date: NaiveDate, start: f64, step: f64, t: u32) -> Bar {
    bar(date, start + step * t as f64)
}

/// 200 个连续自然日，AAA 缓慢上涨（100 -> 100+0.4*199=179.6）。
fn aaa_bars_long() -> Vec<Bar> {
    let start_date = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    (0..200u32)
        .map(|t| bar_trend(start_date + chrono::Days::new(t as u64), 100.0, 0.4, t))
        .collect()
}

/// 跟 AAA 完全同一组交易日，缓慢下跌（100 -> 100-0.4*199=20.4），确保"买光整个
/// 池子"跟"只买 AAA"的基准表现在测试段必须不同。
fn bbb_bars_long() -> Vec<Bar> {
    let start_date = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    (0..200u32)
        .map(|t| bar_trend(start_date + chrono::Days::new(t as u64), 100.0, -0.4, t))
        .collect()
}

fn write_walkforward_config(dir: &Path, files_toml: &str, benchmark_extra: &str) -> PathBuf {
    let config_path = dir.join(format!("wf-config-{}.toml", benchmark_extra.len()));
    let content = format!(
        r#"
[data]
files = {{ {files_toml} }}

[engine]
initial_cash = 100000.0
rules = "crypto"
slippage_bps = 0.0

[cost]
commission_bps = 0.0
min_commission = 0.0
stamp_bps = 0.0

[benchmark]
kind = "buy_and_hold"
weight = 0.4
{benchmark_extra}

[walkforward]
train_days = 126
test_days = 21
warmup_days = 5
metric = "total_return"

[[walkforward.grid]]
kind = "buy_and_hold"
weight = 0.3
"#,
    );
    std::fs::write(&config_path, content).unwrap();
    config_path
}

fn run_walkforward_and_parse(config_path: &Path, out_path: &Path) -> serde_json::Value {
    let output = Command::new(quantbrew_bin())
        .args([
            "walkforward",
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
fn walkforward_benchmark_symbol_isolates_single_symbol_and_matches_a_solo_run() {
    let dir = setup_dir("walkforward-isolate");
    let aaa_csv = dir.join("AAA_daily.csv");
    let bbb_csv = dir.join("BBB_daily.csv");
    qb_testkit::write_bars_csv(&aaa_csv, &aaa_bars_long()).unwrap();
    qb_testkit::write_bars_csv(&bbb_csv, &bbb_bars_long()).unwrap();

    let files_toml = format!(
        r#""AAA" = "{}", "BBB" = "{}""#,
        aaa_csv.display(),
        bbb_csv.display()
    );

    // 1) 多标的池，不设 symbol：基准买光整个池子，现状零回归路径。
    let no_symbol_cfg = write_walkforward_config(&dir, &files_toml, "");
    let no_symbol_report =
        run_walkforward_and_parse(&no_symbol_cfg, &dir.join("wf_no_symbol.json"));

    // 2) 多标的池，设 symbol="AAA"：基准应该只买 AAA——这一步在修这个功能的过程中
    //    曾经真的报错退出过（见上面模块级注释），不是纸面推演。
    let with_symbol_cfg = write_walkforward_config(&dir, &files_toml, "symbol = \"AAA\"");
    let with_symbol_report =
        run_walkforward_and_parse(&with_symbol_cfg, &dir.join("wf_with_symbol.json"));

    // 3) 单独一个只含 AAA 的池子（参照系）。
    let solo_files_toml = format!(r#""AAA" = "{}""#, aaa_csv.display());
    let solo_cfg = write_walkforward_config(&dir, &solo_files_toml, "");
    let solo_report = run_walkforward_and_parse(&solo_cfg, &dir.join("wf_solo.json"));

    assert_eq!(
        with_symbol_report["benchmark_oos_metrics"], solo_report["benchmark_oos_metrics"],
        "walkforward 里 symbol=\"AAA\" 的基准 OOS 指标应该跟单独一个只含 AAA 的池子逐字节相同"
    );
    assert_eq!(
        with_symbol_report["benchmark_oos_equity_curve"], solo_report["benchmark_oos_equity_curve"],
        "walkforward 里 symbol=\"AAA\" 的基准 OOS 权益曲线应该逐点相同"
    );
    assert_ne!(
        with_symbol_report["benchmark_oos_metrics"]["total_return"],
        no_symbol_report["benchmark_oos_metrics"]["total_return"],
        "symbol=\"AAA\"（只买涨的 AAA）跟不设 symbol（AAA+BBB 各买一部分，BBB 下跌）\
        的基准 OOS 总收益率应该不同"
    );

    std::fs::remove_dir_all(&dir).ok();
}
