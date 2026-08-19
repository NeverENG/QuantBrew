//! `quantbrew paper` 集成测试（SPEC-M6-增量.md §4）：黑盒起子进程跑真实二进制，同一套
//! 模式见 `tests/check.rs`/`tests/library.rs`。用 qb-testkit 合成数据（不碰 `data/`）。
//!
//! 覆盖 SPEC §4 列出的验收项：
//! 2. 对账测试：构造台账后篡改历史数据一行，断言报错并指出分歧日；
//! 3. 幂等测试：同日连续 step 两次，台账只有一条记录。
//! 另外补：init 的基本行为、`--rebase` 恢复流程、`status` 的只读性质。

use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::NaiveDate;

fn quantbrew_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_quantbrew"))
}

fn tmp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("qb-cli-paper-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 40 根合成 bar（`next_business_day` 递推，跳周末），sma_cross(fast=3, slow=5) 在这个
/// 窗口内会有多次金叉/死叉——保证 `[paper].inception_date` 到窗口末尾之间真的会发生
/// 成交，不是一路空仓（空仓也能测对账/幂等，但测不到"篡改历史数据影响到已有成交记录"
/// 这条真正有意义的路径）。
fn setup(dir: &Path) -> (PathBuf, Vec<chrono::NaiveDate>) {
    let bars_path = dir.join("SYN_daily.csv");
    let bars =
        qb_testkit::random_walk_bars(40, 2026, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
    qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();
    let dates: Vec<NaiveDate> = bars.iter().map(|b| b.date).collect();

    let ledger_dir = dir.join("ledger");
    let config_path = dir.join("paper.toml");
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

[strategy]
kind = "sma_cross"
fast = 3
slow = 5
weight = 0.9

[benchmark]
kind = "buy_and_hold"
weight = 1.0

[paper]
inception_date = "{inception}"
ledger_dir = "{ledger_dir}"
"#,
        csv = bars_path.display(),
        inception = dates[0],
        ledger_dir = ledger_dir.display(),
    );
    std::fs::write(&config_path, content).unwrap();
    (config_path, dates)
}

fn ledger_file(dir: &Path) -> PathBuf {
    dir.join("ledger").join("ledger.jsonl")
}

/// 篡改 `bars_path` 里 `date` 那一行的价格（模拟"上游数据被订正"）：
/// open/high/low/close/adj_close 整体按同一个比例缩放，不是只改 close 一个数字——
/// 保持 low <= open/close <= high 的 OHLC 内部一致性不被破坏（质检会拒绝不一致的行），
/// 同时确实让"这一天的价格数据变了"。只改行数不变的这一行，不改日期、不改其余行。
fn tamper_close_price(bars_path: &Path, date: NaiveDate) {
    let original = std::fs::read_to_string(bars_path).unwrap();
    let tampered: String = original
        .lines()
        .map(|line| {
            if line.starts_with(&date.to_string()) {
                let fields: Vec<&str> = line.split(',').collect();
                let scale = 1.05_f64;
                let scaled = |i: usize| -> f64 { fields[i].parse::<f64>().unwrap() * scale };
                format!(
                    "{},{},{},{},{},{},{},{}",
                    fields[0],
                    scaled(1),
                    scaled(2),
                    scaled(3),
                    scaled(4),
                    fields[5],
                    fields[6],
                    scaled(7),
                )
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(bars_path, tampered + "\n").unwrap();
}

fn ledger_line_count(dir: &Path) -> usize {
    std::fs::read_to_string(ledger_file(dir))
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

fn run_step(config: &Path, as_of: NaiveDate, extra_args: &[&str]) -> std::process::Output {
    let mut args = vec![
        "paper".to_string(),
        "step".to_string(),
        config.display().to_string(),
        "--as-of".to_string(),
        as_of.to_string(),
    ];
    args.extend(extra_args.iter().map(|s| s.to_string()));
    Command::new(quantbrew_bin())
        .args(&args)
        .output()
        .expect("failed to run quantbrew")
}

#[test]
fn init_reports_config_summary_and_is_idempotent() {
    let dir = tmp_dir("init");
    let (config, _dates) = setup(&dir);

    let out1 = Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let stdout1 = String::from_utf8_lossy(&out1.stdout);
    assert!(stdout1.contains("inception_date"));
    assert!(stdout1.contains("台账现状: 空"));

    // 幂等：再 init 一次不报错、不清空（此时台账还是空，谈不上"清空"，但至少不报错）。
    let out2 = Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out2.status.success());

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn step_appends_one_entry_per_call_and_status_reads_it_back() {
    let dir = tmp_dir("step-basic");
    let (config, dates) = setup(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    // 用倒数第 10 天到最后一天，逐日 step 十次（跟 SPEC §4.4 演示同一种用法）。
    let replay_dates = &dates[dates.len() - 10..];
    for d in replay_dates {
        let out = run_step(&config, *d, &[]);
        assert!(
            out.status.success(),
            "step {d} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert_eq!(
        ledger_line_count(&dir),
        10,
        "十次 step 应该恰好产生十条台账记录"
    );

    let status = Command::new(quantbrew_bin())
        .args(["paper", "status", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(status.status.success());
    let stdout = String::from_utf8_lossy(&status.stdout);
    assert!(stdout.contains("记录数: 10"));
    assert!(stdout.contains(&replay_dates.last().unwrap().to_string()));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn repeated_step_on_same_as_of_does_not_duplicate_ledger_entry() {
    let dir = tmp_dir("idempotent");
    let (config, dates) = setup(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    let d = dates[dates.len() - 3];
    let out1 = run_step(&config, d, &[]);
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert_eq!(ledger_line_count(&dir), 1);

    // 连续两次，台账只应该有一条记录（SPEC-M6-增量.md §4 验收项 3）。
    let out2 = run_step(&config, d, &[]);
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        ledger_line_count(&dir),
        1,
        "同一天重复 step 不应该追加第二条记录"
    );
    assert!(String::from_utf8_lossy(&out2.stdout).contains("已记账，无变化"));

    let out3 = run_step(&config, d, &[]);
    assert!(out3.status.success());
    assert_eq!(ledger_line_count(&dir), 1, "第三次重复同样幂等");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn tampering_a_historical_row_makes_step_fail_reconciliation_and_name_the_divergent_day() {
    let dir = tmp_dir("reconcile-tamper");
    let (config, dates) = setup(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    // 建立三天台账。
    let d1 = dates[dates.len() - 6];
    let d2 = dates[dates.len() - 5];
    let d3 = dates[dates.len() - 4];
    for d in [d1, d2, d3] {
        let out = run_step(&config, d, &[]);
        assert!(
            out.status.success(),
            "step {d} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert_eq!(ledger_line_count(&dir), 3);

    let bars_path = dir.join("SYN_daily.csv");
    tamper_close_price(&bars_path, d2);

    // 用一个新的、比台账更晚的 as_of 重跑，应该在 d2 报错（首个分歧日），而不是
    // 悄悄接受、也不是报在 d3 或更晚。
    let out = run_step(&config, d3, &[]);
    assert!(
        !out.status.success(),
        "篡改历史数据后 step 应该失败，而不是静默通过"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&d2.to_string()),
        "错误信息应该点名首个分歧日 {d2}: {stderr}"
    );
    assert!(
        stderr.contains("对账失败"),
        "错误信息应该说明是对账失败: {stderr}"
    );
    // 台账不应该被这次失败的 step 污染（既不应该追加新记录，也不应该改动旧记录）。
    assert_eq!(ledger_line_count(&dir), 3, "对账失败时台账不应该被修改");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn rebase_rebuilds_ledger_from_tampered_data_and_backs_up_old_ledger() {
    let dir = tmp_dir("rebase");
    let (config, dates) = setup(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    let d1 = dates[dates.len() - 6];
    let d2 = dates[dates.len() - 5];
    let d3 = dates[dates.len() - 4];
    for d in [d1, d2, d3] {
        let out = run_step(&config, d, &[]);
        assert!(out.status.success());
    }
    let ledger_before = std::fs::read_to_string(ledger_file(&dir)).unwrap();

    let bars_path = dir.join("SYN_daily.csv");
    tamper_close_price(&bars_path, d2);

    // 不带 --rebase 应该失败（上一测试已经验证过这条路径，这里只是前置条件）。
    let out_fail = run_step(&config, d3, &[]);
    assert!(!out_fail.status.success());

    // 带 --rebase 应该成功，重建出的台账仍然是 3 条（对应原来那 3 个已 step 过的日期，
    // d3 本身也在这三条之内，所以重建后条数不变，只是内容按新数据刷新）。
    let out_rebase = run_step(&config, d3, &["--rebase"]);
    assert!(
        out_rebase.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_rebase.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out_rebase.stdout).contains("rebase 完成")
            || String::from_utf8_lossy(&out_rebase.stdout).contains("完成")
    );

    assert_eq!(ledger_line_count(&dir), 3);

    let backup_path = ledger_file(&dir).with_extension("jsonl.bak");
    assert!(
        backup_path.exists(),
        "旧台账应该被备份为 .bak: {}",
        backup_path.display()
    );
    let backup_content = std::fs::read_to_string(&backup_path).unwrap();
    assert_eq!(
        backup_content, ledger_before,
        "备份内容应该是重建之前的原始台账"
    );

    // 重建之后，正常 step（不带 --rebase）应该重新对账通过（新数据下自洽）。
    let out_after = run_step(&config, d3, &[]);
    assert!(
        out_after.status.success(),
        "rebase 之后重新 step 应该对账通过: {}",
        String::from_utf8_lossy(&out_after.stderr)
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn status_before_any_step_reports_zero_records_without_error() {
    let dir = tmp_dir("status-empty");
    let (config, _dates) = setup(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    let out = Command::new(quantbrew_bin())
        .args(["paper", "status", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("记录数: 0"));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn as_of_before_inception_date_is_a_clear_error_not_a_panic() {
    let dir = tmp_dir("as-of-too-early");
    let (config, dates) = setup(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    let too_early = dates[0] - chrono::Duration::days(1);
    let out = run_step(&config, too_early, &[]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("inception_date"));

    std::fs::remove_dir_all(&dir).ok();
}

/// `--as-of` 早于台账已有最新记录：这是用户输入错误（拼错日期/传反了），不是数据被
/// 改动过——错误信息不应该建议"可能是引擎确定性 bug"或提"数据指纹"，应该直接说明
/// "早于台账最新记录"并提示 `--rebase` 是唯一的往回改选项。
#[test]
fn as_of_moving_backwards_gives_a_direct_error_not_the_engine_bug_suggestion() {
    let dir = tmp_dir("as-of-backwards");
    let (config, dates) = setup(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    let d_recent = dates[dates.len() - 3];
    let d_earlier = dates[dates.len() - 5];
    let out1 = run_step(&config, d_recent, &[]);
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );

    let out2 = run_step(&config, d_earlier, &[]);
    assert!(
        !out2.status.success(),
        "--as-of 往回走应该报错，而不是被接受"
    );
    let stderr = String::from_utf8_lossy(&out2.stderr);
    assert!(
        stderr.contains("早于台账已有的最新记录"),
        "应该给出直接的说明: {stderr}"
    );
    assert!(
        !stderr.contains("引擎确定性 bug") && !stderr.contains("数据指纹"),
        "这是用户输入错误，不应该给出'可能是引擎 bug'/数据指纹相关的误导性建议: {stderr}"
    );
    assert!(
        stderr.contains("--rebase"),
        "应该提示 --rebase 是唯一的往回改选项: {stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// M19 D18 改进（`docs/PROCESSING.md` D18："横截面数据迟到使模拟盘快照为暂估值"）：
/// 两个标的 A/B 共享同一条交易日轴，B 的行情文件人为截掉最后一天——模拟"B 的行情
/// 源比 A 慢一天到货"这个真实事故场景。`--as-of` 定到全局最后一天（A 有、B 没有）时，
/// `step` 的快照打印与台账落盘都应该标注"B 数据未到、权益为暂估"；`status` 纯读台账
/// 也应该看到同样的标注（证明它确实落了盘，不只是当次 step 的临时输出）。
fn setup_with_one_symbol_missing_the_last_day(dir: &Path) -> (PathBuf, Vec<NaiveDate>) {
    let bars_a =
        qb_testkit::random_walk_bars(40, 7001, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
    let bars_b =
        qb_testkit::random_walk_bars(40, 7002, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 20.0);
    assert_eq!(
        bars_a.last().unwrap().date,
        bars_b.last().unwrap().date,
        "两个标的用同样的 n/start_date 生成，交易日轴必须一致，否则下面\"截掉最后一天\"\
        就不是在制造横截面缺口，而是制造了别的东西"
    );
    let dates: Vec<NaiveDate> = bars_a.iter().map(|b| b.date).collect();

    let path_a = dir.join("A_daily.csv");
    qb_testkit::write_bars_csv(&path_a, &bars_a).unwrap();
    let path_b = dir.join("B_daily.csv");
    // B 少写最后一行——"B 的最新数据日 < 全局最后一天"，正是 D18 的真实根因。
    qb_testkit::write_bars_csv(&path_b, &bars_b[..bars_b.len() - 1]).unwrap();

    let ledger_dir = dir.join("ledger");
    let config_path = dir.join("paper.toml");
    let content = format!(
        r#"
[data]
files = {{ "A" = "{path_a}", "B" = "{path_b}" }}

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
kind = "buy_and_hold"
weight = 1.0

[paper]
inception_date = "{inception}"
ledger_dir = "{ledger_dir}"
"#,
        path_a = path_a.display(),
        path_b = path_b.display(),
        inception = dates[dates.len() - 5],
        ledger_dir = ledger_dir.display(),
    );
    std::fs::write(&config_path, content).unwrap();
    (config_path, dates)
}

#[test]
fn step_flags_provisional_when_a_symbols_data_has_not_arrived_yet() {
    let dir = tmp_dir("provisional-late-data");
    let (config, dates) = setup_with_one_symbol_missing_the_last_day(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    let last_date = *dates.last().unwrap();
    let out = run_step(&config, last_date, &[]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("暂估"),
        "step 打印的快照应该标注暂估: {stdout}"
    );
    assert!(stdout.contains('B'), "应该点名是 B 标的缺数据: {stdout}");
    assert!(
        stdout.contains("1 个标的数据未到"),
        "恰好只有 B 一个标的缺数据，不应该把 A 也算进去: {stdout}"
    );

    // 落盘的台账行也要带这个标注（不只是当次终端输出的临时信息）。
    let raw = std::fs::read_to_string(ledger_file(&dir)).unwrap();
    assert!(
        raw.contains("provisional_symbols"),
        "台账行应该持久化这个标注: {raw}"
    );
    assert!(raw.contains("\"B\""), "台账行应该点名 B: {raw}");

    // `status` 纯读台账，应该看到同样的标注——证明这不是只在 step 那次输出里才有的
    // 临时信息，而是真的落了盘、之后随时能读回来。
    let status = Command::new(quantbrew_bin())
        .args(["paper", "status", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(status.status.success());
    let status_stdout = String::from_utf8_lossy(&status.stdout);
    assert!(
        status_stdout.contains("暂估"),
        "status 也应该标注暂估: {status_stdout}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// 反向确认：横截面完整（两个标的当天都有数据）时，不应该出现暂估提示——避免
/// 上面那条测试通过是因为"提示词永远打印"这种退化实现。
#[test]
fn step_does_not_flag_provisional_when_cross_section_is_complete() {
    let dir = tmp_dir("provisional-complete");
    let (config, dates) = setup_with_one_symbol_missing_the_last_day(&dir);
    Command::new(quantbrew_bin())
        .args(["paper", "init", config.to_str().unwrap()])
        .output()
        .unwrap();

    // 倒数第二天：A、B 当天都有数据（B 只是缺最后一天，不缺倒数第二天）。
    let second_to_last = dates[dates.len() - 2];
    let out = run_step(&config, second_to_last, &[]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("暂估"),
        "横截面完整的日子不应该出现暂估提示: {stdout}"
    );

    let raw = std::fs::read_to_string(ledger_file(&dir)).unwrap();
    assert!(
        !raw.contains("provisional_symbols"),
        "空 Vec 应该被 skip_serializing_if 省略，不应该出现这个 key: {raw}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
