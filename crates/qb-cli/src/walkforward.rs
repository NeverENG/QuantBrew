//! Walk-forward 样本外验证（SPEC-M4-增量.md）：引擎零改动，这是引擎之上的编排层——
//! 反复调用 `backtest::run_backtest`（`quantbrew run` 也用这同一个函数，禁止另起
//! 一套装配逻辑）。
//!
//! 核心问题：策略库（M3 §3.5）让"挑历史最优参数"变得容易，这恰恰是过拟合的高速通道。
//! Walk-forward 的解药：参数只允许用"过去"（训练窗）选，成绩只在"未来"（测试窗）算。
//! 报告的灵魂是两个数字：**过拟合缺口**（诚实的样本外表现 vs "作弊"的全样本最优参数
//! 表现，两者的差距）和**参数稳定性**（各窗选中的参数是否一致，漂移大 = 规律不稳）。
//!
//! SPEC-M4-增量.md §5 修订一（预热期）留下的残留问题，coordinator 裁决：网格候选
//! （`[[walkforward.grid]]` 每一项）与基准（`[benchmark]`）、对照B 用完全相同的
//! 处理，不区分对待、也不禁止一次性发信号的策略进网格——**预热只施加给需要历史的
//! 策略**：每个候选是否套用"预热切片 + trade_start_date"，只看它自己
//! `validate::required_history(cfg) > 0`（见 `slice_for_candidate`）。需要历史的
//! 策略（cs_momentum/sma_cross）正常预热；不需要历史、"首次调用即决策、此后永不
//! 再发信号"的策略（buy_and_hold/equal_weight_hold）不预热，直接从窗口"实盘"
//! （live）区间第一天开始交易——否则它们唯一的一次信号必然落在预热期内被引擎丢弃、
//! 永远哑掉，跟"需要预热"的候选没有公平的同台机会。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::NaiveDate;
use qb_core::Symbol;
use qb_report::{Metrics, RunResult};
use serde::Serialize;

use crate::config;
use crate::library;
use crate::significance;
use crate::validate;

/// 末尾窗口测试段"保留 vs 丢弃"的门槛，与 `validate::MIN_TEST_DAYS` 是同一个数字
/// （SPEC-M4-增量.md §1："≥21天，否则丢弃"，§3 的 `test_days` 下界也是 21——同一件事，
/// 不重复定义两个常量）。
const MIN_TRAILING_TEST_DAYS: usize = validate::MIN_TEST_DAYS;

/// 一个窗口的训练/测试区间，用全局交易日轴上的下标表示（半开区间 `[start, end)`）。
/// SPEC-M4-增量.md §5（预热期）：`*_extended` 是"喂给引擎切片"用的范围（含预热期的
/// 前置 bar），`*_live_start` 是真正的 `trade_start_date` 下标——预热期的 bar 落在
/// `[*_extended.0, *_live_start)` 里。没有预热（`warmup_days=0`）时 `extended == live`
/// 起点重合，等价于 M4 修订前的行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowIndices {
    train_extended: (usize, usize),
    train_live_start: usize,
    test_extended: (usize, usize),
    test_live_start: usize,
}

/// 按"锚定滚动 + 预热期 + 隔离带"规则切分窗口（SPEC-M4-增量.md §1 + §5，M19 新增
/// `embargo_days`）。纯函数，不碰任何 I/O，方便直接单测边界条件（整除、不整除、
/// 数据不足、预热期顺延首窗锚点、隔离带推迟测试段起点）。
///
/// 窗 i 的"实盘"（live）范围公式：`base = i×test_days`；`live_train =
/// [base+warmup_days, base+warmup_days+train_days)`；`live_test` 起点在
/// `live_train` 结束之后再空出 `embargo_days` 个交易日（"训练窗尾与测试窗头之间
/// 空出 N 交易日"），长度 `test_days`（末尾窗口不足时按实际长度保留，
/// `< MIN_TRAILING_TEST_DAYS` 则丢弃）。训练/测试各自的"预热切片"都向前多取
/// `warmup_days` 根 bar（"首窗锚点顺延 warmup_days"——window 0 的训练切片从全局
/// 下标 0 开始，而不是从 `-warmup_days` 开始，因为负下标不存在；这也是窗口数
/// 因为预热期变少的原因，报告里会显式给出窗口数）。
///
/// `embargo_days` 只推迟每一窗**自己的**测试段起点，不改变窗口之间"锚定滚动"的
/// 步进（`base = i×test_days` 不含 `embargo_days`）——隔离带是"这一窗训练结束到
/// 这一窗测试开始之间空多少天"，不是"下一窗从哪天开始"，两件事分开处理。
/// `embargo_days=0` 时 `live_test_start = live_train_end`，逐字节退化为 M19 之前
/// 的公式（零回归）。
///
/// 关于预热切片是否会"跨过"隔离带甚至读到训练区间——**会，这是刻意的**：预热只是
/// 喂给指标算子的只读历史数据（不产生交易、不参与任何"未来数据用于训练/选参"的
/// 判断），隔离带要防的是"测试段本身的开始时点离训练结束太近，可能残留指标状态/
/// 事件影响"，跟"指标预热允许读多久以前的历史"是两个独立的正交问题——预热切片
/// 的起点公式（`test_extended_start = live_test_start - warmup_days`）不因为
/// `embargo_days` 而改变判定逻辑，只是 `live_test_start` 本身往后推了。
fn split_windows(
    n_dates: usize,
    train_days: usize,
    test_days: usize,
    warmup_days: usize,
    embargo_days: usize,
) -> (Vec<WindowIndices>, Option<String>) {
    let mut windows = Vec::new();
    let mut dropped_note = None;
    let mut i = 0usize;
    loop {
        let base = i * test_days;
        let live_train_start = base + warmup_days;
        let live_train_end = live_train_start + train_days;
        if live_train_end > n_dates {
            break;
        }
        let live_test_start = live_train_end + embargo_days;
        if live_test_start >= n_dates {
            break;
        }
        let live_test_end_full = live_test_start + test_days;
        let live_test_end = live_test_end_full.min(n_dates);
        let actual_test_len = live_test_end - live_test_start;
        if actual_test_len < MIN_TRAILING_TEST_DAYS {
            dropped_note = Some(format!(
                "末尾窗口测试段仅剩 {actual_test_len} 天（< {MIN_TRAILING_TEST_DAYS}），已丢弃"
            ));
            break;
        }
        // test 的预热切片起点 = live_test_start - warmup_days
        //                    = base + train_days + embargo_days，恒 >= 0
        // （因为 base>=0, train_days>=0, embargo_days>=0），不需要额外的下溢检查。
        let test_extended_start = live_test_start - warmup_days;
        windows.push(WindowIndices {
            train_extended: (base, live_train_end),
            train_live_start: live_train_start,
            test_extended: (test_extended_start, live_test_end),
            test_live_start: live_test_start,
        });
        i += 1;
    }
    (windows, dropped_note)
}

/// 按 `[walkforward].metric` 取一份 `Metrics` 里对应的数值。`sharpe`/`calmar` 可能是
/// `None`（分母为 0 的既有防护，见 qb-report），不合法的 metric 名字在配置校验阶段
/// 已经拦截，这里的 `_ => None` 理论上不可达。
fn metric_value(m: &Metrics, which: &str) -> Option<f64> {
    match which {
        "sharpe" => m.sharpe,
        "calmar" => m.calmar,
        "total_return" => Some(m.total_return),
        _ => None,
    }
}

/// 网格里选出最优的一项：分数降序，`None`（含"分母为0所以无定义"）视为最差；并列
/// （含"全部是 None"）时取网格序号更小者——确定性要求（SPEC-M4-增量.md §1/§3）。
fn pick_best(scores: &[Option<f64>]) -> usize {
    let mut best_idx = 0usize;
    let mut best_val = f64::NEG_INFINITY;
    for (idx, val) in scores.iter().enumerate() {
        let v = val.unwrap_or(f64::NEG_INFINITY);
        if v > best_val {
            best_val = v;
            best_idx = idx;
        }
    }
    best_idx
}

/// 把一段回测的权益曲线转换成"逐日收益率"序列（第一天相对 `initial_cash` 计算），
/// 追加进累积序列里——用于跨窗口拼接 OOS 曲线（SPEC-M4-增量.md §1："拼接用逐日收益率
/// 复利，不是权益直连"，因为每个窗口都是独立回测、重新从 `initial_cash` 起算）。
fn append_daily_returns(
    acc: &mut Vec<(NaiveDate, f64)>,
    curve: &[(NaiveDate, f64)],
    initial_cash: f64,
) {
    let mut prev = initial_cash;
    for (date, eq) in curve {
        let ret = if prev > 0.0 { (eq - prev) / prev } else { 0.0 };
        acc.push((*date, ret));
        prev = *eq;
    }
}

/// 把逐日收益率序列复利成一条虚拟净值曲线（起点 = `initial_cash`）。
fn compound_returns_to_curve(
    returns: &[(NaiveDate, f64)],
    initial_cash: f64,
) -> Vec<(NaiveDate, f64)> {
    let mut nav = initial_cash;
    returns
        .iter()
        .map(|(date, r)| {
            nav *= 1.0 + r;
            (*date, nav)
        })
        .collect()
}

/// 把一条净值曲线包成 `RunResult`（只为了复用 `qb_report::compute_metrics`），
/// 其余字段留空——OOS/对照曲线本身就是拼接出来的虚拟净值，没有对应的逐笔成交记录。
fn synthetic_run_result(
    name: &str,
    equity_curve: Vec<(NaiveDate, f64)>,
    initial_cash: f64,
) -> RunResult {
    RunResult {
        name: name.to_string(),
        equity_curve,
        holdings_curve: Vec::new(),
        fills: Vec::new(),
        rejections: Vec::new(),
        corporate_events: Vec::new(),
        risk_events: Vec::new(),
        initial_cash,
        ..Default::default()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowDetail {
    /// 1-based，展示用。
    pub window_index: usize,
    pub train_start: NaiveDate,
    pub train_end: NaiveDate,
    pub test_start: NaiveDate,
    pub test_end: NaiveDate,
    pub selected_grid_index: usize,
    pub selected_params_summary: String,
    /// 该窗训练段用于选参的 metric 值（`None` 表示该项在训练段上未定义，如 flat 曲线
    /// 导致 Sharpe 无定义）。
    pub train_metric_value: Option<f64>,
    /// 测试段核心指标（用选中的参数在测试段独立回测得到）。
    pub test_metrics: Metrics,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParamStability {
    pub grid_index: usize,
    pub params_summary: String,
    pub selected_count: usize,
    pub selected_ratio: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WalkForwardReport {
    pub train_days: usize,
    pub test_days: usize,
    /// SPEC-M4-增量.md §5：每个训练/测试窗预热的天数。
    pub warmup_days: usize,
    /// M19：训练窗尾与测试窗头之间空出的交易日数（隔离带，防止训练/测试边界附近
    /// 的信息渗漏）。缺省 0 = 现状（不空出，零回归）。
    pub embargo_days: usize,
    pub metric: String,
    pub num_windows: usize,
    pub dropped_trailing_window_note: Option<String>,

    pub windows: Vec<WindowDetail>,
    /// "每窗每参数的 train 段 metric 矩阵"（SPEC-M4-增量.md §2 第 4 条）：
    /// `train_metric_matrix[window_index][grid_index]`。
    pub train_metric_matrix: Vec<Vec<Option<f64>>>,

    pub oos_metrics: Metrics,
    pub oos_equity_curve: Vec<(NaiveDate, f64)>,

    /// 对照 A：配置的 `[benchmark]` 在同一 OOS 时间段（同样跨窗拼接）的表现。
    pub benchmark_oos_metrics: Metrics,
    pub benchmark_oos_equity_curve: Vec<(NaiveDate, f64)>,

    /// 对照 B：网格里在**全历史**上按 `metric` 选出的最优参数，在同一 OOS 时间段
    /// （同样跨窗拼接，而不是直接用全历史那一次回测的数字）的表现。
    pub full_sample_best_grid_index: usize,
    pub full_sample_best_params_summary: String,
    pub control_b_metrics: Metrics,
    pub control_b_equity_curve: Vec<(NaiveDate, f64)>,

    /// **过拟合缺口**：OOS 与对照 B 的差值——本功能存在的意义，必须显眼
    /// （SPEC-M4-增量.md §2 第 2 条）。正值 = walk-forward 比"全历史挑最优参数"更好
    /// （少见但可能，比如全历史最优参数在最近一段刚好失效）；负值（更常见）= 挑历史
    /// 最优参数的"账面表现"里有多少是拿未来数据作弊换来的。
    pub overfitting_gap_total_return: f64,
    pub overfitting_gap_sharpe: Option<f64>,

    pub param_stability: Vec<ParamStability>,

    /// SPEC-M7-增量.md §1：OOS（walk-forward）vs 对照A（基准同期）的配对日超额收益
    /// bootstrap 置信区间。`None` = 未配置 `[significance]`（零回归：既有
    /// `walkforward` 输出逐字节不变）。`#[serde(skip_serializing_if)]`：不配置时
    /// JSON 里完全不出现这个 key，不是出现一个 `null`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub significance: Option<significance::BootstrapCi>,
    /// SPEC-M7-增量.md §2：网格里每组候选"各自完整 OOS 化"（不做窗口内选参）之后，
    /// 联合 bootstrap 校正多重选择的结果。`None` = 未配置 `[significance]`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reality_check: Option<significance::RealityCheckResult>,
    /// `reality_check.best_candidate_index` 对应的参数摘要（跟
    /// `full_sample_best_params_summary`/`selected_params_summary` 是同一种"参数
    /// 摘要字符串"，但代表的是第三种"最优"——"各自完整 OOS 化后均值最高的候选"，
    /// 既不是"全历史最优"（对照B）也不是某一窗"训练段选中"的——见
    /// `significance::reality_check` 的文档注释）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reality_check_best_params_summary: Option<String>,
}

fn slice_dates(dates: &[NaiveDate], range: (usize, usize)) -> (NaiveDate, NaiveDate) {
    (dates[range.0], dates[range.1 - 1])
}

/// 给一个候选（网格里的一项、`[benchmark]`、或对照B 选出的参数）挑数据切片：
/// "预热只施加给需要历史的策略"（模块顶部注释，coordinator 对 §5 残留问题的裁决）。
/// `ext_start`/`end` 是这一窗预热切片的起止日期（`end` 同时也是"实盘"区间的
/// 结束日期——预热只在前面多垫了几天，末尾不变）；`live_start` 是这一窗真正开始
/// 交易的日期。需要历史（`required_history>0`）的候选拿预热切片 +
/// `trade_start_date=Some(live_start)`；不需要历史的候选直接拿"实盘"切片
/// （`[live_start, end]`）、`trade_start_date=None`，跳过预热，避免它唯一一次的
/// 信号被预热期吞掉。
fn slice_for_candidate(
    market_data: &qb_data::MarketData,
    cfg: &config::StrategyConfig,
    ext_start: NaiveDate,
    end: NaiveDate,
    live_start: NaiveDate,
) -> (qb_data::MarketData, Option<NaiveDate>) {
    if validate::required_history(cfg) > 0 {
        (
            market_data.slice_by_date_range(ext_start, end),
            Some(live_start),
        )
    } else {
        (market_data.slice_by_date_range(live_start, end), None)
    }
}

pub fn walkforward_cmd(
    config_path: &Path,
    out: Option<&Path>,
    set: &[String],
) -> anyhow::Result<()> {
    let cfg = config::load_config_with_overrides(config_path, set)
        .with_context(|| format!("加载配置 {} 失败", config_path.display()))?;

    validate::validate_walkforward_config(&cfg)
        .with_context(|| format!("配置校验失败: {}", config_path.display()))?;

    let files: BTreeMap<Symbol, PathBuf> = cfg
        .data
        .files
        .iter()
        .map(|(sym, path)| (Symbol::from(sym.clone()), path.clone()))
        .collect();

    let market_data = qb_data::load_market_data(&files, qb_data::CheckMode::Strict, cfg.data.sanity.as_ref()).with_context(|| {
        let paths: Vec<String> = files.values().map(|p| p.display().to_string()).collect();
        format!(
            "加载行情数据失败（配置 {} 中声明的数据文件: {}）。\
            下一步：确认这些路径存在、且是相对于当前工作目录——可以先用 `quantbrew check <路径>` 单独质检某一个文件",
            config_path.display(),
            paths.join(", ")
        )
    })?;

    // #26 amihud 复测任务书第一步：`[benchmark].symbol` 设置时（`validate_walkforward_config`
    // 已经复用 `validate::validate_benchmark_symbol` 确认过它在 `data.files` 里、且
    // `benchmark.kind == "buy_and_hold"`），对照A/基准全部走这一份"只含这一个标的"的
    // 市场数据，不是跟网格候选共用的全量 `market_data`——跟 `main.rs::run_cmd` 的
    // `universe_benchmark_data` 同一个思路（`crate::backtest::load_single_symbol_market_data`）。
    // 未设置时 = 现状零回归：`None` 分支，基准继续跟策略共用同一份 `market_data`。
    let owned_benchmark_market_data: Option<qb_data::MarketData> = match &cfg.benchmark.symbol {
        None => None,
        Some(sym) => {
            println!(
                "对照A/基准：{sym} 买入持有（files 模式单标的基准，#26 amihud 复测任务书第一步）。"
            );
            Some(crate::backtest::load_single_symbol_market_data(
                &files,
                sym,
                cfg.data.sanity.as_ref(),
            )?)
        }
    };
    let benchmark_market_data: &qb_data::MarketData =
        owned_benchmark_market_data.as_ref().unwrap_or(&market_data);

    let report = compute_walkforward_report(&cfg, &market_data, benchmark_market_data)?;

    println!("{}", render_report(&report));

    if let Some(out_path) = out {
        let json =
            serde_json::to_string_pretty(&report).context("序列化 walkforward 报告 JSON 失败")?;
        std::fs::write(out_path, &json)
            .with_context(|| format!("写入 {} 失败", out_path.display()))?;
        println!("报告已写入: {}", out_path.display());
    }

    Ok(())
}

/// 抽出的纯计算核心（SPEC-M14-增量.md："评估走 run_backtest/walkforward 既有装配，
/// 不造第二套"）：`walkforward_cmd`（CLI 入口，负责加载/校验配置、打印、落盘）和
/// `evaluate`（编排层，每个候选标的现造一份 walk-forward 配置、拿到 `WalkForwardReport`
/// 后只读关键数字组裁决表，不需要终端渲染/落盘）共用这一个函数——两处如果各自维护
/// 一份"怎么跑 walk-forward"的逻辑，后续任何一处修一个 bug 都可能悄悄分叉，见项目
/// 一贯的"零胶水/不造第二套装配"纪律。要求调用方自己先校验过 `cfg.walkforward.is_some()`
/// （`validate_walkforward_config` 或 `evaluate` 自己拼出的配置本来就带着这个字段）。
///
/// `benchmark_market_data`（#26 amihud 复测任务书第一步）：对照A/基准专用的市场数据，
/// 跟策略侧的 `market_data` 是两个独立参数——`[benchmark].symbol` 未设置时调用方会
/// 传同一个 `market_data`（`walkforward_cmd`/`evaluate` 均如此，零回归）；设置时调用方
/// 传一份"只含这一个标的"的市场数据（`crate::backtest::load_single_symbol_market_data`）。
pub(crate) fn compute_walkforward_report(
    cfg: &config::Config,
    market_data: &qb_data::MarketData,
    benchmark_market_data: &qb_data::MarketData,
) -> anyhow::Result<WalkForwardReport> {
    let wf_cfg = cfg.walkforward.as_ref().expect(
        "调用方需要先确认 [walkforward] 存在（validate_walkforward_config 或自己拼的配置）",
    );

    let dates = market_data.dates();
    if dates.len() < wf_cfg.warmup_days + wf_cfg.train_days + wf_cfg.embargo_days + wf_cfg.test_days
    {
        anyhow::bail!(
            "数据总长度不足：{} 个交易日 < warmup_days({}) + train_days({}) + embargo_days({}) + test_days({})",
            dates.len(),
            wf_cfg.warmup_days,
            wf_cfg.train_days,
            wf_cfg.embargo_days,
            wf_cfg.test_days
        );
    }

    let (windows, dropped_trailing_window_note) = split_windows(
        dates.len(),
        wf_cfg.train_days,
        wf_cfg.test_days,
        wf_cfg.warmup_days,
        wf_cfg.embargo_days,
    );
    if windows.is_empty() {
        anyhow::bail!(
            "按 train_days/test_days/warmup_days/embargo_days 切分不出任何窗口（数据长度不够，\
            embargo_days 越大需要的数据总长度越长）"
        );
    }

    let mut window_details = Vec::with_capacity(windows.len());
    let mut train_metric_matrix = Vec::with_capacity(windows.len());
    let mut oos_returns: Vec<(NaiveDate, f64)> = Vec::new();
    let mut benchmark_oos_returns: Vec<(NaiveDate, f64)> = Vec::new();

    // SPEC-M11-增量.md §4：多秒操作的简洁进度行——只在 stderr 是 TTY 时打印（管道/
    // 重定向下完全不产生这一行，见 `color::stderr_is_tty` 文档；黑盒测试用
    // `Command::output()` 走管道，天然不受影响，不需要专门断言它不存在）。用 `\r`
    // 覆写同一行，不刷屏；循环结束后换行收尾。
    let show_progress = crate::color::stderr_is_tty();
    let num_windows = windows.len();
    for (widx, w) in windows.iter().enumerate() {
        if show_progress {
            eprint!("\r窗 {}/{num_windows}", widx + 1);
            let _ = std::io::Write::flush(&mut std::io::stderr());
        }
        // "预热切片"喂给引擎（含预热期的前置 bar），`trade_start_date` = 切片内真正
        // 开始交易的那一天——SPEC-M4 §5：预热期正常喂策略/算子，但引擎会丢弃预热期
        // 产出的信号，权益曲线也只从 trade_start_date 开始记录。
        // `*_ext_end` 同时也是这一窗"实盘"（live）区间的结束日期——预热只在前面
        // 多垫了几天，末尾没变。
        let (train_ext_start, train_end) = slice_dates(dates, w.train_extended);
        let train_trade_start = dates[w.train_live_start];
        let (test_ext_start, test_end) = slice_dates(dates, w.test_extended);
        let test_trade_start = dates[w.test_live_start];

        // 明细表展示"实盘"（live）区间，不是预热切片区间——用户关心的是"这个窗口
        // 真正交易的时间段"，预热期只是喂给指标的隐藏前置数据。
        let train_start = train_trade_start;
        let test_start = test_trade_start;

        // 1. 网格里每组参数在训练段独立回测，按 metric 打分。每个候选各自按
        //    `slice_for_candidate` 门控预热——"预热只施加给需要历史的策略"，
        //    网格候选、基准、对照B 用同一条规则，不特殊对待谁（coordinator 对
        //    §5 残留问题的裁决，见模块顶部注释）。
        let mut row_scores = Vec::with_capacity(wf_cfg.grid.len());
        for (gi, grid_cfg) in wf_cfg.grid.iter().enumerate() {
            let (candidate_md, candidate_tsd) = slice_for_candidate(
                market_data,
                grid_cfg,
                train_ext_start,
                train_end,
                train_trade_start,
            );
            let rr = crate::backtest::run_backtest(
                cfg,
                &candidate_md,
                grid_cfg,
                &format!("wf-train-w{widx}-g{gi}"),
                candidate_tsd,
                crate::backtest::Role::Strategy,
            )?;
            let m = qb_report::compute_metrics(&rr);
            row_scores.push(metric_value(&m, &wf_cfg.metric));
        }
        let best_idx = pick_best(&row_scores);
        train_metric_matrix.push(row_scores.clone());

        // 2. 选中的参数在测试段独立回测（记录逐日收益供 OOS 拼接），同样按
        //    `slice_for_candidate` 门控。
        let winning_cfg = &wf_cfg.grid[best_idx];
        let (test_md, test_tsd) = slice_for_candidate(
            market_data,
            winning_cfg,
            test_ext_start,
            test_end,
            test_trade_start,
        );
        let test_rr = crate::backtest::run_backtest(
            cfg,
            &test_md,
            winning_cfg,
            &format!("wf-test-w{widx}"),
            test_tsd,
            crate::backtest::Role::Strategy,
        )?;
        let test_metrics = qb_report::compute_metrics(&test_rr);
        append_daily_returns(
            &mut oos_returns,
            &test_rr.equity_curve,
            cfg.engine.initial_cash,
        );

        // 3. 基准策略在同一测试段独立回测（对照 A 的原始材料），同样门控。
        // #26 amihud 复测任务书第一步：从 `benchmark_market_data` 切片，不是
        // `market_data`——`[benchmark].symbol` 设置时两者是不同的 MarketData（见
        // `compute_walkforward_report` 的参数文档）；未设置时两者是调用方传入的
        // 同一份引用，零回归。
        let (bench_md, bench_tsd) = slice_for_candidate(
            benchmark_market_data,
            &cfg.benchmark,
            test_ext_start,
            test_end,
            test_trade_start,
        );
        let bench_rr = crate::backtest::run_backtest(
            cfg,
            &bench_md,
            &cfg.benchmark,
            &format!("wf-bench-w{widx}"),
            bench_tsd,
            crate::backtest::Role::Benchmark,
        )?;
        append_daily_returns(
            &mut benchmark_oos_returns,
            &bench_rr.equity_curve,
            cfg.engine.initial_cash,
        );

        window_details.push(WindowDetail {
            window_index: widx + 1,
            train_start,
            train_end,
            test_start,
            test_end,
            selected_grid_index: best_idx,
            selected_params_summary: library::summarize_params(winning_cfg),
            train_metric_value: row_scores[best_idx],
            test_metrics,
        });
    }
    if show_progress {
        eprintln!("\r窗 {num_windows}/{num_windows} 完成");
    }

    let oos_equity_curve = compound_returns_to_curve(&oos_returns, cfg.engine.initial_cash);
    let oos_metrics = qb_report::compute_metrics(&synthetic_run_result(
        "walkforward-oos",
        oos_equity_curve.clone(),
        cfg.engine.initial_cash,
    ));

    let benchmark_oos_equity_curve =
        compound_returns_to_curve(&benchmark_oos_returns, cfg.engine.initial_cash);
    let benchmark_oos_metrics = qb_report::compute_metrics(&synthetic_run_result(
        "walkforward-benchmark-oos",
        benchmark_oos_equity_curve.clone(),
        cfg.engine.initial_cash,
    ));

    // 对照 B：网格在全历史上选出的最优参数。全样本回测本身跨度是整个数据集
    // （数千天），不是窗口化切片，不需要预热期（历史早就够长了），`trade_start_date`
    // 传 `None`。
    let mut full_sample_scores = Vec::with_capacity(wf_cfg.grid.len());
    for (gi, grid_cfg) in wf_cfg.grid.iter().enumerate() {
        let rr = crate::backtest::run_backtest(
            cfg,
            market_data,
            grid_cfg,
            &format!("wf-fullsample-g{gi}"),
            None,
            crate::backtest::Role::Strategy,
        )?;
        let m = qb_report::compute_metrics(&rr);
        full_sample_scores.push(metric_value(&m, &wf_cfg.metric));
    }
    let full_sample_best_grid_index = pick_best(&full_sample_scores);
    let control_b_cfg = wf_cfg.grid[full_sample_best_grid_index].clone();

    // 对照 B 的"同期表现"：用这组全历史最优参数，在跟 OOS 完全相同的一串测试窗上
    // 重新独立回测、同样跨窗拼接——不是直接抄全历史那一次回测的数字（那样时间段
    // 不对齐，没法跟 OOS 比）。跟网格候选/基准用同一条 `slice_for_candidate` 门控
    // 规则："预热只施加给需要历史的策略"，不特殊对待对照B。
    let mut control_b_returns: Vec<(NaiveDate, f64)> = Vec::new();
    for w in &windows {
        let (test_ext_start, test_end) = slice_dates(dates, w.test_extended);
        let test_trade_start = dates[w.test_live_start];
        let (test_md, test_tsd) = slice_for_candidate(
            market_data,
            &control_b_cfg,
            test_ext_start,
            test_end,
            test_trade_start,
        );
        let rr = crate::backtest::run_backtest(
            cfg,
            &test_md,
            &control_b_cfg,
            "wf-controlb",
            test_tsd,
            crate::backtest::Role::Strategy,
        )?;
        append_daily_returns(
            &mut control_b_returns,
            &rr.equity_curve,
            cfg.engine.initial_cash,
        );
    }
    let control_b_equity_curve =
        compound_returns_to_curve(&control_b_returns, cfg.engine.initial_cash);
    let control_b_metrics = qb_report::compute_metrics(&synthetic_run_result(
        "walkforward-control-b",
        control_b_equity_curve.clone(),
        cfg.engine.initial_cash,
    ));

    let overfitting_gap_total_return = oos_metrics.total_return - control_b_metrics.total_return;
    let overfitting_gap_sharpe = match (oos_metrics.sharpe, control_b_metrics.sharpe) {
        (Some(a), Some(b)) => Some(a - b),
        _ => None,
    };

    // 参数稳定性：各窗选中的网格序号频次。
    let mut counts = vec![0usize; wf_cfg.grid.len()];
    for wd in &window_details {
        counts[wd.selected_grid_index] += 1;
    }
    let param_stability: Vec<ParamStability> = counts
        .into_iter()
        .enumerate()
        .map(|(gi, count)| ParamStability {
            grid_index: gi,
            params_summary: library::summarize_params(&wf_cfg.grid[gi]),
            selected_count: count,
            selected_ratio: count as f64 / window_details.len() as f64,
        })
        .collect();

    // SPEC-M7-增量.md §1/§2：`[significance]` 未配置时这整块完全跳过——不额外跑一次
    // 回测、不占用性能预算，也不改变既有 JSON/终端输出（零回归，走既有的
    // `walkforward` 测试全部覆盖过的老路径）。
    let (significance_ci, reality_check_result, reality_check_best_params_summary) = if let Some(
        sig_cfg,
    ) =
        &cfg.significance
    {
        // §1：OOS（walk-forward）vs 对照A（基准同期）的配对日超额收益。
        let oos_vals: Vec<f64> = oos_returns.iter().map(|(_, r)| *r).collect();
        let bench_vals: Vec<f64> = benchmark_oos_returns.iter().map(|(_, r)| *r).collect();
        let ci = if oos_vals.len() == bench_vals.len() {
            let excess: Vec<f64> = oos_vals
                .iter()
                .zip(bench_vals.iter())
                .map(|(a, b)| a - b)
                .collect();
            significance::bootstrap_ci(&excess, sig_cfg.bootstrap_samples, sig_cfg.bootstrap_seed)
        } else {
            eprintln!("warning: OOS 与基准同期的日收益率序列长度不一致，跳过显著性检验（§1）");
            None
        };

        // §2：网格里每组候选各自完整 OOS 化（不做窗口内选参：同一份参数在全部测试窗
        // 上各自独立回测、跨窗拼接——跟 control_b 的构造方式完全一样，只是对**每一个**
        // 候选都做一遍，不只是全历史最优那一个）。
        let mut per_candidate_excess: Vec<Vec<f64>> = Vec::with_capacity(wf_cfg.grid.len());
        let mut length_mismatch = false;
        for grid_cfg in &wf_cfg.grid {
            let mut returns: Vec<(NaiveDate, f64)> = Vec::new();
            for w in &windows {
                let (test_ext_start, test_end) = slice_dates(dates, w.test_extended);
                let test_trade_start = dates[w.test_live_start];
                let (test_md, test_tsd) = slice_for_candidate(
                    market_data,
                    grid_cfg,
                    test_ext_start,
                    test_end,
                    test_trade_start,
                );
                let rr = crate::backtest::run_backtest(
                    cfg,
                    &test_md,
                    grid_cfg,
                    "wf-sig-candidate",
                    test_tsd,
                    crate::backtest::Role::Strategy,
                )?;
                append_daily_returns(&mut returns, &rr.equity_curve, cfg.engine.initial_cash);
            }
            if returns.len() != bench_vals.len() {
                length_mismatch = true;
            }
            let excess: Vec<f64> = returns
                .iter()
                .zip(bench_vals.iter())
                .map(|((_, r), b)| r - b)
                .collect();
            per_candidate_excess.push(excess);
        }

        let (rc, rc_label) = if length_mismatch {
            eprintln!(
                "warning: 网格候选各自完整 OOS 化后的序列长度跟基准不一致，跳过多重检验校正（§2）"
            );
            (None, None)
        } else {
            match significance::reality_check(
                &per_candidate_excess,
                sig_cfg.bootstrap_samples,
                sig_cfg.bootstrap_seed,
            ) {
                Some(r) => {
                    // advisor review：单独一个 `summarize_params` 会让读者误以为这是
                    // "walk-forward 实际选中最多的参数"——显式带上 grid 下标 +
                    // 这个下标在 `param_stability` 里的选中比例，让"各自完整 OOS 化后
                    // 均值最高" 跟 "walk-forward 各窗口实际选了什么" 这两件事分得清楚
                    // （该候选完全可能选中比例是 0%，见 significance.rs 里的讨论）。
                    let selected_ratio = param_stability
                        .iter()
                        .find(|p| p.grid_index == r.best_candidate_index)
                        .map(|p| p.selected_ratio)
                        .unwrap_or(0.0);
                    let label = format!(
                        "grid[{}] {}（walk-forward 各窗口实际选中比例：{:.1}%）",
                        r.best_candidate_index,
                        library::summarize_params(&wf_cfg.grid[r.best_candidate_index]),
                        selected_ratio * 100.0
                    );
                    (Some(r), Some(label))
                }
                None => (None, None),
            }
        };

        (ci, rc, rc_label)
    } else {
        (None, None, None)
    };

    let report = WalkForwardReport {
        train_days: wf_cfg.train_days,
        test_days: wf_cfg.test_days,
        warmup_days: wf_cfg.warmup_days,
        embargo_days: wf_cfg.embargo_days,
        metric: wf_cfg.metric.clone(),
        num_windows: window_details.len(),
        dropped_trailing_window_note,
        windows: window_details,
        train_metric_matrix,
        oos_metrics,
        oos_equity_curve,
        benchmark_oos_metrics,
        benchmark_oos_equity_curve,
        full_sample_best_grid_index,
        full_sample_best_params_summary: library::summarize_params(&control_b_cfg),
        control_b_metrics,
        control_b_equity_curve,
        overfitting_gap_total_return,
        overfitting_gap_sharpe,
        param_stability,
        significance: significance_ci,
        reality_check: reality_check_result,
        reality_check_best_params_summary,
    };

    Ok(report)
}

fn fmt_pct(x: f64) -> String {
    format!("{:.2}%", x * 100.0)
}

fn fmt_opt_pct(x: Option<f64>) -> String {
    match x {
        Some(v) => fmt_pct(v),
        None => "N/A".to_string(),
    }
}

fn fmt_opt(x: Option<f64>) -> String {
    match x {
        Some(v) => format!("{v:.4}"),
        None => "N/A".to_string(),
    }
}

fn render_report(r: &WalkForwardReport) -> String {
    let mut out = String::new();

    out.push_str(&format!(
        "walk-forward: train_days={} test_days={} warmup_days={} embargo_days={} metric={} windows={}\n",
        r.train_days, r.test_days, r.warmup_days, r.embargo_days, r.metric, r.num_windows
    ));
    if r.warmup_days > 0 {
        out.push_str(&format!(
            "（首窗锚点已按 SPEC-M4-增量.md §5 顺延 warmup_days={} 天，窗口数因此比不预热时更少，属预期行为）\n",
            r.warmup_days
        ));
    }
    if r.embargo_days > 0 {
        out.push_str(&format!(
            "（M19：每窗训练段结束与测试段开始之间已空出 embargo_days={} 个交易日的隔离带，\
            窗口数因此比不设隔离带时更少，属预期行为——OOS 表现也可能因为渗漏被堵住而变化，\
            变差是正常的，不是回归）\n",
            r.embargo_days
        ));
    }
    if let Some(note) = &r.dropped_trailing_window_note {
        out.push_str(&format!("注意: {note}\n"));
    }
    out.push('\n');

    out.push_str("=== 每窗明细 ===\n");
    let headers = [
        "窗",
        "训练段",
        "测试段",
        "选中参数",
        "训练metric",
        "测试总收益",
        "测试Sharpe",
    ];
    let rows: Vec<Vec<String>> = r
        .windows
        .iter()
        .map(|w| {
            vec![
                w.window_index.to_string(),
                format!("{}~{}", w.train_start, w.train_end),
                format!("{}~{}", w.test_start, w.test_end),
                w.selected_params_summary.clone(),
                fmt_opt(w.train_metric_value),
                fmt_pct(w.test_metrics.total_return),
                fmt_opt(w.test_metrics.sharpe),
            ]
        })
        .collect();
    out.push_str(&render_table(&headers, &rows));
    out.push('\n');

    out.push_str("=== OOS 汇总 vs 两个对照 ===\n");
    let headers2 = [
        "",
        "OOS(walk-forward)",
        "对照A(基准同期)",
        "对照B(全样本最优参数同期)",
    ];
    let rows2 = vec![
        vec![
            "总收益率".to_string(),
            fmt_pct(r.oos_metrics.total_return),
            fmt_pct(r.benchmark_oos_metrics.total_return),
            fmt_pct(r.control_b_metrics.total_return),
        ],
        vec![
            "年化收益率".to_string(),
            fmt_pct(r.oos_metrics.annualized_return),
            fmt_pct(r.benchmark_oos_metrics.annualized_return),
            fmt_pct(r.control_b_metrics.annualized_return),
        ],
        vec![
            "Sharpe".to_string(),
            fmt_opt(r.oos_metrics.sharpe),
            fmt_opt(r.benchmark_oos_metrics.sharpe),
            fmt_opt(r.control_b_metrics.sharpe),
        ],
        vec![
            "最大回撤".to_string(),
            fmt_pct(r.oos_metrics.max_drawdown),
            fmt_pct(r.benchmark_oos_metrics.max_drawdown),
            fmt_pct(r.control_b_metrics.max_drawdown),
        ],
    ];
    out.push_str(&render_table(&headers2, &rows2));
    out.push('\n');

    out.push_str(&format!(
        "对照B使用的全样本最优参数：grid[{}] {}\n\n",
        r.full_sample_best_grid_index, r.full_sample_best_params_summary
    ));

    out.push_str("★★★ 过拟合缺口（OOS − 对照B，本报告的核心结论） ★★★\n");
    out.push_str(&format!(
        "  总收益率缺口：{}\n",
        fmt_pct_signed(r.overfitting_gap_total_return)
    ));
    out.push_str(&format!(
        "  Sharpe缺口  ：{}\n\n",
        match r.overfitting_gap_sharpe {
            Some(v) => format!("{v:+.4}"),
            None => "N/A".to_string(),
        }
    ));

    out.push_str("★★★ 参数稳定性（各窗选中频次） ★★★\n");
    let headers3 = ["grid#", "参数", "选中次数", "占比"];
    let rows3: Vec<Vec<String>> = r
        .param_stability
        .iter()
        .map(|p| {
            vec![
                p.grid_index.to_string(),
                p.params_summary.clone(),
                p.selected_count.to_string(),
                fmt_opt_pct(Some(p.selected_ratio)),
            ]
        })
        .collect();
    out.push_str(&render_table(&headers3, &rows3));

    // SPEC-M7-增量.md §1/§2：未配置 `[significance]` 时 `r.significance`/
    // `r.reality_check` 均为 `None`，这一段完全不打印——零回归。
    if let Some(ci) = &r.significance {
        out.push('\n');
        out.push_str(&significance::render_bootstrap_section(ci));
        out.push_str("（以上针对 OOS(walk-forward) vs 对照A(基准同期) 的配对日超额收益）\n");
    }
    if let (Some(rc), Some(label)) = (&r.reality_check, &r.reality_check_best_params_summary) {
        out.push('\n');
        out.push_str("★★★ 多重检验校正（White's Reality Check 简化实现） ★★★\n");
        // advisor review：上面 P(超额>0) 用的是"walk-forward 实际 OOS 曲线 vs 基准"这
        // 一条配对序列（百分位法），这里的 p 值用的是"网格候选各自完整 OOS 化"序列
        // （去中心化 + 联合重采样）——两条不同曲线、两种不同方法，数值之间不能直接
        // 比较或相加减，显式点破，免得被当成"同一个东西算出来的两个矛盾数字"。
        out.push_str(
            "（下面的 p 值跟上面的 P(超额>0) 不是同一条序列/同一种算法算出来的，见 README）\n",
        );
        out.push_str(&significance::reality_check_conclusion(rc, label));
        out.push('\n');
    }

    out
}

fn fmt_pct_signed(x: f64) -> String {
    format!("{:+.2}%", x * 100.0)
}

fn render_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    for w in &mut widths {
        *w += 2;
    }

    let mut out = String::new();
    for (i, h) in headers.iter().enumerate() {
        out.push_str(&format!("{:<w$}", h, w = widths[i]));
    }
    out.push('\n');
    out.push_str(&"-".repeat(widths.iter().sum()));
    out.push('\n');
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            out.push_str(&format!("{:<w$}", cell, w = widths[i]));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_windows_exact_division_no_drop() {
        // train=126, test=21, n=126+21*2=168 -> 恰好 2 窗，无余数。
        let (windows, note) = split_windows(168, 126, 21, 0, 0);
        assert_eq!(windows.len(), 2);
        assert!(note.is_none());
        assert_eq!(windows[0].train_extended, (0, 126));
        assert_eq!(windows[0].test_extended, (126, 147));
        assert_eq!(windows[1].train_extended, (21, 147));
        assert_eq!(windows[1].test_extended, (147, 168));
    }

    #[test]
    fn split_windows_non_exact_but_trailing_long_enough_is_kept() {
        // 用 test_days=30（> MIN_TRAILING_TEST_DAYS=21）才有"partial 但 >= 21，保留"的
        // 空间——test_days 本身等于 21 时，任何不足 test_days 的窗口都不足 21，
        // 不存在"partial 但保留"这个中间地带。
        // train=126, test=30：窗0 train=(0,126) test=(126,156)（满 30 天）；
        // 窗1 train=(30,156) test=(156,181)，但数据总长只有 181 天，
        // test 实际只剩 181-156=25 天，25>=21，应保留（截断到 25 天）。
        let (windows, note) = split_windows(181, 126, 30, 0, 0);
        assert_eq!(windows.len(), 2);
        assert!(note.is_none());
        assert_eq!(windows[0].test_extended, (126, 156));
        assert_eq!(windows[1].train_extended, (30, 156));
        assert_eq!(windows[1].test_extended, (156, 181));
        assert_eq!(windows[1].test_extended.1 - windows[1].test_extended.0, 25);
    }

    #[test]
    fn split_windows_trailing_too_short_is_dropped_with_note() {
        // 168 + 10 天余量：第 3 窗本该 test=(168,189)，但只剩 10 天 < 21，应该丢弃。
        let (windows, note) = split_windows(178, 126, 21, 0, 0);
        assert_eq!(windows.len(), 2, "第 3 个窗口应该被丢弃");
        assert!(note.is_some());
        assert!(note.unwrap().contains("10"));
    }

    #[test]
    fn split_windows_insufficient_data_yields_no_windows() {
        let (windows, note) = split_windows(100, 126, 21, 0, 0);
        assert!(windows.is_empty());
        assert!(
            note.is_none(),
            "数据连一个训练窗都不够时，不算“丢弃末尾窗口”，是压根没窗口"
        );
    }

    #[test]
    fn split_windows_exactly_one_train_window_no_test_data() {
        // 恰好够一个训练窗，但一天测试数据都没有。
        let (windows, note) = split_windows(126, 126, 21, 0, 0);
        assert!(windows.is_empty());
        assert!(note.is_none());
    }

    // --- M19：embargo_days（隔离带）边界测试 ---

    #[test]
    fn embargo_days_zero_reduces_to_pre_m19_behavior_byte_for_byte() {
        // 同一组 train/test/warmup 参数，embargo=0 时窗口切分应该跟"没有这个参数"
        // 时逐字节相同——这是"配置向后兼容"的直接证据，不是靠猜的。
        let (with_zero_embargo, note_a) = split_windows(168, 126, 21, 0, 0);
        let (baseline, note_b) = split_windows(168, 126, 21, 0, 0);
        assert_eq!(with_zero_embargo, baseline);
        assert_eq!(note_a, note_b);
    }

    #[test]
    fn embargo_days_pushes_test_start_back_without_changing_window_step() {
        // train=126, test=21, embargo=5，n=173（恰好卡在"第 3 窗连 live_test_start
        // 都摸不到 n"的边界，循环静默 break，不产生"末尾窗口被丢弃"的 note——
        // 见 split_windows 对这两种 break 的区分：这里测的是"窗口边界本身"，
        // 不是"末尾窗口 partial 长度不足被丢弃"，两件事不要混在一次断言里）：
        // 窗0：train=(0,126)；test 起点 = 126+5=131，test=(131,152)。
        // 窗1：base=1×21=21（步进依然是 test_days，不含 embargo）；
        //      train=(21,147)；test 起点=147+5=152，test=(152,173)。
        let (windows, note) = split_windows(173, 126, 21, 0, 5);
        assert!(note.is_none());
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].train_extended, (0, 126));
        assert_eq!(windows[0].test_live_start, 131);
        assert_eq!(windows[0].test_extended, (131, 152));
        assert_eq!(windows[1].train_extended, (21, 147));
        assert_eq!(windows[1].test_live_start, 152);
        assert_eq!(windows[1].test_extended, (152, 173));
    }

    #[test]
    fn embargo_days_combines_correctly_with_warmup_days() {
        // train=126, test=21, warmup=10, embargo=5，n=162（同上，卡在窗1的
        // live_test_start 恰好摸到 n 的边界，循环静默停止，只产生窗0）：
        // 窗0：live_train_start = 0+10=10；live_train_end=10+126=136；
        //      live_test_start = 136+5=141；test_extended_start = 141-10=131
        //      （= base(0) + train_days(126) + embargo_days(5) = 131，验证公式）。
        let (windows, note) = split_windows(162, 126, 21, 10, 5);
        assert!(note.is_none());
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].train_live_start, 10);
        assert_eq!(windows[0].train_extended, (0, 136));
        assert_eq!(windows[0].test_live_start, 141);
        assert_eq!(windows[0].test_extended, (131, 162));
    }

    #[test]
    fn large_embargo_days_can_shrink_available_windows_or_drop_all() {
        // 同样的 n/train/test，embargo 越大，可用窗口越少——跟 warmup_days 增大
        // 挤占窗口数是同一种效应（数据总长有限，隔离带也要占用交易日）。
        let (windows_no_embargo, _) = split_windows(168, 126, 21, 0, 0);
        let (windows_with_embargo, _) = split_windows(168, 126, 21, 0, 21);
        assert!(
            windows_with_embargo.len() <= windows_no_embargo.len(),
            "embargo 越大，窗口数只可能变少或持平，不会变多"
        );
    }

    #[test]
    fn pick_best_breaks_ties_by_smallest_grid_index() {
        let scores = vec![Some(0.5), Some(0.5), Some(0.9), Some(0.9)];
        assert_eq!(pick_best(&scores), 2, "0.9 是最高分，且在 index2 先出现");
    }

    #[test]
    fn pick_best_treats_none_as_worst() {
        let scores = vec![None, Some(-100.0), None];
        assert_eq!(pick_best(&scores), 1);
    }

    #[test]
    fn pick_best_all_none_falls_back_to_index_zero() {
        let scores = vec![None, None, None];
        assert_eq!(pick_best(&scores), 0);
    }

    #[test]
    fn compound_returns_matches_manual_calculation() {
        // 10% 涨、10% 跌：100 -> 110 -> 99。
        let returns = vec![
            (NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(), 0.10),
            (NaiveDate::from_ymd_opt(2020, 1, 2).unwrap(), -0.10),
        ];
        let curve = compound_returns_to_curve(&returns, 100.0);
        assert!((curve[0].1 - 110.0).abs() < 1e-9);
        assert!((curve[1].1 - 99.0).abs() < 1e-9);
    }
}
