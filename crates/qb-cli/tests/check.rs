//! SPEC-M5.5-打磨.md §2：`quantbrew check` 扩展到 events.csv 与 daily↔events 交叉
//! 检查。黑盒集成测试（跟 `tests/library.rs` 同一套模式：起子进程跑真实二进制）。

use std::path::PathBuf;
use std::process::Command;

use chrono::NaiveDate;
use qb_core::{CorporateEvent, Symbol};

fn quantbrew_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_quantbrew"))
}

fn tmp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("qb-cli-check-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn check_reports_events_row_count_and_cross_check_when_events_file_present() {
    let dir = tmp_dir("with-events");
    let bars_path = dir.join("AAA_daily.csv");
    let events_path = dir.join("AAA_events.csv");
    let bars =
        qb_testkit::random_walk_bars(20, 1, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
    qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();
    qb_testkit::write_events_csv(
        &events_path,
        &[CorporateEvent {
            symbol: Symbol::from("AAA"),
            ex_date: bars[5].date,
            cash_per_share: 0.3,
            share_ratio: 1.0,
        }],
    )
    .unwrap();

    let output = Command::new(quantbrew_bin())
        .args(["check", bars_path.to_str().unwrap()])
        .output()
        .expect("failed to run quantbrew");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("20 行行情通过质检"), "stdout: {stdout}");
    assert!(
        stdout.contains("1 行公司行为事件通过质检"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("交叉检查"), "应该提到交叉检查: {stdout}");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn check_reports_helpful_hint_when_events_file_missing() {
    let dir = tmp_dir("no-events");
    let bars_path = dir.join("BBB_daily.csv");
    let bars =
        qb_testkit::random_walk_bars(10, 2, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
    qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();
    // 故意不创建 BBB_events.csv。

    let output = Command::new(quantbrew_bin())
        .args(["check", bars_path.to_str().unwrap()])
        .output()
        .expect("failed to run quantbrew");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("未找到公司行为事件文件"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("BBB_events.csv"),
        "应该指出推导出的文件名: {stdout}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn check_fails_with_clear_message_on_bad_events_quality() {
    let dir = tmp_dir("bad-events");
    let bars_path = dir.join("CCC_daily.csv");
    let events_path = dir.join("CCC_events.csv");
    let bars =
        qb_testkit::random_walk_bars(10, 3, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
    qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();
    std::fs::write(
        &events_path,
        "ex_date,cash_per_share,share_ratio\n2024-01-03,-1.0,1.0\n",
    )
    .unwrap();

    let output = Command::new(quantbrew_bin())
        .args(["check", bars_path.to_str().unwrap()])
        .output()
        .expect("failed to run quantbrew");
    assert!(!output.status.success(), "负分红应该导致质检失败退出");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("负"), "错误信息应该指出负分红: {stderr}");
    assert!(
        stderr.contains("CCC_events.csv"),
        "错误信息应该指出具体文件: {stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
