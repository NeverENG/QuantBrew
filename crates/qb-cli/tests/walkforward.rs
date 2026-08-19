//! Walk-forward 黄金测试 + 确定性测试（SPEC-M4-增量.md §3 + §5"指标预热期"）。
//!
//! 通过 `env!("CARGO_BIN_EXE_quantbrew")` 实际起子进程跑编译出来的二进制（跟
//! `tests/library.rs` 同一种黑盒测试方式），不重新实现一遍窗口切分/选参逻辑。
//!
//! **策略家族选择的裁量说明**：主黄金测试（`golden_two_window_selection_matches_
//! hand_calculation`）用的是 `cs_momentum`（`rebalance_days=1`，每天都重新广播目标
//! 仓位），不是 `buy_and_hold`——`buy_and_hold` 只在第一次被调用时发一次信号、以后
//! 再也不发，如果直接拿它做"手工推演"的主线程，它唯一的那次信号该不该落进预热期、
//! 该不该被丢弃，会让手算过程绕一大圈。`cs_momentum` 每天重新广播，预热期内的广播
//! 被丢弃、预热期一结束在 `trade_start_date` 当天立刻重新广播，手算过程更直接。
//!
//! 一次性建仓型策略（`buy_and_hold`/`equal_weight_hold`）本身并不被禁止进网格
//! ——SPEC-M4-增量.md §5 残留问题的 coordinator 裁决是"预热只施加给需要历史的
//! 策略"：每个候选（网格候选/基准/对照B）各自按 `validate::required_history` 门控，
//! `required_history()==0` 的候选（`buy_and_hold`/`equal_weight_hold`）直接跳过
//! 预热、用"实盘"切片 + `trade_start_date=None`，不会有信号被吞掉的问题。这一点由
//! 下面单独的 `grid_mixing_one_shot_and_periodic_strategies_both_trade_in_same_
//! window` 测试验证：网格里同时放 `cs_momentum` 和 `buy_and_hold`，断言两者在同一
//! 窗内都产生了真实（非零）交易。
//!
//! ============================== 手算过程 ==============================
//!
//! 参数：initial_cash=100,000.00；rules="crypto"（不取整、无涨跌停，排除这些噪声）；
//! 佣金/印花税/滑点全部为 0（frictionless）。单标的 "AAA"，池内只有它一个，所以
//! `top_k=1` 时它必然入选（无论动量分正负）——`cs_momentum(lookback=2, top_k=1,
//! rebalance_days=1, weight=w)` 在这个单标的场景下退化成"每天都把目标仓位定死在
//! w"，效果上等价于"进场时机被预热期推迟到 trade_start_date 的常仓策略"。
//! train_days=126（SPEC 下界）、test_days=21（SPEC 下界）、metric="total_return"。
//! warmup_days=7（cs_momentum 的 lookback=2，下界=2+5=7，取最小值）。
//! 网格：grid[0]=cs_momentum(weight=0.9)，grid[1]=cs_momentum(weight=0.1)。
//!
//! 窗口锚点因为预热期顺延 7 天（SPEC §5 第 2 条："首窗锚点顺延 warmup_days"）：
//!   窗1：live_train=[7,133)，live_test=[133,154)；预热切片 train_extended=[0,133)。
//!   窗2：live_train=[28,154)，live_test=[154,175)；预热切片 train_extended=[21,154)。
//! 数据总长取 175 天，恰好切出 2 个窗口、无余数（跟 base=i×test_days=0,21 对应）。
//!
//! 收盘价关键点（分段线性，中间点任意，只有下面几个下标的值参与手算——这组数字是
//! M4 修订前那版黄金测试的检查点，整体平移 +7 天，平移量正好是 warmup_days）：
//!   idx7=100.00（窗1 live_train 起点，即 trade_start_date，也是实际建仓参考价）
//!   idx28=140.00（窗2 live_train 起点/trade_start_date）
//!   idx132=125.00（窗1 live_train 终点，25 涨幅 vs idx7）
//!   idx153=112.00（窗2 live_train 终点，跌 20% vs idx28）
//!
//! 每日 open(t)=close(t-1)（除第 0 天外无跳空），T+1 建仓价 = trade_start_date 当天
//! 收盘价，之后 cs_momentum 每天都把目标市值定死在 `equity × weight`，近似
//! "从 trade_start_date 起，以 weight 的仓位持有到窗口结束"：
//!   窗1（idx7→idx132，+25%）：grid0(0.9) 应该比 grid1(0.1) 赚得多 -> 选 grid[0]。
//!   窗2（idx28→idx153，−20%）：grid0(0.9) 亏得比 grid1(0.1) 多（更负）-> 选 grid[1]。
//! 这个方向性结论不依赖"到底怎么复利/怎么每日再平衡"的具体算法细节——仓位越重，
//! 涨的时候赚得越多、跌的时候亏得越多，这是可以直接手工推理出的定性结果，
//! 不需要算到小数点后几位，这正是"手工推演选参结果"这句话字面要求的东西。
//! ======================================================================

use std::path::PathBuf;
use std::process::Command;

use chrono::NaiveDate;
use qb_core::Bar;

fn quantbrew_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_quantbrew"))
}

/// 分段线性收盘价：t=0..174（175 个点），关键点在 t=7/28/132/153（比 M4 修订前的版本
/// 整体平移 +7 = warmup_days）。t<7 的值只是给预热期一个合理的价格序列，不参与任何
/// 断言。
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

fn write_config(dir: &std::path::Path, csv_path: &std::path::Path) -> PathBuf {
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
"#,
        csv = csv_path.display(),
    );
    std::fs::write(&config_path, content).unwrap();
    config_path
}

fn setup(name: &str) -> (std::path::PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "qb-cli-walkforward-test-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("AAA_daily.csv");
    let bars = build_bars();
    qb_testkit::write_bars_csv(&csv_path, &bars).unwrap();
    let config_path = write_config(&dir, &csv_path);
    (dir, config_path)
}

#[test]
fn golden_two_window_selection_matches_hand_calculation() {
    let (dir, config_path) = setup("golden");
    let out_path = dir.join("wf.json");

    let output = Command::new(quantbrew_bin())
        .args([
            "walkforward",
            config_path.to_str().unwrap(),
            "--out",
            out_path.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run quantbrew walkforward");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out_path).unwrap()).unwrap();

    assert_eq!(
        json["num_windows"], 2,
        "warmup_days=7 顺延后应该仍然恰好切出 2 个窗口"
    );
    assert!(json["dropped_trailing_window_note"].is_null());

    let windows = json["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);

    // 窗1：上涨区间，重仓（grid0=0.9）应该赢。
    assert_eq!(windows[0]["window_index"], 1);
    assert_eq!(
        windows[0]["selected_grid_index"], 0,
        "窗1（上涨）应该选更重的仓位 grid[0]=0.9"
    );
    let w1_metric = windows[0]["train_metric_value"].as_f64().unwrap();
    assert!(
        w1_metric > 0.0,
        "窗1训练段是上涨行情，选中项的收益应该是正的，got {w1_metric}"
    );

    // 窗2：下跌区间，轻仓（grid1=0.1）应该赢（亏得少）。
    assert_eq!(windows[1]["window_index"], 2);
    assert_eq!(
        windows[1]["selected_grid_index"], 1,
        "窗2（下跌）应该选更轻的仓位 grid[1]=0.1（亏得少）"
    );

    // train_metric_matrix：两组分数在窗1里 grid0>grid1（都可能为正也可能有别的符号，
    // 但重仓在上涨区间必须严格赚得更多）；窗2里 grid1>grid0（重仓在下跌区间必须
    // 严格亏得更多，即分数更低）。这是不依赖具体复利/再平衡公式的定性结论。
    let matrix = json["train_metric_matrix"].as_array().unwrap();
    let w1g0 = matrix[0][0].as_f64().unwrap();
    let w1g1 = matrix[0][1].as_f64().unwrap();
    assert!(
        w1g0 > w1g1,
        "窗1：重仓(grid0={w1g0}) 应该比轻仓(grid1={w1g1}) 赚得多"
    );

    let w2g0 = matrix[1][0].as_f64().unwrap();
    let w2g1 = matrix[1][1].as_f64().unwrap();
    assert!(
        w2g1 > w2g0,
        "窗2：轻仓(grid1={w2g1}) 应该比重仓(grid0={w2g0}) 亏得少"
    );
    assert!(
        w2g0 < 0.0 && w2g1 < 0.0,
        "窗2是下跌行情，两组都应该是负收益: {w2g0}, {w2g1}"
    );

    // 参数稳定性：两组各选中一次，各占 50%。
    let stability = json["param_stability"].as_array().unwrap();
    assert_eq!(stability[0]["selected_count"], 1);
    assert_eq!(stability[1]["selected_count"], 1);
    assert!((stability[0]["selected_ratio"].as_f64().unwrap() - 0.5).abs() < 1e-9);
    assert!((stability[1]["selected_ratio"].as_f64().unwrap() - 0.5).abs() < 1e-9);

    // 过拟合缺口字段必须存在。
    assert!(json["overfitting_gap_total_return"].is_number());
    assert!(json["control_b_metrics"].is_object());
    assert!(json["benchmark_oos_metrics"].is_object());
    assert_eq!(json["warmup_days"], 7);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn two_runs_produce_byte_identical_json() {
    let (dir, config_path) = setup("determinism");
    let out1 = dir.join("wf1.json");
    let out2 = dir.join("wf2.json");

    for out in [&out1, &out2] {
        let output = Command::new(quantbrew_bin())
            .args([
                "walkforward",
                config_path.to_str().unwrap(),
                "--out",
                out.to_str().unwrap(),
            ])
            .output()
            .expect("failed to run quantbrew walkforward");
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let content1 = std::fs::read_to_string(&out1).unwrap();
    let content2 = std::fs::read_to_string(&out2).unwrap();
    assert_eq!(
        content1, content2,
        "两次运行的 walkforward 报告 JSON 必须逐字节一致"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn invalid_walkforward_config_is_rejected_with_structured_field_name() {
    let (dir, config_path) = setup("invalid-config");
    let content = std::fs::read_to_string(&config_path).unwrap();
    // train_days 改成低于下界(126)的值。
    let bad_content = content.replace("train_days = 126", "train_days = 10");
    std::fs::write(&config_path, bad_content).unwrap();

    let output = Command::new(quantbrew_bin())
        .args(["walkforward", config_path.to_str().unwrap()])
        .output()
        .expect("failed to run quantbrew walkforward");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("walkforward.train_days"),
        "错误信息应含字段名: {stderr}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// 跟 `write_config` 完全一样，只是网格里多加一个 `buy_and_hold` 候选——
/// coordinator 对 §5 残留问题的裁决："网格候选与基准用完全相同的处理，每个候选按
/// `validate::required_history` 逐个门控预热，而不是禁止一次性策略进网格"。这里
/// 验证落地效果：`buy_and_hold`（required_history()==0，不预热）跟 `cs_momentum`
/// （required_history()==lookback>0，正常预热）同时出现在同一份网格里时，两者在
/// 同一个训练窗内都要真实交易——`buy_and_hold` 的那一次信号不能被预热期吞掉。
fn write_config_with_mixed_grid(dir: &std::path::Path, csv_path: &std::path::Path) -> PathBuf {
    let config_path = dir.join("wf_config_mixed.toml");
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

[[walkforward.grid]]
kind = "buy_and_hold"
weight = 0.5
"#,
        csv = csv_path.display(),
    );
    std::fs::write(&config_path, content).unwrap();
    config_path
}

fn setup_mixed(name: &str) -> (std::path::PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "qb-cli-walkforward-test-mixed-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("AAA_daily.csv");
    let bars = build_bars();
    qb_testkit::write_bars_csv(&csv_path, &bars).unwrap();
    let config_path = write_config_with_mixed_grid(&dir, &csv_path);
    (dir, config_path)
}

#[test]
fn grid_mixing_one_shot_and_periodic_strategies_both_trade_in_same_window() {
    let (dir, config_path) = setup_mixed("golden");
    let out_path = dir.join("wf.json");

    let output = Command::new(quantbrew_bin())
        .args([
            "walkforward",
            config_path.to_str().unwrap(),
            "--out",
            out_path.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run quantbrew walkforward");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out_path).unwrap()).unwrap();
    assert_eq!(
        json["num_windows"], 2,
        "3 组候选（含1个一次性策略）不应该影响窗口切分"
    );

    let matrix = json["train_metric_matrix"].as_array().unwrap();
    assert_eq!(matrix[0].as_array().unwrap().len(), 3, "网格现在有 3 项");

    // grid[2]=buy_and_hold(weight=0.5)：如果它唯一的信号被预热期吞掉（从未真实
    // 建仓），它的训练段 total_return 会精确是 0.0（现金全程不动）。窗1训练段是
    // 上涨行情、窗2是下跌行情，真实交易的话必须分别严格为正/为负——不能是 0，也
    // 不能符号搞反。
    let w1_bah = matrix[0][2].as_f64().unwrap();
    let w2_bah = matrix[1][2].as_f64().unwrap();
    assert!(
        w1_bah > 0.0,
        "buy_and_hold 在窗1（上涨）训练段应有正收益（证明真实交易了，不是被预热吞掉的 0），got {w1_bah}"
    );
    assert!(
        w2_bah < 0.0,
        "buy_and_hold 在窗2（下跌）训练段应有负收益（同上），got {w2_bah}"
    );

    // cs_momentum（grid0/grid1）依然正常预热、正常被选中——加入一次性策略候选
    // 不应该破坏原有需要历史的候选的行为。
    assert_eq!(
        json["windows"][0]["selected_grid_index"], 0,
        "窗1（上涨）仍应选最重仓的 cs_momentum(0.9)"
    );
    assert_eq!(
        json["windows"][1]["selected_grid_index"], 1,
        "窗2（下跌）仍应选最轻仓的 cs_momentum(0.1)"
    );
    let w1_g0 = matrix[0][0].as_f64().unwrap();
    let w1_g1 = matrix[0][1].as_f64().unwrap();
    assert!(
        w1_g0 > w1_bah && w1_bah > w1_g1,
        "窗1（上涨）：仓位越重赚越多，cs_momentum(0.9)={w1_g0} > buy_and_hold(0.5)={w1_bah} > cs_momentum(0.1)={w1_g1}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn warmup_days_error_includes_suggested_value() {
    let (dir, config_path) = setup("warmup-suggestion");
    let content = std::fs::read_to_string(&config_path).unwrap();
    // warmup_days 改成明显不够的值（lookback=2 时下界是 2+5=7）。
    let bad_content = content.replace("warmup_days = 7", "warmup_days = 1");
    std::fs::write(&config_path, bad_content).unwrap();

    let output = Command::new(quantbrew_bin())
        .args(["walkforward", config_path.to_str().unwrap()])
        .output()
        .expect("failed to run quantbrew walkforward");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("walkforward.warmup_days"),
        "错误信息应含字段名: {stderr}"
    );
    assert!(stderr.contains('7'), "错误信息应给出建议值 7: {stderr}");

    std::fs::remove_dir_all(&dir).ok();
}
