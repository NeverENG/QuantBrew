//! `quantbrew experiment` 黑盒测试（SPEC-M31-增量.md §6）：跟 `tests/walkforward.rs`
//! 同一种方式——起子进程跑编译出来的二进制，不重新实现一遍指纹/注册表/编排逻辑。
//!
//! 每个测试各自在独立的临时目录里跑（`Command::current_dir`，只影响子进程，不影响
//! 测试进程本身/其它并行测试——不用 `std::env::set_current_dir`），所以
//! `experiments/registry.jsonl`（main.rs 恒传 `base_dir = "."`）天然互相隔离，不用
//! 额外传参数控制根目录。
//!
//! 大部分测试用一份很小的合成数据（`qb_testkit`，crypto 规则、无摩擦成本）快速跑
//! `param_scan`；`amihud_gate2_regression_anchor_matches_development_6_21` 一项用
//! 仓库自带的真实 109 标的池复刻 DEVELOPMENT.md §6.21 的人工流程，跑起来比其它测试
//! 慢（debug build 下约 10s），但仍在合理范围内，不标记 `#[ignore]`。

use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::NaiveDate;
use qb_core::Bar;

fn quantbrew_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_quantbrew"))
}

fn close_at(t: usize) -> f64 {
    let t = t as f64;
    if t <= 28.0 {
        100.0 + 40.0 * (t - 7.0) / 21.0
    } else if t <= 132.0 {
        140.0 - 15.0 * (t - 28.0) / 104.0
    } else if t <= 153.0 {
        125.0 - 13.0 * (t - 132.0) / 21.0
    } else {
        112.0 - 12.0 * (t - 153.0) / 21.0
    }
}

fn build_bars() -> Vec<Bar> {
    let start = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    let mut bars = Vec::with_capacity(175);
    let mut prev_close = close_at(0);
    for t in 0..175usize {
        let close = close_at(t);
        let open = if t == 0 { close } else { prev_close };
        let high = open.max(close);
        let low = open.min(close);
        bars.push(Bar {
            date: start + chrono::Days::new(t as u64),
            open,
            high,
            low,
            close,
            volume: 1_000_000.0,
            amount: 1_000_000.0 * close,
            adj_close: close,
        });
        prev_close = close;
    }
    bars
}

/// `kind="param_scan"`（2 组参数，`quantbrew experiment` 要求 param_scan 恰好
/// 2~10 项）；`bootstrap_samples` 取合法下限（`significance::MIN_BOOTSTRAP_SAMPLES`
/// =200）让 bootstrap 检验尽量快。跟 `tests/walkforward.rs` 用的是同一份合成收盘价
/// （分段线性、warmup_days=7 顺延窗口锚点），本文件不关心具体选参结果，只关心
/// `experiment` 这一层的指纹/注册表/判决编排行为，数值不是断言重点。
fn write_param_scan_config(dir: &Path, csv_path: &Path) -> PathBuf {
    let config_path = dir.join("hypothesis.toml");
    let content = format!(
        r#"
kind = "param_scan"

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
warmup_days = 7
metric = "total_return"

[[walkforward.grid]]
kind = "cs_momentum"
lookback = 2
top_k = 1
rebalance_days = 1
weight = 0.9

[[walkforward.grid]]
kind = "cs_momentum"
lookback = 2
top_k = 1
rebalance_days = 1
weight = 0.1

[significance]
bootstrap_samples = 200
bootstrap_seed = 42
"#,
        csv = csv_path.display(),
    );
    std::fs::write(&config_path, content).unwrap();
    config_path
}

fn setup(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "qb-cli-experiment-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("AAA_daily.csv");
    qb_testkit::write_bars_csv(&csv_path, &build_bars()).unwrap();
    let config_path = write_param_scan_config(&dir, &csv_path);
    (dir, config_path)
}

fn run_experiment(cwd: &Path, args: &[&str]) -> std::process::Output {
    Command::new(quantbrew_bin())
        .current_dir(cwd)
        .arg("experiment")
        .args(args)
        .output()
        .expect("failed to run quantbrew experiment")
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn registry_lines(cwd: &Path) -> Vec<serde_json::Value> {
    let path = cwd.join("experiments").join("registry.jsonl");
    let content = std::fs::read_to_string(&path).unwrap_or_default();
    content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

// ---------------------------------------------------------------------------
// 缓存命中不重跑（SPEC §2）
// ---------------------------------------------------------------------------

#[test]
fn second_run_of_same_hypothesis_is_a_cache_hit_and_does_not_append_registry() {
    let (dir, config_path) = setup("cache-hit");
    let out1 = dir.join("v1.json");
    let out2 = dir.join("v2.json");

    let o1 = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out1.to_str().unwrap(),
        ],
    );
    assert!(
        o1.status.success(),
        "{}",
        String::from_utf8_lossy(&o1.stderr)
    );
    let v1 = read_json(&out1);
    assert_eq!(v1["cached"], false);
    assert_eq!(v1["test_index"], 1);
    assert_eq!(registry_lines(&dir).len(), 1, "第一次跑应该追加恰好一行");

    let o2 = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap(),
        ],
    );
    assert!(
        o2.status.success(),
        "{}",
        String::from_utf8_lossy(&o2.stderr)
    );
    let v2 = read_json(&out2);
    assert_eq!(v2["cached"], true, "指纹命中，第二次应该直接返回归档判决");
    assert_eq!(
        v2["test_index"], 1,
        "缓存命中不应该增加检验序号（这不是一次新的真实检验）"
    );
    assert_eq!(
        v1["fingerprint"], v2["fingerprint"],
        "同一份假设+同一份数据，指纹必须相同"
    );
    // 核心数字应该逐字节相同（缓存命中就是原样返回，不是重算一份"应该相等"的新值）。
    assert_eq!(v1["core_metrics"], v2["core_metrics"]);
    assert_eq!(v1["p_raw"], v2["p_raw"]);
    assert_eq!(v1["p_global"], v2["p_global"]);
    assert_eq!(
        registry_lines(&dir).len(),
        1,
        "缓存命中不应该追加新的一行（不重跑）"
    );
}

// ---------------------------------------------------------------------------
// --force-rerun 必须带 --reason，且留痕入账
// ---------------------------------------------------------------------------

#[test]
fn force_rerun_without_reason_is_rejected() {
    let (dir, config_path) = setup("force-no-reason");
    let out1 = dir.join("v1.json");
    let out2 = dir.join("v2.json");

    let o1 = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out1.to_str().unwrap(),
        ],
    );
    assert!(o1.status.success());

    let o2 = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap(),
            "--force-rerun",
        ],
    );
    assert!(
        !o2.status.success(),
        "--force-rerun 不带 --reason 必须被拒绝"
    );
    assert_eq!(
        registry_lines(&dir).len(),
        1,
        "被拒绝的调用不应该产生任何注册表副作用"
    );
}

#[test]
fn force_rerun_with_reason_reruns_and_leaves_a_trace() {
    let (dir, config_path) = setup("force-with-reason");
    let out1 = dir.join("v1.json");
    let out2 = dir.join("v2.json");

    let o1 = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out1.to_str().unwrap(),
        ],
    );
    assert!(o1.status.success());
    assert_eq!(registry_lines(&dir).len(), 1);

    let reason = "单测：验证 --force-rerun 留痕入账";
    let o2 = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap(),
            "--force-rerun",
            "--reason",
            reason,
        ],
    );
    assert!(
        o2.status.success(),
        "{}",
        String::from_utf8_lossy(&o2.stderr)
    );
    let v2 = read_json(&out2);
    assert_eq!(
        v2["cached"], false,
        "--force-rerun 应该真的重跑，不是缓存命中"
    );
    assert_eq!(
        v2["test_index"], 2,
        "强制重跑仍然算一次真实检验，检验序号要往前走，防止用重跑刷显著性"
    );

    let lines = registry_lines(&dir);
    assert_eq!(lines.len(), 2, "强制重跑应该追加一行新记录，不覆盖旧记录");
    assert!(
        lines[0].get("reason").is_none() || lines[0]["reason"].is_null(),
        "第一次正常跑不应该带 reason"
    );
    assert_eq!(
        lines[1]["reason"], reason,
        "强制重跑的理由必须留痕入账，且原样保留"
    );
}

#[test]
fn reason_without_force_rerun_is_rejected() {
    let (dir, config_path) = setup("reason-no-force");
    let out1 = dir.join("v1.json");
    let o1 = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out1.to_str().unwrap(),
            "--reason",
            "没有 --force-rerun 单独给 --reason 应该被拒绝",
        ],
    );
    assert!(!o1.status.success());
}

// ---------------------------------------------------------------------------
// 全史检验数跨不同假设累计（SPEC §3："按全部检验数计，不按提交数"同一精神）
// ---------------------------------------------------------------------------

#[test]
fn test_index_accumulates_across_different_hypotheses_in_the_same_registry() {
    let (dir, config_path) = setup("accumulate");
    let out1 = dir.join("v1.json");
    let o1 = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out1.to_str().unwrap(),
        ],
    );
    assert!(o1.status.success());
    assert_eq!(read_json(&out1)["test_index"], 1);

    // 第二份假设：换网格权重（0.9/0.1 -> 0.7/0.3），语义真的变了，指纹命中会 miss，
    // 走真实重跑——验证"不同指纹在同一账本里 test_index 继续累加"，不是每个指纹
    // 各自维护一套独立计数。
    let config2_path = dir.join("hypothesis2.toml");
    let content2 = std::fs::read_to_string(&config_path)
        .unwrap()
        .replace("weight = 0.9", "weight = 0.7")
        .replace("weight = 0.1", "weight = 0.3");
    std::fs::write(&config2_path, content2).unwrap();

    let out2 = dir.join("v2.json");
    let o2 = run_experiment(
        &dir,
        &[
            config2_path.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap(),
        ],
    );
    assert!(
        o2.status.success(),
        "{}",
        String::from_utf8_lossy(&o2.stderr)
    );
    let v2 = read_json(&out2);
    assert_eq!(
        v2["cached"], false,
        "不同 as_of 应该产生不同的数据集指纹，不会命中缓存"
    );
    assert_ne!(v2["fingerprint"], read_json(&out1)["fingerprint"]);
    assert_eq!(
        v2["test_index"], 2,
        "全史检验数按账本总行数累计，不分指纹各算各的"
    );
    assert_eq!(registry_lines(&dir).len(), 2);
}

// ---------------------------------------------------------------------------
// 确定性双跑：两次全新（各自独立空账本）真实运行必须逐字节相同
// ---------------------------------------------------------------------------

#[test]
fn two_independent_fresh_registry_runs_are_byte_identical() {
    // advisor 提醒的陷阱：不能拿"同一账本连跑两次"来测确定性（第二次会命中缓存，
    // `cached` 字段必然不同，制造假的"不一致"）。这里各自用独立的临时目录/账本，
    // 两次都是货真价实的 cache miss（`cached:false`），比较这两份才是测"同样的
    // 输入，两次真实运行的输出逐字节相同"这条确定性红线。
    // 两次运行必须引用**同一个**数据文件绝对路径（不是各自临时目录下各写一份、
    // 内容相同但路径字符串不同的 CSV）——`data.files` 里的路径本身是假设规格的
    // 一部分，路径字符串不同会（正确地）产生不同指纹，那样比较的就不再是"同样的
    // 输入两次真实运行"，而是引入了一个假的自变量。
    let shared_dir = std::env::temp_dir().join(format!(
        "qb-cli-experiment-test-{}-determinism-shared",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&shared_dir);
    std::fs::create_dir_all(&shared_dir).unwrap();
    let shared_csv = shared_dir.join("AAA_daily.csv");
    qb_testkit::write_bars_csv(&shared_csv, &build_bars()).unwrap();

    let dir_a = std::env::temp_dir().join(format!(
        "qb-cli-experiment-test-{}-determinism-a",
        std::process::id()
    ));
    let dir_b = std::env::temp_dir().join(format!(
        "qb-cli-experiment-test-{}-determinism-b",
        std::process::id()
    ));
    for d in [&dir_a, &dir_b] {
        let _ = std::fs::remove_dir_all(d);
        std::fs::create_dir_all(d).unwrap();
    }
    let config_a = write_param_scan_config(&dir_a, &shared_csv);
    let config_b = write_param_scan_config(&dir_b, &shared_csv);
    assert_eq!(
        std::fs::read_to_string(&config_a).unwrap(),
        std::fs::read_to_string(&config_b).unwrap(),
        "两份配置文本必须逐字节相同（共用同一个数据文件绝对路径）"
    );

    let out_a = dir_a.join("v.json");
    let out_b = dir_b.join("v.json");

    let oa = run_experiment(
        &dir_a,
        &[config_a.to_str().unwrap(), "--out", out_a.to_str().unwrap()],
    );
    assert!(oa.status.success());
    let ob = run_experiment(
        &dir_b,
        &[config_b.to_str().unwrap(), "--out", out_b.to_str().unwrap()],
    );
    assert!(ob.status.success());

    let text_a = std::fs::read_to_string(&out_a).unwrap();
    let text_b = std::fs::read_to_string(&out_b).unwrap();
    assert_eq!(
        text_a, text_b,
        "两次独立的全新运行（各自空账本，都是 cache miss）必须产出逐字节相同的判决 JSON"
    );

    let v_a = read_json(&out_a);
    assert_eq!(v_a["cached"], false);
    assert_eq!(v_a["test_index"], 1);
}

// ---------------------------------------------------------------------------
// 网格形状校验（SPEC §1："网格上限硬编码 <= 10 项"，factor_gate/strategy_gate 恰好 1 项）
// ---------------------------------------------------------------------------

#[test]
fn param_scan_with_only_one_grid_item_is_rejected() {
    let (dir, _) = setup("shape-param-scan-too-small");
    let csv_path = dir.join("AAA_daily.csv");
    let config_path = dir.join("hypothesis.toml");
    let content = format!(
        r#"
kind = "param_scan"

[data]
files = {{ "AAA" = "{csv}" }}

[engine]
initial_cash = 100000.0
rules = "crypto"

[cost]
commission_bps = 0.0
min_commission = 0.0

[benchmark]
kind = "buy_and_hold"
weight = 1.0

[walkforward]
train_days = 126
test_days = 21
warmup_days = 7
metric = "total_return"

[[walkforward.grid]]
kind = "cs_momentum"
lookback = 2
top_k = 1
rebalance_days = 1
weight = 0.9

[significance]
bootstrap_samples = 200
"#,
        csv = csv_path.display(),
    );
    std::fs::write(&config_path, content).unwrap();

    let out = dir.join("v.json");
    let o = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert!(
        !o.status.success(),
        "param_scan 只有 1 项网格应该被拒绝（退化成 strategy_gate 的场景应该显式写 kind）"
    );
}

#[test]
fn strategy_gate_with_two_grid_items_is_rejected() {
    let (dir, config_path) = setup("shape-strategy-gate-too-many");
    // 复用 param_scan 的 2 项网格配置，只改 kind——strategy_gate 要求恰好 1 项。
    let content = std::fs::read_to_string(&config_path)
        .unwrap()
        .replace("kind = \"param_scan\"", "kind = \"strategy_gate\"");
    std::fs::write(&config_path, content).unwrap();

    let out = dir.join("v.json");
    let o = run_experiment(
        &dir,
        &[
            config_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert!(!o.status.success(), "strategy_gate 网格 2 项应该被拒绝");
}

// ---------------------------------------------------------------------------
// 回归锚点：复刻 DEVELOPMENT.md §6.21 amihud 证据关复测定案
// ---------------------------------------------------------------------------

#[test]
fn amihud_gate2_regression_anchor_matches_development_6_21() {
    // 用仓库自带的真实假设规格（109 只扩池、amihud_illiq(20) 纯单因子、510300 单
    // 标的干净基准、17 窗同协议）——不复制一份配置内容，直接指向仓库文件，
    // 跟 `configs/momentum_10.toml` 等既有黄金测试用的思路一致（配置本身也是一份
    // 需要维护的契约产物，不应该在测试代码里再复制一遍）。
    // advisor review：早期版本直接拿 `repo_root` 当 cwd 跑这个测试，结果第一次跑
    // （手工验证）已经把这个指纹写进了仓库根的 `experiments/registry.jsonl`——
    // 之后每次 `cargo test` 再跑这条测试都是指纹命中缓存（`cached:true`），断言的
    // 是"归档判决"，根本没有重新跑一遍 walk-forward。这样 `compute_walkforward_report`
    // 真的坏了也不会被这条测试发现。这里改用一个独立的临时目录当 cwd（自己的
    // 空账本，保证货真价实地重跑），配置里 `data.files` 用的相对路径
    // （`data/ashare/...`）靠 `data/` 目录的符号链接接到仓库真实数据，不复制一份
    // （109 只标的的 CSV 体量不小，符号链接更便宜也更不容易过时）。
    let dir = std::env::temp_dir().join(format!(
        "qb-cli-experiment-test-{}-amihud-anchor",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let config_path = repo_root.join("configs/experiment_amihud_gate2.toml");
    assert!(
        config_path.exists(),
        "回归锚点假设规格应该存在：{}",
        config_path.display()
    );
    std::os::unix::fs::symlink(repo_root.join("data"), dir.join("data"))
        .expect("symlink data/ 失败");

    let out = dir.join("verdict.json");
    // `--as-of` 显式钉死在 §6.21 记录数字对应的那一天：`scripts/daily_update.py`
    // 往数据末尾追加新交易日是正常的日常操作，默认 `as_of`（=数据最新一天）会
    // 随之往后滑动，喂给引擎的窗口跟着变、`p_excess_positive` 等数字不会再逐位
    // 命中 §6.21 记录的历史值——那不是这条回归测试要覆盖的问题（`--as-of` 存在
    // 的目的就是让"回看历史上某一天的判决"可重放，见模块文档"时间戳确定性处理"），
    // 钉死这一天才是把"回归锚点"这个概念用对。
    let o = Command::new(quantbrew_bin())
        .current_dir(&dir)
        .arg("experiment")
        .arg(config_path.to_str().unwrap())
        .arg("--out")
        .arg(out.to_str().unwrap())
        .arg("--as-of")
        .arg("2026-08-21")
        .output()
        .expect("failed to run quantbrew experiment");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));

    let v = read_json(&out);
    assert_eq!(
        v["cached"], false,
        "独立空账本必须是真实重跑，不能是缓存命中——否则下面的数字断言的是归档判决，\
        不是这次真的跑出来的结果"
    );
    assert_eq!(v["test_index"], 1);
    // DEVELOPMENT.md §6.21 记的原始数字（"P(超额>0) 79.8%→81.5%，年化超额
    // +5.89%→+8.84%（OOS 年化 11.19% vs 基准 3.30%，Sharpe 0.54 vs 0.26）"）是在
    // "全市场统一 ±9.9% 涨跌停"的旧规则下跑出来的。109 池里含创业板/科创板标的
    // （300xxx/688xxx，真实规则 ±20%），旧规则会在那些标的涨跌 10%~20% 之间的日子
    // 误判涨跌停拒单；P0 板块感知涨跌停修复（`qb-engine::rules::AShareRules`，见
    // 任务书"板块感知涨跌停"）纠正后，这个池子的策略侧交易机会变多，数字随之下移
    // （策略侧的真实优势变小；基准 510300 是主板 ETF，判定线不变，基准数字逐位不变，
    // 见下面 `bench_sharpe`/`benchmark_annualized_return` 未改的锚点）。这里把锚点
    // 数字更新为修复后的真实重跑结果（不是拍脑袋改容差），逐项核对，容差只吸收
    // 浮点显示误差，不吸收算法性偏差。
    let p = v["core_metrics"]["p_excess_positive"].as_f64().unwrap();
    assert!((p - 0.781).abs() < 1e-9, "P(超额>0) 应为 0.781，实际 {p}");

    let excess = v["core_metrics"]["excess_annualized_paired_daily"]
        .as_f64()
        .unwrap();
    assert!(
        (excess - 0.07614128358809502).abs() < 1e-9,
        "超额年化（配对日线性口径）应为 +7.61%，实际 {excess}"
    );

    let oos_sharpe = v["core_metrics"]["oos_sharpe"].as_f64().unwrap();
    assert!((oos_sharpe - 0.4838860971562457).abs() < 1e-9);
    // 基准（510300，主板 ETF）不受本次板块感知涨跌停修复影响——判定线仍是 9.9%，
    // 这两个基准锚点逐位不变，是"修复只影响创业板/科创板标的、不影响主板/ETF"的
    // 直接证据。
    let bench_sharpe = v["core_metrics"]["benchmark_sharpe"].as_f64().unwrap();
    assert!((bench_sharpe - 0.26391513056346255).abs() < 1e-9);

    // §6.21 裁决口径不变：机器判决应该落在 pass_raw（过当次判据，P(超额>0)>=70%），
    // 不是 pass_global（p_global 远大于 0.10）、也不是 fail——数值随修复更新，判决
    // 等级本身未变。
    let p_raw = v["p_raw"].as_f64().unwrap();
    assert!(
        (p_raw - 0.20739630184907545).abs() < 1e-9,
        "p_raw 应为 0.207，实际 {p_raw}"
    );
    assert_eq!(v["level"], "pass_raw");
}
