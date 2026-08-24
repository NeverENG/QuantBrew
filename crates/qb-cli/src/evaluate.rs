//! `quantbrew evaluate`（SPEC-M14-增量.md）：侦察→内核评估流水线，打通 QuantScout
//! 推荐清单到 QuantBrew 验证的最后一环。两项目仍只以**文件契约**衔接——本模块只读
//! 一份 QuantScout 产出的推荐清单 JSON（结构见其 PRD-选股侦察.md §0：
//! `{as_of, candidates: [{symbol, score, reasons}]}`），零代码依赖，不写 QuantScout
//! 的仓库。
//!
//! **不造第二套装配**（契约原文）：
//! - 接入复用 `add_symbol::{normalize_code, process_one}`（同一套事件闸门/回滚/
//!   幂等逻辑，`verbose=false` 只是压掉它自己那份"下一步配置片段"的打印）；
//! - 评估复用 `walkforward::compute_walkforward_report`（从 `walkforward_cmd`
//!   抽出的纯计算核心，`run`/`walkforward`/`evaluate` 都不需要各自维护一份"怎么跑
//!   walk-forward"）；
//! - 显著性数字（P(超额>0)/校正后 p）直接来自 `WalkForwardReport.significance`/
//!   `.reality_check`（`significance` 模块本身不需要改一行）。
//! - 清单指纹复用 `library::{fnv1a_hash, short_fingerprint}`——跟策略库参数指纹
//!   同一份哈希实现。
//!
//! `evaluate` 本身只是编排层：拼一份标准评估电池配置（TOML 字段直接用 Rust 结构体
//! 构造，不走"格式化字符串模板 -> 写临时文件 -> 重新解析"这条路——`Config`/
//! `StrategyConfig` 等类型全部字段 `pub`，编译期就能保证字段没漏、没打错名字，
//! 比字符串模板更不容易在未来加字段时悄悄失配）、跑一遍、把回答"该不该关注"需要的
//! 几个数字摘出来拼成裁决表。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::add_symbol;
use crate::color;
use crate::config::{
    Config, CostConfig, DataConfig, EngineConfig, SignificanceConfig, StrategyConfig,
    WalkForwardConfig,
};
use crate::library;
use crate::validate;

pub(crate) const DEFAULT_TOP: usize = 5;

// ---- 标准评估电池参数（SPEC-M14-增量.md §1 第 2 条，写死并在 README 文档化）。----
const TRAIN_DAYS: usize = 504;
const TEST_DAYS: usize = 126;
/// `required_history(mean_reversion) = lookback+1`；网格最大 lookback=40 ->
/// 41+5（SPEC-M4-增量.md §5 安全余量公式）= 46，跟 configs/meanrev_walkforward.toml
/// 的既有推导完全一致，不是另起一套算法。
const WARMUP_DAYS: usize = 46;
const GRID_LOOKBACKS: [usize; 3] = [10, 20, 40];
const ENTRY_Z: f64 = -2.0;
const EXIT_Z: f64 = 0.0;
const WEIGHT: f64 = 0.95;
const METRIC: &str = "sharpe";
const BOOTSTRAP_SAMPLES: usize = 2000;
const BOOTSTRAP_SEED: u64 = 42;
/// M19（触发：小票评估在即，`evaluate` 的标的大多数是流动性远逊于 `configs/`
/// 既有演示配置的小市值票）：冲击滑点系数——`impact_bps = IMPACT_K × (订单金额 /
/// 当日成交额)`。这里给的是一次首发校准，不是从历史成交回归拟合出的经验值：
/// 参与率 5%（订单金额=当日成交额的 5%）时贡献 5 bps 额外滑点，参与率 20% 时
/// 贡献 20 bps——量级上跟"参与率每高 1 个百分点，多付约 1bp"这类业界常见的
/// 简化线性冲击模型经验法则同一数量级。如果拿到真实小票成交明细后发现系统性偏离
/// （比如实际冲击比这个数字大得多/小得多），应该回来调这个常量，不是本次改动的
/// 范围（本次要解决的是"完全没有冲击滑点模型"，不是"标定出精确的冲击滑点模型"）。
const IMPACT_K: f64 = 100.0;
/// 冲击滑点封顶：1%（100 bps）。`validate::validate_config` 强制"开了 impact_k
/// 就必须给封顶"，这里给出评估电池自己的封顶值——即使遇到参与率极端夸张的单笔
/// 委托（比如新标的头几天成交额很薄），滑点也不会超过基准价的 1%，避免个别极端
/// 情形把整份评估报告的收益率带出离谱区间。
const IMPACT_CAP_BPS: f64 = 100.0;

/// 判级阈值（SPEC-M14-增量.md §1 第 4 条，写死并文档化——README 新节逐字复述这三条）：
/// ★★ 候选 = P(超额>0) >= 85% 且校正后 p <= 15%；★ 观察 = P(超额>0) >= 70%；✗ 淘汰 = 其余。
const TIER_STRONG_P_MIN: f64 = 0.85;
const TIER_STRONG_CORRECTED_P_MAX: f64 = 0.15;
/// `pub(crate)`：SPEC-M31-增量.md §6.19 证据关②的判据（"单因子...P(超额>0)过线"）
/// 复用这同一个数字，不为 `quantbrew experiment` 另开一个 0.70——见
/// `crate::experiment` 里对 `pass_raw` 的判定。
pub(crate) const TIER_WATCH_P_MIN: f64 = 0.70;

fn evaluation_data_dir() -> &'static Path {
    Path::new("evaluations")
}

// ---------------------------------------------------------------------------
// 推荐清单 JSON（只读 QuantScout 的产出，不依赖它的代码）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct RecommendationsFile {
    as_of: String,
    #[serde(default)]
    candidates: Vec<RecommendationCandidate>,
}

/// 只取契约里明确要用的三个字段；QuantScout 真实归档还有 `risk_notes`/`agent_note`/
/// `quant_score`/`produced_at`/`pipeline_version`/`model`/`mock` 等字段——serde 默认
/// 忽略未知字段，不需要 `#[serde(deny_unknown_fields)]` 之外的额外处理，也不需要
/// 逐一列出来（那样每次对方加一个字段这边就要跟着改，属于本来不需要的耦合）。
#[derive(Debug, Clone, Deserialize, Serialize)]
struct RecommendationCandidate {
    symbol: String,
    score: f64,
    #[serde(default)]
    reasons: Vec<String>,
}

// ---------------------------------------------------------------------------
// 裁决表一行 + 归档记录
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
struct Provenance {
    source_file: String,
    source_fingerprint: String,
    /// 1-based，在**原始清单**里的排名（不是 `--top N` 子集里的序号）——contract 原文
    /// "从哪份清单第几名来的"，排名必须相对完整清单才有意义。
    rank_in_list: usize,
}

#[derive(Debug, Clone, Serialize)]
enum Verdict {
    Strong,
    Watch,
    Reject,
    InsufficientData,
    PendingEvents,
    Failed(String),
}

impl Verdict {
    fn label(&self) -> &'static str {
        match self {
            Verdict::Strong => "★★",
            Verdict::Watch => "★",
            Verdict::Reject => "✗",
            Verdict::InsufficientData => "数据不足",
            Verdict::PendingEvents => "待确认事件",
            Verdict::Failed(_) => "评估失败",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct CandidateEvaluation {
    symbol: String,
    scout_score: f64,
    scout_reasons: Vec<String>,
    provenance: Provenance,
    verdict: Verdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_date: Option<String>,
    /// OOS 超额年化 = `oos_metrics.annualized_return - benchmark_oos_metrics.annualized_return`
    /// （walk-forward 拼接出的样本外权益曲线，两者都用同一份 `qb_report::Metrics`
    /// 年化公式，跟 `run`/既有 `walkforward` 的年化口径完全一致）。
    #[serde(skip_serializing_if = "Option::is_none")]
    oos_excess_annualized: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    p_excess_positive: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    corrected_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    oos_max_drawdown: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    benchmark_max_drawdown: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    library_written: Option<PathBuf>,
}

impl CandidateEvaluation {
    fn new(candidate: &RecommendationCandidate, provenance: Provenance) -> Self {
        CandidateEvaluation {
            symbol: candidate.symbol.clone(),
            scout_score: candidate.score,
            scout_reasons: candidate.reasons.clone(),
            provenance,
            verdict: Verdict::Reject,
            rows: None,
            first_date: None,
            last_date: None,
            oos_excess_annualized: None,
            p_excess_positive: None,
            corrected_p: None,
            oos_max_drawdown: None,
            benchmark_max_drawdown: None,
            library_written: None,
        }
    }
}

#[derive(Debug, Serialize)]
struct EvaluationArchive {
    as_of: String,
    source_file: String,
    source_fingerprint: String,
    top_n: usize,
    evaluations: Vec<CandidateEvaluation>,
}

/// SPEC-M14-增量.md §1 第 4 条：判级规则，写死在这里，README 新节逐字复述——两处
/// 分叉是这条规则唯一真正的风险，`README 新节测试`（见 tests 模块）断言 README 里
/// 的阈值文案跟这三个常量一致，防止未来改一处忘了改另一处。
fn classify(p_excess_positive: Option<f64>, corrected_p: Option<f64>) -> Verdict {
    match (p_excess_positive, corrected_p) {
        (Some(p), Some(cp)) if p >= TIER_STRONG_P_MIN && cp <= TIER_STRONG_CORRECTED_P_MAX => {
            Verdict::Strong
        }
        (Some(p), _) if p >= TIER_WATCH_P_MIN => Verdict::Watch,
        (Some(_), _) => Verdict::Reject,
        (None, _) => Verdict::Failed(
            "显著性检验未产出结果（日收益率序列长度不一致，罕见边界情形）".to_string(),
        ),
    }
}

// ---------------------------------------------------------------------------
// 标准评估电池：拼配置 -> 跑 walk-forward -> 摘数字
// ---------------------------------------------------------------------------

/// 直接用 Rust 结构体构造标准评估电池配置（不走 TOML 字符串模板），字段列表见
/// `crate::config::Config` 的定义——编译期保证不会漏字段/打错字段名。
fn evaluation_battery_config(code: &str) -> Config {
    let mut files = BTreeMap::new();
    files.insert(code.to_string(), add_symbol::daily_path(code));

    let mean_reversion_candidate = |lookback: usize| StrategyConfig {
        kind: "mean_reversion".to_string(),
        fast: None,
        slow: None,
        weight: Some(WEIGHT),
        lookback: Some(lookback),
        top_k: None,
        rebalance_days: None,
        factors: None,
        entry_z: Some(ENTRY_Z),
        exit_z: Some(EXIT_Z),
        rank_buffer: None,
        min_hold_days: None,
        sizing_kind: None,
        sizing_lookback: None,
        symbol: None,
        targets: None,
    };

    Config {
        // SPEC-M31-增量.md §1：`kind` 只有 `quantbrew experiment` 消费；评估电池是
        // `quantbrew evaluate` 自己的编排，不经过 `experiment` 入口，恒 `None`。
        kind: None,
        data: DataConfig {
            mode: crate::config::DataMode::Files,
            files,
            data_dir: None,
            universe_manifest_dir: None,
            history_manifest_dir: None,
            sanity: None,
        },
        engine: EngineConfig {
            initial_cash: 1_000_000.0,
            rules: "ashare".to_string(),
            slippage_bps: 2.0,
            cash_yield_annual_pct: None,
        },
        cost: CostConfig {
            commission_bps: 2.5,
            min_commission: 5.0,
            stamp_bps: 5.0,
            impact_k: IMPACT_K,
            impact_cap_bps: Some(IMPACT_CAP_BPS),
        },
        strategy: None,
        benchmark: StrategyConfig {
            kind: "buy_and_hold".to_string(),
            fast: None,
            slow: None,
            weight: Some(1.0),
            lookback: None,
            top_k: None,
            rebalance_days: None,
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        },
        walkforward: Some(WalkForwardConfig {
            train_days: TRAIN_DAYS,
            test_days: TEST_DAYS,
            metric: METRIC.to_string(),
            grid: GRID_LOOKBACKS
                .iter()
                .map(|&lb| mean_reversion_candidate(lb))
                .collect(),
            warmup_days: WARMUP_DAYS,
            // M19：评估电池本次不启用隔离带（0=现状）——embargo_days 是 M19 新增的
            // walkforward 通用特性，跟"小票评估要不要额外的渗漏防护"是两个独立的
            // 决定，本次任务范围只要求 impact 滑点在评估电池里启用，没有要求
            // embargo，这里保持现状不引入行为变化。
            embargo_days: 0,
        }),
        risk: None,
        exit: None,
        paper: None,
        significance: Some(SignificanceConfig {
            bootstrap_samples: BOOTSTRAP_SAMPLES,
            bootstrap_seed: BOOTSTRAP_SEED,
        }),
    }
}

struct BatteryResult {
    oos_excess_annualized: f64,
    p_excess_positive: Option<f64>,
    corrected_p: Option<f64>,
    oos_max_drawdown: f64,
    benchmark_max_drawdown: f64,
    report: crate::walkforward::WalkForwardReport,
    winning_grid_index: usize,
}

fn run_evaluation_battery(
    cfg: &Config,
    market_data: &qb_data::MarketData,
) -> anyhow::Result<BatteryResult> {
    validate::validate_walkforward_config(cfg).map_err(|e| {
        anyhow::anyhow!("评估电池配置校验失败（这不应该发生，是内部构造的配置）: {e}")
    })?;

    // 评估电池内部构造的 `[benchmark]`（buy_and_hold, weight=1.0）从不设置 `symbol`
    // （见 `evaluation_battery_config`），所以基准跟策略共用同一份 `market_data`——跟
    // `compute_walkforward_report` 引入 `benchmark_market_data` 参数之前完全一致，
    // 零回归（#26 amihud 复测任务书第一步）。
    let report = crate::walkforward::compute_walkforward_report(cfg, market_data, market_data)?;

    let oos_excess_annualized =
        report.oos_metrics.annualized_return - report.benchmark_oos_metrics.annualized_return;
    let p_excess_positive = report.significance.as_ref().map(|s| s.p_excess_positive);
    let corrected_p = report.reality_check.as_ref().map(|r| r.p_corrected);

    Ok(BatteryResult {
        oos_excess_annualized,
        p_excess_positive,
        corrected_p,
        oos_max_drawdown: report.oos_metrics.max_drawdown,
        benchmark_max_drawdown: report.benchmark_oos_metrics.max_drawdown,
        winning_grid_index: report.full_sample_best_grid_index,
        report,
    })
}

// ---------------------------------------------------------------------------
// 单标的评估：接入 -> 数据充分性 -> 评估电池 -> 归档
// ---------------------------------------------------------------------------

/// 永远返回 `Ok`（除非 `add_symbol::normalize_code` 之外的东西真的崩了，这里也不会
/// 发生）——"单标的失败不中断整批"（契约原文）落地成"失败进 `Verdict::Failed`，
/// 不是把 `Result::Err` 往上抛"。
fn evaluate_one(
    candidate: &RecommendationCandidate,
    provenance: Provenance,
    confirm_events: bool,
    library_dir: Option<&Path>,
) -> CandidateEvaluation {
    let mut row = CandidateEvaluation::new(candidate, provenance);

    let normalized = match add_symbol::normalize_code(&candidate.symbol) {
        Ok(n) => n,
        Err(msg) => {
            row.verdict = Verdict::Failed(msg);
            return row;
        }
    };

    // 接入：等价 add-symbol 逻辑（`verbose=false`——批量评估时每个标的都打印一遍
    // "下一步配置片段"是噪声，`evaluate` 自己接着就要跑评估）。
    match add_symbol::process_one("python3", &normalized, confirm_events, false) {
        Ok(add_symbol::Outcome::Blocked { reason_summary }) => {
            println!("{}", color::warn(&reason_summary, color::stdout_colorize()));
            row.verdict = Verdict::PendingEvents;
            return row;
        }
        Ok(add_symbol::Outcome::Rejected { reason }) => {
            row.verdict = Verdict::Failed(reason);
            return row;
        }
        Ok(add_symbol::Outcome::Added) | Ok(add_symbol::Outcome::AlreadyExists) => {
            // 两种情形都继续往下走评估；`AlreadyExists` 就是幂等要求的"已接入的标的
            // 跳过抓取，直接评估"。
        }
        Err(e) => {
            row.verdict = Verdict::Failed(format!("{e:#}"));
            return row;
        }
    }

    let symbol = qb_core::Symbol::from(normalized.code.clone());
    let mut files = BTreeMap::new();
    files.insert(symbol, add_symbol::daily_path(&normalized.code));
    let market_data = match qb_data::load_market_data(&files, qb_data::CheckMode::Strict, None) {
        Ok(md) => md,
        Err(e) => {
            row.verdict = Verdict::Failed(format!(
                "加载 {} 失败: {e}",
                add_symbol::daily_path(&normalized.code).display()
            ));
            return row;
        }
    };

    let dates = market_data.dates();
    row.rows = Some(dates.len() as u64);
    row.first_date = dates.first().map(|d| d.to_string());
    row.last_date = dates.last().map(|d| d.to_string());

    let min_required = TRAIN_DAYS + TEST_DAYS + WARMUP_DAYS;
    if dates.len() < min_required {
        row.verdict = Verdict::InsufficientData;
        return row;
    }

    let cfg = evaluation_battery_config(&normalized.code);
    match run_evaluation_battery(&cfg, &market_data) {
        Ok(battery) => {
            row.oos_excess_annualized = Some(battery.oos_excess_annualized);
            row.p_excess_positive = battery.p_excess_positive;
            row.corrected_p = battery.corrected_p;
            row.oos_max_drawdown = Some(battery.oos_max_drawdown);
            row.benchmark_max_drawdown = Some(battery.benchmark_max_drawdown);
            row.verdict = classify(battery.p_excess_positive, battery.corrected_p);

            if let Some(lib_dir) = library_dir {
                // SPEC-M14-增量.md §1 第 3 条："--library 指定时逐次入库"。裁量决定
                // （见回报）：入库的 `StrategyConfig` 用网格里全历史最优的那一组参数
                // （跟既有 walk-forward 报告里 `full_sample_best_params_summary` 指向
                // 同一个候选），但 `metrics` 用真实的 OOS 表现（`oos_metrics`），不是
                // 那组参数自己在全历史上的（可能虚高的）表现——库里存的是"这个候选
                // 真实的样本外成绩"，不是"挑出来的最优参数账面数字"。
                let winning_cfg =
                    &cfg.walkforward.as_ref().expect("刚构造过").grid[battery.winning_grid_index];
                let data_summary = library::DataSummary {
                    files: cfg.data.files.clone(),
                    rows: dates.len(),
                    first_date: dates.first().copied(),
                    last_date: dates.last().copied(),
                    universe: None,
                };
                let report_json = match serde_json::to_string_pretty(&battery.report) {
                    Ok(j) => j,
                    Err(e) => {
                        eprintln!("警告：序列化 walk-forward 报告失败，跳过入库: {e}");
                        String::new()
                    }
                };
                if !report_json.is_empty() {
                    match library::write_to_library(
                        lib_dir,
                        winning_cfg,
                        data_summary,
                        battery.report.oos_metrics.clone(),
                        &report_json,
                    ) {
                        Ok(()) => row.library_written = Some(lib_dir.to_path_buf()),
                        Err(e) => eprintln!(
                            "警告：写入策略库 {} 失败（不影响裁决表本身）: {e}",
                            lib_dir.display()
                        ),
                    }
                }
            }
        }
        Err(e) => {
            row.verdict = Verdict::Failed(format!("{e:#}"));
        }
    }

    row
}

// ---------------------------------------------------------------------------
// 裁决表渲染
// ---------------------------------------------------------------------------

fn fmt_pct_signed(x: f64) -> String {
    format!("{:+.2}%", x * 100.0)
}

fn fmt_pct(x: f64) -> String {
    format!("{:.1}%", x * 100.0)
}

fn render_verdict_table(rows: &[CandidateEvaluation]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<10}{:>10}{:>12}{:>12}{:>10}{:>8}\n",
        "代码", "侦察分", "OOS超额", "P(超额>0)", "校正p", "判级"
    ));
    out.push_str(&"-".repeat(10 + 10 + 12 + 12 + 10 + 8));
    out.push('\n');
    for r in rows {
        let oos = r
            .oos_excess_annualized
            .map(fmt_pct_signed)
            .unwrap_or_else(|| "N/A".to_string());
        let p = r
            .p_excess_positive
            .map(fmt_pct)
            .unwrap_or_else(|| "N/A".to_string());
        let cp = r
            .corrected_p
            .map(|v| format!("{v:.3}"))
            .unwrap_or_else(|| "N/A".to_string());
        out.push_str(&format!(
            "{:<10}{:>10.4}{:>12}{:>12}{:>10}{:>8}\n",
            r.symbol,
            r.scout_score,
            oos,
            p,
            cp,
            r.verdict.label()
        ));
        if let Verdict::Failed(reason) = &r.verdict {
            out.push_str(&format!("           └─ 原因: {reason}\n"));
        }
    }
    out.push('\n');
    out.push_str("判级规则（写死，不随数据变化)：★★ 候选 = P(超额>0)≥85% 且校正后p≤0.15；★ 观察 = P(超额>0)≥70%；✗ 淘汰 = 其余。\n");
    out.push_str(
        "判级仅为筛选参考，★★ 候选须再经模拟盘 20 交易日验证——人拍板，本命令不自动加入模拟盘。\n",
    );
    out
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

pub fn evaluate_cmd(
    recommendations_path: &Path,
    top: usize,
    confirm_events: bool,
    library_dir: Option<&Path>,
) -> anyhow::Result<()> {
    if !Path::new("scripts/process_m3_target.py").exists() {
        anyhow::bail!(
            "当前工作目录下找不到 scripts/process_m3_target.py。下一步：`quantbrew evaluate` 必须在仓库根目录下运行\
            （跟 `quantbrew add-symbol` 等既有命令的相对路径约定一致）。"
        );
    }
    if top == 0 {
        anyhow::bail!("--top 必须 >= 1");
    }

    let raw_bytes = std::fs::read(recommendations_path)
        .map_err(|e| anyhow::anyhow!("读取 {} 失败: {e}", recommendations_path.display()))?;
    let fingerprint = library::short_fingerprint(&raw_bytes);
    let file: RecommendationsFile = serde_json::from_slice(&raw_bytes).map_err(|e| {
        anyhow::anyhow!(
            "解析 {} 失败: {e}。下一步：确认这是 QuantScout 产出的推荐清单 JSON\
            （结构见其 docs/PRD-选股侦察.md §0：{{as_of, candidates: [{{symbol, score, reasons}}]}}）",
            recommendations_path.display()
        )
    })?;

    if file.candidates.is_empty() {
        anyhow::bail!(
            "{} 的 candidates 数组为空，没有可评估的标的",
            recommendations_path.display()
        );
    }

    let source_file = recommendations_path.display().to_string();
    let total = file.candidates.len().min(top);
    let mut rows = Vec::with_capacity(total);
    for (idx, candidate) in file.candidates.iter().enumerate().take(top) {
        let rank = idx + 1;
        println!(
            "=== [{rank}/{total}] {} (侦察分 {:.4}) ===",
            candidate.symbol, candidate.score
        );
        let provenance = Provenance {
            source_file: source_file.clone(),
            source_fingerprint: fingerprint.clone(),
            rank_in_list: rank,
        };
        rows.push(evaluate_one(
            candidate,
            provenance,
            confirm_events,
            library_dir,
        ));
    }

    println!("\n{}", render_verdict_table(&rows));

    let archive_dir = evaluation_data_dir();
    std::fs::create_dir_all(archive_dir)
        .map_err(|e| anyhow::anyhow!("创建评估归档目录 {} 失败: {e}", archive_dir.display()))?;
    let archive_path = archive_dir.join(format!("{}_{}.json", file.as_of, fingerprint));
    let archive = EvaluationArchive {
        as_of: file.as_of.clone(),
        source_file,
        source_fingerprint: fingerprint,
        top_n: top,
        evaluations: rows,
    };
    let json = serde_json::to_string_pretty(&archive).context_msg("序列化评估归档失败")?;
    std::fs::write(&archive_path, json)
        .map_err(|e| anyhow::anyhow!("写入评估归档 {} 失败: {e}", archive_path.display()))?;
    println!("评估归档已写入: {}", archive_path.display());

    Ok(())
}

/// 极小的 `anyhow::Context`-like 帮助函数（同 `notify.rs` 的既有模式，避免为
/// 一次性场景引入 `.context()` 的 trait 导入噪声）。
trait ContextMsg<T> {
    fn context_msg(self, msg: &str) -> anyhow::Result<T>;
}

impl<T, E: std::fmt::Display> ContextMsg<T> for Result<T, E> {
    fn context_msg(self, msg: &str) -> anyhow::Result<T> {
        self.map_err(|e| anyhow::anyhow!("{msg}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_strong_requires_both_thresholds() {
        assert!(matches!(classify(Some(0.90), Some(0.10)), Verdict::Strong));
        // P 够高但校正 p 不够低 -> 只是观察，不是候选。
        assert!(matches!(classify(Some(0.90), Some(0.20)), Verdict::Watch));
    }

    #[test]
    fn classify_watch_only_needs_p_threshold() {
        assert!(matches!(classify(Some(0.75), Some(0.50)), Verdict::Watch));
        assert!(matches!(classify(Some(0.70), None), Verdict::Watch));
    }

    #[test]
    fn classify_reject_below_watch_threshold() {
        assert!(matches!(classify(Some(0.50), Some(0.05)), Verdict::Reject));
        assert!(matches!(classify(Some(0.69), Some(0.01)), Verdict::Reject));
    }

    #[test]
    fn classify_boundary_values_are_inclusive() {
        // 契约原文用 >=/<=，边界值本身应该达标，不是"严格大于才算"。
        assert!(matches!(classify(Some(0.85), Some(0.15)), Verdict::Strong));
        assert!(matches!(classify(Some(0.70), Some(1.0)), Verdict::Watch));
    }

    #[test]
    fn classify_missing_significance_is_failed_not_reject() {
        // None 代表"没能算出显著性"，不是"算出来了但很差"——两者不该用同一个判级。
        assert!(matches!(classify(None, None), Verdict::Failed(_)));
    }

    #[test]
    fn recommendations_file_tolerates_unknown_extra_fields() {
        // 真实 QuantScout 归档还带 risk_notes/agent_note/quant_score/mock 等字段，
        // 必须能容忍——不能因为对方加字段就解析失败。
        let json = r#"{
            "as_of": "2026-08-17",
            "produced_at": "2026-08-18T03:07:41+08:00",
            "pipeline_version": "quantscout-p3-v1",
            "mock": true,
            "candidates": [
                {"symbol": "600941", "score": 0.87, "reasons": ["流动性 top10%"],
                 "risk_notes": ["示例风险提示"], "agent_note": "…", "quant_score": 0.87}
            ]
        }"#;
        let parsed: RecommendationsFile = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.as_of, "2026-08-17");
        assert_eq!(parsed.candidates.len(), 1);
        assert_eq!(parsed.candidates[0].symbol, "600941");
        assert_eq!(
            parsed.candidates[0].reasons,
            vec!["流动性 top10%".to_string()]
        );
    }

    #[test]
    fn recommendations_file_defaults_missing_reasons_to_empty() {
        let json = r#"{"as_of": "2026-08-17", "candidates": [{"symbol": "600941", "score": 0.5}]}"#;
        let parsed: RecommendationsFile = serde_json::from_str(json).unwrap();
        assert!(parsed.candidates[0].reasons.is_empty());
    }

    #[test]
    fn evaluation_battery_config_has_three_lookback_candidates_with_standard_params() {
        let cfg = evaluation_battery_config("600941");
        let wf = cfg.walkforward.expect("应该总是配了 [walkforward]");
        assert_eq!(wf.train_days, 504);
        assert_eq!(wf.test_days, 126);
        assert_eq!(wf.grid.len(), 3);
        let lookbacks: Vec<usize> = wf.grid.iter().map(|g| g.lookback.unwrap()).collect();
        assert_eq!(lookbacks, vec![10, 20, 40]);
        for g in &wf.grid {
            assert_eq!(g.kind, "mean_reversion");
            assert_eq!(g.entry_z, Some(-2.0));
            assert_eq!(g.exit_z, Some(0.0));
            assert_eq!(g.weight, Some(0.95));
        }
        assert_eq!(cfg.benchmark.kind, "buy_and_hold");
        assert_eq!(cfg.benchmark.weight, Some(1.0));
    }

    #[test]
    fn evaluation_battery_config_passes_existing_validation() {
        let cfg = evaluation_battery_config("600941");
        validate::validate_walkforward_config(&cfg).expect("内部构造的评估电池配置必须始终合法");
    }

    #[test]
    fn provenance_records_rank_in_original_list_not_top_n_subset() {
        // rank_in_list 应该是"这个标的在完整清单里的名次"，即使 --top 只取了前几个。
        let candidate = RecommendationCandidate {
            symbol: "600941".to_string(),
            score: 0.5,
            reasons: vec![],
        };
        let provenance = Provenance {
            source_file: "x.json".to_string(),
            source_fingerprint: "abc".to_string(),
            rank_in_list: 7,
        };
        let row = CandidateEvaluation::new(&candidate, provenance);
        assert_eq!(row.provenance.rank_in_list, 7);
    }

    #[test]
    fn verdict_table_renders_failure_reason_and_tail_reminder() {
        let candidate = RecommendationCandidate {
            symbol: "600941".to_string(),
            score: 0.87,
            reasons: vec![],
        };
        let provenance = Provenance {
            source_file: "x.json".to_string(),
            source_fingerprint: "abc".to_string(),
            rank_in_list: 1,
        };
        let mut row = CandidateEvaluation::new(&candidate, provenance);
        row.verdict = Verdict::Failed("网络请求失败".to_string());
        let table = render_verdict_table(&[row]);
        assert!(table.contains("评估失败"), "{table}");
        assert!(table.contains("网络请求失败"), "{table}");
        assert!(table.contains("模拟盘 20 交易日验证"), "{table}");
        assert!(
            table.contains("P(超额>0)≥85%") || table.contains("85%"),
            "{table}"
        );
    }

    #[test]
    fn short_fingerprint_is_deterministic_for_same_file_bytes() {
        let bytes = b"{\"as_of\":\"2026-08-17\"}";
        assert_eq!(
            library::short_fingerprint(bytes),
            library::short_fingerprint(bytes)
        );
    }

    /// 判级阈值的"两处分叉"风险不是假设——README 是给人看的判级说明，常量是代码
    /// 实际执行的规则，两者只靠"写的时候记得同步改"维系，没有编译器帮忙检查。
    /// 这条测试把 README 的阈值文案跟 `TIER_*` 常量的实际数值绑在一起：常量改了
    /// 但忘了改 README 文案，或者反过来，都会让这条测试炸——是 `classify` 文档注释
    /// 里承诺的那条"README 新节测试"。
    #[test]
    fn readme_documents_the_exact_verdict_thresholds() {
        let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/qb-cli 的两级父目录应该是仓库根目录")
            .to_path_buf();
        let readme = std::fs::read_to_string(workspace_root.join("README.md"))
            .expect("README.md 应该存在于仓库根目录");

        assert!(
            readme.contains("SPEC-M14-增量.md"),
            "README 应该有 M14 的新节"
        );

        let strong_p_pct = (TIER_STRONG_P_MIN * 100.0).round() as i64;
        let strong_cp = TIER_STRONG_CORRECTED_P_MAX;
        let watch_p_pct = (TIER_WATCH_P_MIN * 100.0).round() as i64;

        let strong_text = format!("P(超额>0) ≥ {strong_p_pct}% 且校正后 p ≤ {strong_cp}");
        let watch_text = format!("P(超额>0) ≥ {watch_p_pct}%");

        assert!(
            readme.contains(&strong_text),
            "README 应该原文写出 ★★ 阈值 \"{strong_text}\"，实际内容:\n{readme}"
        );
        assert!(
            readme.contains(&watch_text),
            "README 应该原文写出 ★ 阈值 \"{watch_text}\""
        );
        assert!(
            readme.contains("★★ 候选须再经模拟盘 20 交易日验证"),
            "README 应该有表尾提醒（人拍板原则）"
        );
    }
}
