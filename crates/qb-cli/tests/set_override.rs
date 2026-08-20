//! `--set 点路径=值` 集成测试（SPEC-M22-增量.md §1）。
//!
//! 通过 `env!("CARGO_BIN_EXE_quantbrew")` 实际起子进程跑编译出来的二进制（跟
//! `tests/library.rs`/`tests/walkforward.rs` 同一种黑盒测试方式），不重新实现一遍
//! 覆盖逻辑再自测自己。
//!
//! 核心验收（SPEC-M22-增量.md §4）：
//! 1. 等价性——`--set engine.initial_cash=50000` 的输出与手工把配置文件那一行改成
//!    同样内容后直接跑的输出逐字节相同（`set_override_output_matches_hand_edited_config`）。
//! 2. 三条错误路径——路径不存在 / 类型不符 / `paper` 上使用 `--set`（应拒绝）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use chrono::NaiveDate;
use qb_core::Symbol;

fn quantbrew_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_quantbrew"))
}

fn tmp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "qb-cli-set-override-test-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `initial_cash` 故意写成带下划线分隔符的浮点字面量（跟 `configs/momentum_10.toml`
/// 的真实写法一致），确认覆盖逻辑不依赖"原始字面量长得多干净"这种偶然细节。
fn write_run_config(
    dir: &std::path::Path,
    filename: &str,
    csv_path: &std::path::Path,
    initial_cash: &str,
) -> PathBuf {
    let config_path = dir.join(filename);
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
        qb_testkit::random_walk_bars(120, 11, NaiveDate::from_ymd_opt(2021, 1, 1).unwrap(), 10.0);
    qb_testkit::write_bars_csv(&csv_path, &bars).unwrap();
    let symbol = Symbol::from("SYN");
    let mut files = BTreeMap::new();
    files.insert(symbol, csv_path.clone());
    (dir, csv_path)
}

fn run_quantbrew(args: &[&str]) -> std::process::Output {
    Command::new(quantbrew_bin())
        .args(args)
        .output()
        .expect("failed to run quantbrew")
}

#[test]
fn set_override_output_matches_hand_edited_config() {
    let (dir, csv_path) = setup_dir("equivalence");
    let config_1m = write_run_config(&dir, "config_1m.toml", &csv_path, "1_000_000.0");
    let config_hand_50k = write_run_config(&dir, "config_hand_50k.toml", &csv_path, "50000.0");

    let out_set = dir.join("via_set.json");
    let out_hand = dir.join("via_hand_edit.json");
    let out_original = dir.join("original_1m.json");

    let r_original = run_quantbrew(&[
        "run",
        config_1m.to_str().unwrap(),
        "--out",
        out_original.to_str().unwrap(),
    ]);
    assert!(
        r_original.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r_original.stderr)
    );

    let r_set = run_quantbrew(&[
        "run",
        config_1m.to_str().unwrap(),
        "--set",
        "engine.initial_cash=50000",
        "--out",
        out_set.to_str().unwrap(),
    ]);
    assert!(
        r_set.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r_set.stderr)
    );

    let r_hand = run_quantbrew(&[
        "run",
        config_hand_50k.to_str().unwrap(),
        "--out",
        out_hand.to_str().unwrap(),
    ]);
    assert!(
        r_hand.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r_hand.stderr)
    );

    let bytes_set = std::fs::read(&out_set).unwrap();
    let bytes_hand = std::fs::read(&out_hand).unwrap();
    let bytes_original = std::fs::read(&out_original).unwrap();

    assert_eq!(
        bytes_set, bytes_hand,
        "--set engine.initial_cash=50000 的输出应该与手工把配置文件改成 initial_cash=50000.0 \
        后直接跑的输出逐字节相同"
    );
    assert_ne!(
        bytes_set, bytes_original,
        "覆盖之后的输出不应该跟原始 1,000,000 的输出一样（否则说明覆盖根本没生效）"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn set_rejects_nonexistent_path() {
    let (dir, csv_path) = setup_dir("path-not-found");
    let config = write_run_config(&dir, "config.toml", &csv_path, "1_000_000.0");

    let r = run_quantbrew(&[
        "run",
        config.to_str().unwrap(),
        "--set",
        "engine.does_not_exist=1",
    ]);
    assert!(
        !r.status.success(),
        "覆盖一个配置里不存在的点路径应该失败，不应该静默通过"
    );
    let stderr = String::from_utf8_lossy(&r.stderr);
    assert!(
        stderr.contains("does_not_exist"),
        "错误信息应该点出具体是哪个路径不存在: {stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn set_rejects_type_mismatch() {
    let (dir, csv_path) = setup_dir("type-mismatch");
    let config = write_run_config(&dir, "config.toml", &csv_path, "1_000_000.0");

    let r = run_quantbrew(&[
        "run",
        config.to_str().unwrap(),
        "--set",
        "engine.initial_cash=not_a_number",
    ]);
    assert!(
        !r.status.success(),
        "把浮点字段覆盖成一个解析不出数字的字符串应该失败"
    );
    let stderr = String::from_utf8_lossy(&r.stderr);
    assert!(
        stderr.contains("not_a_number"),
        "错误信息应该点出具体是哪个值不合法: {stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// `walkforward` 的 `[walkforward]` 块比 `[strategy]` 更容易踩到 TOML 往返的坑：
/// `grid` 是数组表（`[[walkforward.grid]]`），`toml::Value::Table` 底层按 key 字母序
/// 排（`grid` < `metric`/`test_days`/`train_days`/`warmup_days`），覆盖后重新
/// `toml::to_string` 序列化时，数组表必须被正确挪到"标量字段之后"（TOML 语法要求），
/// 不能因为 map 迭代顺序变了就序列化出不合法 TOML。这里同时覆盖一个顶层标量
/// （`engine.initial_cash`）和一个数组下标叶子（`walkforward.grid.0.lookback`），
/// 覆盖完之后配置必须仍然能正常跑完整个 walk-forward 流程（不是"能解析回 Config
/// 就算过关"，而是端到端产出报告）。
#[test]
fn set_override_works_on_walkforward_config_including_grid_array_index() {
    let dir = tmp_dir("walkforward-set");
    let csv_path = dir.join("AAA_daily.csv");
    let bars =
        qb_testkit::random_walk_bars(200, 17, NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(), 50.0);
    qb_testkit::write_bars_csv(&csv_path, &bars).unwrap();

    let config_path = dir.join("wf_config.toml");
    let content = format!(
        r#"
[data]
files = {{ "AAA" = "{csv}" }}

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
weight = 1.0

[walkforward]
train_days = 126
test_days = 21
warmup_days = 25
metric = "total_return"

[[walkforward.grid]]
kind = "cs_momentum"
lookback = 10
top_k = 1
rebalance_days = 1
weight = 0.9

[[walkforward.grid]]
kind = "cs_momentum"
lookback = 20
top_k = 1
rebalance_days = 1
weight = 0.1
"#,
        csv = csv_path.display(),
    );
    std::fs::write(&config_path, content).unwrap();

    let out_baseline = dir.join("wf_baseline.json");
    let r_baseline = run_quantbrew(&[
        "walkforward",
        config_path.to_str().unwrap(),
        "--out",
        out_baseline.to_str().unwrap(),
    ]);
    assert!(
        r_baseline.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r_baseline.stderr)
    );
    let baseline_json = std::fs::read_to_string(&out_baseline).unwrap();
    assert!(
        !baseline_json.contains("lookback=5"),
        "基线配置里两个候选的 lookback 分别是 10/20，不应该出现 lookback=5"
    );

    let out_overridden = dir.join("wf_overridden.json");
    let r_overridden = run_quantbrew(&[
        "walkforward",
        config_path.to_str().unwrap(),
        "--set",
        "engine.initial_cash=200000",
        "--set",
        "walkforward.grid.0.lookback=5",
        "--out",
        out_overridden.to_str().unwrap(),
    ]);
    assert!(
        r_overridden.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r_overridden.stderr)
    );
    let overridden_json = std::fs::read_to_string(&out_overridden).unwrap();

    assert_ne!(
        baseline_json, overridden_json,
        "覆盖 engine.initial_cash + walkforward.grid.0.lookback 之后，walkforward 报告不应该跟基线一样"
    );
    // `initial_cash` 翻倍会让 OOS 权益曲线的绝对值也跟着变化——不需要解析具体数字，
    // 只要证明报告体里包含跟本金翻倍相符的量级变化即可，这里直接断言 grid 覆盖
    // 生效：数组下标 0 的 lookback 被改成了 5，应该出现在 `param_stability`/
    // `windows[].selected_params_summary` 里（`library::summarize_params` 的输出
    // 格式是 `lookback=5,top_k=...`，等号不是冒号——这两个字段都是纯文本摘要，不是
    // JSON 结构化字段，见 `crates/qb-cli/src/library.rs` 的 `render_field_summary`）。
    assert!(
        overridden_json.contains("lookback=5"),
        "walkforward.grid.0.lookback=5 的覆盖应该体现在报告里（数组下标覆盖生效）: \
        {overridden_json}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// SPEC-M22-增量.md §1："参数指纹必须基于覆盖后的最终配置"。验证方式：
/// `--set strategy.weight=0.5 --library <dir>` 之后，`index.jsonl` 里记录的
/// `params.weight` 必须是覆盖后的 0.5（不是配置文件原文的 0.9），且报告文件名里的
/// 指纹跟"不覆盖时跑出来的指纹"不同——证明指纹确实感知到了覆盖，不是巧合地把原始
/// 文件内容的指纹搬过来。同时验证 `engine.initial_cash` 这类跟策略参数无关的覆盖
/// **不会**改变指纹（M9-增量.md v3 指纹只哈希 `StrategyConfig` 相关字段，`engine`
/// 不在其中），避免误解成"整份配置的指纹"。
#[test]
fn set_override_affects_strategy_fingerprint_but_not_unrelated_fields() {
    let (dir, csv_path) = setup_dir("fingerprint");
    let config = write_run_config(&dir, "config.toml", &csv_path, "1_000_000.0");

    // 每次跑用独立的 `--library` 目录：避免依赖"目录列出顺序"/"文件名排序"去反推
    // 哪份报告对应哪次运行——每个目录里恰好一份报告，直接读，没有歧义。
    let lib_baseline = dir.join("lib_baseline");
    let lib_engine_only = dir.join("lib_engine_only");
    let lib_strategy = dir.join("lib_strategy");

    let r_baseline = run_quantbrew(&[
        "run",
        config.to_str().unwrap(),
        "--library",
        lib_baseline.to_str().unwrap(),
    ]);
    assert!(
        r_baseline.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r_baseline.stderr)
    );

    // 只覆盖 engine（跟策略参数无关）：指纹不应该变。
    let r_engine_only = run_quantbrew(&[
        "run",
        config.to_str().unwrap(),
        "--set",
        "engine.initial_cash=999000",
        "--library",
        lib_engine_only.to_str().unwrap(),
    ]);
    assert!(
        r_engine_only.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r_engine_only.stderr)
    );

    // 覆盖 strategy.weight：指纹应该变。
    let r_strategy = run_quantbrew(&[
        "run",
        config.to_str().unwrap(),
        "--set",
        "strategy.weight=0.5",
        "--library",
        lib_strategy.to_str().unwrap(),
    ]);
    assert!(
        r_strategy.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&r_strategy.stderr)
    );

    // 文件名形如 `{kind}_{fingerprint}_{run_at}.json`（`kind` 本身可能含下划线，如
    // "buy_and_hold"，所以不能简单按 `_` 正数切片）：从右往左切，最后一段是
    // `run_at.json`，倒数第二段才是指纹（`short_fingerprint` 恒定 10 个十六进制字符）。
    let single_report_fingerprint = |lib_dir: &std::path::Path| -> String {
        let reports_dir = lib_dir.join("reports");
        let entries: Vec<_> = std::fs::read_dir(&reports_dir).unwrap().collect();
        assert_eq!(entries.len(), 1, "每个库目录应该恰好有一份报告");
        let name = entries[0].as_ref().unwrap().file_name();
        let name = name.to_string_lossy();
        let stem = name.trim_end_matches(".json");
        stem.rsplit('_')
            .nth(1)
            .expect("文件名应该形如 kind_fingerprint_run_at.json")
            .to_string()
    };

    let fp_baseline = single_report_fingerprint(&lib_baseline);
    let fp_engine_only = single_report_fingerprint(&lib_engine_only);
    let fp_strategy = single_report_fingerprint(&lib_strategy);

    assert_eq!(
        fp_baseline, fp_engine_only,
        "只覆盖 engine.initial_cash（跟策略参数无关）不应该改变策略指纹"
    );
    assert_ne!(
        fp_baseline, fp_strategy,
        "覆盖 strategy.weight 应该改变策略指纹（指纹必须基于覆盖后的最终配置）"
    );

    let index_content = std::fs::read_to_string(lib_strategy.join("index.jsonl")).unwrap();
    let record: serde_json::Value = serde_json::from_str(index_content.trim()).unwrap();
    assert_eq!(
        record["params"]["weight"], 0.5,
        "index.jsonl 里记录的 weight 必须是覆盖后的 0.5，不是配置文件原文的 0.9: \
        {index_content}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn paper_set_is_rejected() {
    let (dir, csv_path) = setup_dir("paper-set");
    // paper 配置比 run 多一段 [paper]，直接手写，不复用 write_run_config。
    let config_path = dir.join("paper_config.toml");
    let ledger_dir = dir.join("ledger");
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
kind = "buy_and_hold"
weight = 0.9

[benchmark]
kind = "buy_and_hold"
weight = 1.0

[paper]
inception_date = "2021-01-05"
ledger_dir = "{ledger}"
"#,
        csv = csv_path.display(),
        ledger = ledger_dir.display(),
    );
    std::fs::write(&config_path, content).unwrap();

    for subcmd in ["init", "step", "status"] {
        let r = run_quantbrew(&[
            "paper",
            subcmd,
            config_path.to_str().unwrap(),
            "--set",
            "engine.initial_cash=1",
        ]);
        assert!(
            !r.status.success(),
            "`quantbrew paper {subcmd} --set ...` 应该被拒绝"
        );
        let stderr = String::from_utf8_lossy(&r.stderr);
        assert!(
            stderr.contains("--set") && (stderr.contains("台账") || stderr.contains("对账")),
            "`paper {subcmd}` 拒绝 --set 时应该说明理由（台账/对账纪律），不是 clap 一句 \
            不带上下文的 unrecognized argument: {stderr}"
        );
    }

    std::fs::remove_dir_all(&dir).ok();
}
