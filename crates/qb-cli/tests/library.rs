//! `--library` / `quantbrew library` 集成测试（SPEC-M3-增量.md §3.5-A）。
//!
//! 通过 `env!("CARGO_BIN_EXE_quantbrew")` 实际起子进程跑编译出来的二进制——不是重新
//! 实现一遍 `write_to_library`/`library_cmd` 的逻辑再自测自己，而是黑盒验证真实 CLI
//! 命令的行为，包括：
//! - 不传 `--library` 时零回归（不产生任何库文件）；
//! - 传 `--library` 时 index.jsonl 追加、report.json 落盘、字段齐全；
//! - `quantbrew library <dir>` 能读出对比表；
//! - `quantbrew schema` 输出合法 JSON。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use chrono::NaiveDate;
use qb_core::Symbol;

fn quantbrew_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_quantbrew"))
}

fn write_config(dir: &std::path::Path, csv_path: &std::path::Path, kind_block: &str) -> PathBuf {
    let config_path = dir.join("config.toml");
    let content = format!(
        r#"
[data]
files = {{ "SYN" = "{csv}" }}

[engine]
initial_cash = 100000.0
rules = "ashare"
slippage_bps = 0.0

[cost]
commission_bps = 2.5
min_commission = 5.0
stamp_bps = 5.0

{kind_block}

[benchmark]
kind = "buy_and_hold"
weight = 1.0
"#,
        csv = csv_path.display(),
    );
    std::fs::write(&config_path, content).unwrap();
    config_path
}

fn setup_dir(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir =
        std::env::temp_dir().join(format!("qb-cli-library-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("SYN_daily.csv");
    let bars =
        qb_testkit::random_walk_bars(120, 7, NaiveDate::from_ymd_opt(2021, 1, 1).unwrap(), 10.0);
    qb_testkit::write_bars_csv(&csv_path, &bars).unwrap();
    let symbol = Symbol::from("SYN");
    let mut files = BTreeMap::new();
    files.insert(symbol, csv_path.clone());
    (dir, csv_path)
}

#[test]
fn without_library_flag_no_side_effects_are_created() {
    let (dir, csv_path) = setup_dir("no-lib");
    let config_path = write_config(
        &dir,
        &csv_path,
        "[strategy]\nkind = \"buy_and_hold\"\nweight = 0.9",
    );
    let would_be_lib_dir = dir.join("would-be-library");

    let output = Command::new(quantbrew_bin())
        .args(["run", config_path.to_str().unwrap()])
        .output()
        .expect("failed to run quantbrew");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !would_be_lib_dir.exists(),
        "不传 --library 不应该创建任何库目录（零回归）"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn library_flag_appends_index_and_writes_report() {
    let (dir, csv_path) = setup_dir("with-lib");
    let lib_dir = dir.join("mylib");

    let config1 = write_config(
        &dir,
        &csv_path,
        "[strategy]\nkind = \"buy_and_hold\"\nweight = 0.9",
    );
    let out1 = Command::new(quantbrew_bin())
        .args([
            "run",
            config1.to_str().unwrap(),
            "--library",
            lib_dir.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run quantbrew");
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );

    let index_path = lib_dir.join("index.jsonl");
    assert!(index_path.exists());
    let content1 = std::fs::read_to_string(&index_path).unwrap();
    assert_eq!(content1.lines().count(), 1, "第一次运行后应该恰好一行");

    let record1: serde_json::Value =
        serde_json::from_str(content1.lines().next().unwrap()).unwrap();
    assert_eq!(record1["strategy"], "buy_and_hold");
    assert!(record1["run_at"].is_string());
    assert!(record1["metrics"]["total_return"].is_number());
    assert_eq!(record1["data"]["rows"], 120);
    // 协调者反馈：index.jsonl 要存标的代码列表，对比表要有标的列。
    assert_eq!(record1["symbols"], serde_json::json!(["SYN"]));
    let report_path = record1["report_path"].as_str().unwrap();
    assert!(
        std::path::Path::new(report_path).exists(),
        "report_path 指向的文件应该真实存在"
    );
    // report.json 内容本身不应该含任何 run_at/时间戳字段（确定性边界，SPEC-M3 要点 1）。
    let report_content = std::fs::read_to_string(report_path).unwrap();
    assert!(
        !report_content.contains("run_at"),
        "report.json 报告体不应该出现 run_at 字段"
    );

    // 第二次运行（不同策略），追加进同一个 index.jsonl。
    let config2 = write_config(
        &dir,
        &csv_path,
        "[strategy]\nkind = \"sma_cross\"\nfast = 5\nslow = 20\nweight = 0.8",
    );
    let out2 = Command::new(quantbrew_bin())
        .args([
            "run",
            config2.to_str().unwrap(),
            "--library",
            lib_dir.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run quantbrew");
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );

    let content2 = std::fs::read_to_string(&index_path).unwrap();
    assert_eq!(content2.lines().count(), 2, "第二次运行后应该恰好两行");

    // quantbrew library <dir> 能读出对比表，且两个策略名都出现。
    let lib_out = Command::new(quantbrew_bin())
        .args(["library", lib_dir.to_str().unwrap()])
        .output()
        .expect("failed to run quantbrew library");
    assert!(
        lib_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&lib_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&lib_out.stdout);
    assert!(
        stdout.contains("buy_and_hold"),
        "对比表应包含 buy_and_hold: {stdout}"
    );
    assert!(
        stdout.contains("sma_cross"),
        "对比表应包含 sma_cross: {stdout}"
    );
    assert!(stdout.contains("标的"), "对比表应有“标的”表头: {stdout}");
    assert!(stdout.contains("SYN"), "对比表应包含标的代码 SYN: {stdout}");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn schema_subcommand_outputs_valid_json() {
    let output = Command::new(quantbrew_bin())
        .args(["schema"])
        .output()
        .expect("failed to run quantbrew schema");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("schema 输出应该是合法 JSON");
    assert!(parsed["definitions"]["strategyConfig"].is_object());
}

#[test]
fn invalid_config_is_rejected_with_structured_field_name() {
    let (dir, csv_path) = setup_dir("invalid-cfg");
    // weight=1.5 超出合法范围 (0,1]。
    let config_path = write_config(
        &dir,
        &csv_path,
        "[strategy]\nkind = \"buy_and_hold\"\nweight = 1.5",
    );

    let output = Command::new(quantbrew_bin())
        .args(["run", config_path.to_str().unwrap()])
        .output()
        .expect("failed to run quantbrew");
    assert!(!output.status.success(), "非法配置应该以非零状态码退出");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("strategy.weight"),
        "错误信息应该含字段名: {stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
