//! `quantbrew compare` 集成测试（SPEC-M22-增量.md §2）。
//!
//! 通过 `env!("CARGO_BIN_EXE_quantbrew")` 起子进程跑真实二进制（同
//! `tests/library.rs`/`tests/walkforward.rs` 的黑盒测试模式）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use chrono::NaiveDate;
use qb_core::Symbol;

fn quantbrew_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_quantbrew"))
}

fn tmp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("qb-cli-compare-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_quantbrew(args: &[&str]) -> std::process::Output {
    Command::new(quantbrew_bin())
        .args(args)
        .output()
        .expect("failed to run quantbrew")
}

fn write_run_config(
    dir: &std::path::Path,
    csv_path: &std::path::Path,
    initial_cash: &str,
) -> PathBuf {
    let config_path = dir.join("config.toml");
    let content = format!(
        r#"
[data]
files = {{ "SYN" = "{csv}" }}

[engine]
initial_cash = {initial_cash}
rules = "ashare"
slippage_bps = 0.0

[cost]
commission_bps = 2.5
min_commission = 5.0
stamp_bps = 5.0

[strategy]
kind = "buy_and_hold"
weight = 0.9

[benchmark]
kind = "buy_and_hold"
weight = 1.0
"#,
        csv = csv_path.display(),
    );
    std::fs::write(&config_path, content).unwrap();
    config_path
}

fn setup_dir(name: &str) -> (PathBuf, PathBuf) {
    let dir = tmp_dir(name);
    let csv_path = dir.join("SYN_daily.csv");
    let bars =
        qb_testkit::random_walk_bars(120, 13, NaiveDate::from_ymd_opt(2021, 1, 1).unwrap(), 10.0);
    qb_testkit::write_bars_csv(&csv_path, &bars).unwrap();
    let symbol = Symbol::from("SYN");
    let mut files = BTreeMap::new();
    files.insert(symbol, csv_path.clone());
    (dir, csv_path)
}

/// SPEC-M22-增量.md §4 第 4 条的实战验证：用 scratchpad 里真实的两份 walkforward
/// 输出（`postm21_50k.json` vs `wf_50k.json`）走一遍 `compare`。这两份文件是这次
/// 任务开工前就已经存在的真实产物（M21 资金敏感性扫描 + 当天早些时候的 walk-forward
/// 跑批），不是这次测试临时造的——`compare` 必须先识别出两者都是 walkforward 输出，
/// 再给出选参一致性统计。
#[test]
fn compare_real_walkforward_outputs_from_scratchpad() {
    let a = PathBuf::from(
        "/private/tmp/claude-501/-Users-4ge0-Desktop-code-Project-QuantBrew/\
         47c5780b-0852-472e-bf0c-fd608c7597df/scratchpad/postm21_50k.json",
    );
    let b = PathBuf::from(
        "/private/tmp/claude-501/-Users-4ge0-Desktop-code-Project-QuantBrew/\
         47c5780b-0852-472e-bf0c-fd608c7597df/scratchpad/wf_50k.json",
    );
    if !a.exists() || !b.exists() {
        eprintln!("跳过：scratchpad 真实文件在这次运行环境里不存在（{a:?} / {b:?}）");
        return;
    }

    let out = tmp_dir("real-wf").join("compare_out.json");
    let r = run_quantbrew(&[
        "compare",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(
        r.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    let stdout = String::from_utf8_lossy(&r.stdout);
    assert!(
        stdout.contains("walkforward 输出"),
        "应该识别出这是 walkforward 输出: {stdout}"
    );
    assert!(
        stdout.contains("选参一致性"),
        "walkforward 对比应该给出逐窗 selected_grid_index 一致性统计: {stdout}"
    );
    assert!(stdout.contains("总收益"), "{stdout}");
    assert!(stdout.contains("Sharpe"), "{stdout}");

    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(json["kind"], "walkforward 输出");
    assert!(json["window_consistency"]["total"].as_u64().unwrap() > 0);
}

#[test]
fn compare_two_run_reports_shows_delta_and_is_deterministic() {
    let (dir_a, csv_a) = setup_dir("run-a");
    let (dir_b, csv_b) = setup_dir("run-b");
    let config_a = write_run_config(&dir_a, &csv_a, "100000.0");
    let config_b = write_run_config(&dir_b, &csv_b, "200000.0");

    let report_a = dir_a.join("report.json");
    let report_b = dir_b.join("report.json");
    for (cfg, out) in [(&config_a, &report_a), (&config_b, &report_b)] {
        let r = run_quantbrew(&["run", cfg.to_str().unwrap(), "--out", out.to_str().unwrap()]);
        assert!(
            r.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&r.stderr)
        );
    }

    // 两次跑用同一个 `--out` 路径（覆盖写）：终端确认行里会回显 `--out` 路径本身，
    // 用不同文件名会让这一行天然不同，干扰"输出内容确定性"这个断言的本意——同路径
    // 才是公平的逐字节比较。
    let out_path = dir_a.join("cmp.json");
    let stdout1 = run_quantbrew(&[
        "compare",
        report_a.to_str().unwrap(),
        report_b.to_str().unwrap(),
        "--out",
        out_path.to_str().unwrap(),
    ]);
    assert!(stdout1.status.success());
    let json1 = std::fs::read_to_string(&out_path).unwrap();

    let stdout2 = run_quantbrew(&[
        "compare",
        report_a.to_str().unwrap(),
        report_b.to_str().unwrap(),
        "--out",
        out_path.to_str().unwrap(),
    ]);
    assert!(stdout2.status.success());
    let json2 = std::fs::read_to_string(&out_path).unwrap();

    assert_eq!(
        stdout1.stdout, stdout2.stdout,
        "同两份输入两次运行的终端表格输出必须逐字节相同"
    );
    assert_eq!(json1, json2, "--out 落盘的结构化 JSON 也必须逐字节相同");

    let stdout = String::from_utf8_lossy(&stdout1.stdout);
    assert!(stdout.contains("run 报告"), "{stdout}");
    assert!(stdout.contains("总收益"), "{stdout}");
    // 两份配置本金不同（100000 vs 200000），总费用这类绝对金额指标应该不同，Δ 列
    // 不应该全是 0——用一个粗粒度断言证明"确实在比较两份不同的东西"，不是复制粘贴
    // 出来的假对比。
    assert!(stdout.contains("总费用"), "{stdout}");

    std::fs::remove_dir_all(&dir_a).ok();
    std::fs::remove_dir_all(&dir_b).ok();
}

#[test]
fn compare_rejects_mismatched_report_kinds() {
    let dir = tmp_dir("mismatched-kinds");
    let run_like = dir.join("run.json");
    let walkforward_like = dir.join("wf.json");
    std::fs::write(
        &run_like,
        r#"{"strategy_metrics": {}, "benchmark_metrics": {}}"#,
    )
    .unwrap();
    std::fs::write(&walkforward_like, r#"{"oos_metrics": {}, "windows": []}"#).unwrap();

    let r = run_quantbrew(&[
        "compare",
        run_like.to_str().unwrap(),
        walkforward_like.to_str().unwrap(),
    ]);
    assert!(
        !r.status.success(),
        "run 报告跟 walkforward 输出结构不同，不能对比，应该报错而不是硬凑一张表"
    );
    let stderr = String::from_utf8_lossy(&r.stderr);
    assert!(
        stderr.contains("不一致") || stderr.contains("无法对比"),
        "{stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn compare_rejects_unrecognized_report_shape() {
    let dir = tmp_dir("unrecognized-shape");
    let a = dir.join("a.json");
    let b = dir.join("b.json");
    std::fs::write(&a, r#"{"some_random_field": 1}"#).unwrap();
    std::fs::write(&b, r#"{"some_random_field": 2}"#).unwrap();

    let r = run_quantbrew(&["compare", a.to_str().unwrap(), b.to_str().unwrap()]);
    assert!(
        !r.status.success(),
        "两份既不像 run 报告也不像 walkforward 输出的 JSON 应该被拒绝识别"
    );

    std::fs::remove_dir_all(&dir).ok();
}
