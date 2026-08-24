//! `quantbrew experiment`（SPEC-M31-增量.md）：实验台——自动化假设验证的标准插座。
//! 人类假设与 Agent 假设走同一入口，编排既有能力（`walkforward::compute_walkforward_report`
//! /`significance`），不引入新统计方法（SPEC §5 边界）。
//!
//! 两个"重复验证陷阱"的解法（SPEC §2/§3）：
//! 1. **假设指纹注册表**：指纹 = 规范化序列化(假设规格 + 数据集指纹) 的哈希，命中
//!    直接返回归档判决（`cached: true`），不重跑；`--force-rerun` 必须带 `--reason`，
//!    留痕入账。
//! 2. **全局多重比较总账**：`experiments/registry.jsonl` 本身就是"本系统全史检验数"
//!    的账本——每次真实跑一次实验（含 `--force-rerun`），账本长度 +1；这个新长度
//!    就是这次实验的"检验序号"（`test_index`），用来对 `p_raw` 做 Bonferroni 校正
//!    算出 `p_global = min(1, p_raw × test_index)`，并**在写入时冻结**（历史记录
//!    不会因为账本后续变长而被追溯性地重新计算——`git 管理，历史即审计`，SPEC §5）。
//!
//! **时间戳确定性处理**（本次任务书的明确要求，比 CLAUDE.md 对"内核"的默认约束更严：
//! 这里连 CLI 层都不允许碰系统时钟）：注册表条目没有任何 `SystemTime::now()`/
//! `chrono::Local::now()` 之类的调用——"这次实验对应的时间点"改用 `as_of`（数据
//! 截止日，`NaiveDate`）表达：显式 `--as-of` 传入，或缺省取"这份假设规格加载出的
//! 市场数据里最新的一天"（跟 `quantbrew paper step --as-of` 的既有缺省语义一致）。
//! `as_of` 同时是数据集指纹的截止参数、也是喂给引擎的数据切片上界——同一个数字
//! 只有一个含义，不是"时间戳"和"数据截止点"两个概念凑巧用了同一个值。
//!
//! **P(超额>0) vs p_raw/p_global 是三个不同的数字**（终端渲染/verdict JSON 都要把
//! 三者分开，不能互相替代）：
//! - `core_metrics.p_excess_positive`：OOS(walk-forward) vs 对照A(基准同期) 配对日
//!   超额收益的 bootstrap 经验概率（`significance::bootstrap_ci`）——SPEC-M31 §1
//!   "核心指标"里的那个数字，也是 DEVELOPMENT.md §6.19/§6.20/§6.21 里"证据关②"
//!   实际引用的判据。
//! - `p_raw`：本实验网格"各自完整 OOS 化"后的 White's Reality Check **已对本实验
//!   网格内的多重选择校正过**的 p 值（`reality_check.p_corrected`）——网格只有
//!   一项时（`factor_gate`/`strategy_gate`）它退化成 `p_uncorrected`（两者相等），
//!   `param_scan` 网格 >1 项时两者会分开，`p_raw_uncorrected` 字段仍然保留在
//!   verdict 里供对照。这个 p 值**还没有**对"本系统全史做过多少次实验"做校正。
//! - `p_global`：在 `p_raw` 之上再对全史累计检验数做 Bonferroni 校正
//!   （`min(1, p_raw × test_index)`）——这才是回答"考虑到我们已经测过这么多次，
//!   这次的显著性还有多少可信度"的数字。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::NaiveDate;
use qb_core::Symbol;
use serde::{Deserialize, Serialize};

use crate::config::{self, Config, ExperimentKind};
use crate::library;
use crate::validate;
use crate::walkforward;

const REGISTRY_DIR_NAME: &str = "experiments";
const REGISTRY_FILE_NAME: &str = "registry.jsonl";
const ARTIFACTS_DIR_NAME: &str = "artifacts";

/// 判决分级的置信水平（SPEC §3）：跟 `significance::reality_check_conclusion` 已经
/// 在用的 90% 置信惯例是同一个数字，不新造一个门槛。
const ALPHA: f64 = 0.10;

fn registry_path(base_dir: &Path) -> PathBuf {
    base_dir.join(REGISTRY_DIR_NAME).join(REGISTRY_FILE_NAME)
}

fn artifacts_dir(base_dir: &Path) -> PathBuf {
    base_dir.join(REGISTRY_DIR_NAME).join(ARTIFACTS_DIR_NAME)
}

// ---------------------------------------------------------------------------
// 判决结构（机器可读，SPEC §4）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictLevel {
    /// 过当次判据（`core_metrics.p_excess_positive >= evaluate::TIER_WATCH_P_MIN`），
    /// 但未过全史校正。
    PassRaw,
    /// 过当次判据，且 `p_global <= ALPHA`——`pass_global` 是 `pass_raw` 的严格加强
    /// （SPEC §3："pass_raw 必要，pass_global 加权说明"，两级必须是嵌套关系）。
    PassGlobal,
    Fail,
}

impl VerdictLevel {
    fn label(self) -> &'static str {
        match self {
            VerdictLevel::PassGlobal => "pass_global",
            VerdictLevel::PassRaw => "pass_raw",
            VerdictLevel::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreMetrics {
    /// OOS(walk-forward) vs 对照A(基准同期) 配对日超额收益的 bootstrap 经验概率——
    /// DEVELOPMENT.md §6.19 证据关②实际引用的判据（不是 `p_raw`/`p_global`）。
    pub p_excess_positive: f64,
    /// `oos_metrics.annualized_return - benchmark_oos_metrics.annualized_return`——
    /// 复利口径的年化超额（跟 `run`/既有 `walkforward` 报告里"结论行"用的是同一种
    /// 定义）。**不等于** `excess_annualized_paired_daily`（两者定义不同，见该字段
    /// 文档与 `significance::BootstrapCi` 的既有说明——数值上通常接近但不相等）。
    pub oos_excess_annualized: f64,
    /// `significance.point_annualized_excess`：配对日超额收益的线性年化
    /// （`mean(daily_excess) * 252`）——DEVELOPMENT.md §6.21 记录的"超额 +8.84%"
    /// 用的就是这个口径，不是 `oos_excess_annualized` 那个复利口径。两者是同一份
    /// bootstrap 检验（`p_excess_positive`）内部自洽使用的定义，回归锚点比对应该
    /// 看这个字段。
    pub excess_annualized_paired_daily: f64,
    pub oos_sharpe: Option<f64>,
    pub oos_max_drawdown: f64,
    pub benchmark_annualized_return: f64,
    pub benchmark_sharpe: Option<f64>,
    pub benchmark_max_drawdown: f64,
    /// reality_check 选出的"各自完整 OOS 化后均值最高"的候选，在 walk-forward 各窗口
    /// 训练段选参过程中实际被选中的比例（跟 `walkforward.rs` 的
    /// `reality_check_best_params_summary` 同一份数字，见其文档对"两种最优"的区分）。
    pub winner_selected_ratio: f64,
    pub winning_grid_index: usize,
    pub winning_params_summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verdict {
    pub fingerprint: String,
    pub kind: ExperimentKind,
    pub hypothesis_summary: String,
    /// 数据截止日——本条判决对应"哪个时间点的数据"，替代系统时钟时间戳（见模块文档）。
    pub as_of: NaiveDate,
    /// 这是本系统全史第几次真实检验（缓存命中不计数）。
    pub test_index: usize,
    pub core_metrics: CoreMetrics,
    /// 本实验网格内已校正的 p 值（`reality_check.p_corrected`）。
    pub p_raw: f64,
    /// 同一次 reality_check 的未校正 p 值（`reality_check.p_uncorrected`），网格=1
    /// 项时与 `p_raw` 相等，留痕供对照。
    pub p_raw_uncorrected: f64,
    /// `min(1.0, p_raw * test_index)`——对全史累计检验数的 Bonferroni 校正。
    pub p_global: f64,
    pub level: VerdictLevel,
    /// 诚实警示（SPEC §4：池偏差声明等自动携带）。
    pub caveats: Vec<String>,
    /// 完整 walk-forward 报告 JSON 的落盘路径。
    pub artifact_path: PathBuf,
    /// `true` = 这份判决是指纹命中注册表后原样返回的归档结果，没有重跑。
    pub cached: bool,
}

/// 注册表一行（append-only）：`verdict.cached` 恒为 `false`（这是"产出判决时"的
/// 原始记录，命中缓存时的 `cached:true` 只出现在返回给调用方的临时副本里，不回写
/// 注册表——见 `experiment_cmd` 里 `cached_verdict`/`RegistryRecord` 的区分）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RegistryRecord {
    /// `--force-rerun` 的理由；不是强制重跑时恒 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    verdict: Verdict,
}

// ---------------------------------------------------------------------------
// 假设指纹（SPEC §2）：规范化序列化(假设规格 + 数据集指纹) 的哈希。
// ---------------------------------------------------------------------------

/// 显式挑选参与指纹的字段（不对 `Config` 整体 `derive(Serialize)`）——
/// `data`/`engine`/`cost` 这三个子结构体目前只有 `Deserialize`（没有 `Serialize`，
/// 历史上没有序列化需求），这里手动解构再重新打包成这个专用类型，而不是给它们
/// 补 `Serialize` derive：手动解构在编译期强制"新增字段必须显式决定进不进指纹"
/// （CLAUDE.md 禁令 3 的正面做法——不是"偶然带上了什么字段就哈希什么"）。
///
/// `serde_json::to_value` 产出的 `Value::Object` 底层是 `BTreeMap`（本 workspace
/// 没开 `preserve_order` feature，见 Cargo.toml 对 `serde_json` 的注释），键天然
/// 按字典序排列——这个类型本身的字段声明顺序、以及原始 TOML 文件里表/键的书写顺序，
/// 都不影响最终序列化出的字节序列（指纹稳定性测试验证这一点）。
#[derive(Serialize)]
struct FingerprintInput {
    kind: ExperimentKind,
    data_mode: config::DataMode,
    files: BTreeMap<String, PathBuf>,
    sanity_max_daily_move: Option<f64>,
    sanity_last_close_range: Option<[f64; 2]>,
    engine_initial_cash: f64,
    engine_rules: String,
    engine_slippage_bps: f64,
    engine_cash_yield_annual_pct: Option<f64>,
    cost_commission_bps: f64,
    cost_min_commission: f64,
    cost_stamp_bps: f64,
    cost_impact_k: f64,
    cost_impact_cap_bps: Option<f64>,
    benchmark: serde_json::Value,
    walkforward: config::WalkForwardConfig,
    significance: Option<config::SignificanceConfig>,
    risk: Option<config::RiskConfig>,
    exit: Option<config::ExitConfig>,
    /// `paper::compute_fingerprint` 算出的数据集指纹（累积覆盖 `[数据起点, as_of]`，
    /// 见该函数文档）——跟上面的假设规格字段拼在同一个 `Value` 里一起哈希，字面
    /// 落地 SPEC §2 "规范化序列化(假设规格 + 数据集指纹)的哈希"这句话。
    dataset_fingerprint: String,
}

/// 调用方必须先确认 `cfg.kind`/`cfg.walkforward` 都存在（`validate::validate_hypothesis_spec`
/// 已经检查过）。`dataset_fingerprint` 由调用方算好传入（`paper::compute_fingerprint`
/// 在**未切片**的 `market_data` 上按 `as_of` 自行过滤，见该函数文档——这里不需要
/// 拿到切片后的市场数据）。
fn compute_hypothesis_fingerprint(cfg: &Config, dataset_fingerprint: &str) -> String {
    let config::DataConfig {
        mode,
        files,
        data_dir,
        universe_manifest_dir,
        history_manifest_dir,
        sanity,
    } = &cfg.data;
    // `validate_hypothesis_spec` -> `validate_walkforward_config` 已经拒绝了
    // `universe` 模式，这几项在 experiment 场景下恒 `None`，显式忽略而不是悄悄漏掉。
    debug_assert!(data_dir.is_none());
    debug_assert!(universe_manifest_dir.is_none());
    debug_assert!(history_manifest_dir.is_none());

    let (sanity_max_daily_move, sanity_last_close_range) = match sanity {
        Some(qb_data::SanityConfig {
            max_daily_move,
            last_close_range,
        }) => (Some(*max_daily_move), *last_close_range),
        None => (None, None),
    };

    let config::EngineConfig {
        initial_cash,
        rules,
        slippage_bps,
        cash_yield_annual_pct,
    } = &cfg.engine;
    let config::CostConfig {
        commission_bps,
        min_commission,
        stamp_bps,
        impact_k,
        impact_cap_bps,
    } = &cfg.cost;

    let input = FingerprintInput {
        kind: cfg.kind.expect("调用方已确认 kind 存在"),
        data_mode: *mode,
        files: files.clone(),
        sanity_max_daily_move,
        sanity_last_close_range,
        engine_initial_cash: *initial_cash,
        engine_rules: rules.clone(),
        engine_slippage_bps: *slippage_bps,
        engine_cash_yield_annual_pct: *cash_yield_annual_pct,
        cost_commission_bps: *commission_bps,
        cost_min_commission: *min_commission,
        cost_stamp_bps: *stamp_bps,
        cost_impact_k: *impact_k,
        cost_impact_cap_bps: *impact_cap_bps,
        benchmark: library::canonical_params_value(&cfg.benchmark),
        walkforward: cfg
            .walkforward
            .clone()
            .expect("调用方已确认 [walkforward] 存在"),
        significance: cfg.significance.clone(),
        risk: cfg.risk.clone(),
        exit: cfg.exit.clone(),
        dataset_fingerprint: dataset_fingerprint.to_string(),
    };

    let bytes =
        serde_json::to_vec(&input).expect("FingerprintInput 字段都是标准可序列化类型，不应失败");
    library::short_fingerprint(&bytes)
}

// ---------------------------------------------------------------------------
// 假设摘要（SPEC §2 "规格摘要"）
// ---------------------------------------------------------------------------

fn summarize_hypothesis(cfg: &Config, kind: ExperimentKind) -> String {
    let wf = cfg
        .walkforward
        .as_ref()
        .expect("调用方已确认 [walkforward] 存在");
    let grid_summary: Vec<String> = wf.grid.iter().map(library::summarize_params).collect();
    format!(
        "{} | 池={}只 | 基准={} | train={} test={} warmup={} embargo={} metric={} | grid=[{}]",
        kind.as_str(),
        cfg.data.files.len(),
        library::summarize_params(&cfg.benchmark),
        wf.train_days,
        wf.test_days,
        wf.warmup_days,
        wf.embargo_days,
        wf.metric,
        grid_summary.join(" || "),
    )
}

// ---------------------------------------------------------------------------
// 注册表读写
// ---------------------------------------------------------------------------

fn read_registry(base_dir: &Path) -> anyhow::Result<Vec<RegistryRecord>> {
    let path = registry_path(base_dir);
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(e).with_context(|| format!("读取注册表 {} 失败", path.display()));
        }
    };
    let mut records = Vec::new();
    for (i, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let rec: RegistryRecord = serde_json::from_str(line)
            .with_context(|| format!("解析注册表 {}:{} 失败", path.display(), i + 1))?;
        records.push(rec);
    }
    Ok(records)
}

fn append_registry(base_dir: &Path, record: &RegistryRecord) -> anyhow::Result<()> {
    let path = registry_path(base_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("创建注册表目录 {} 失败", parent.display()))?;
    }
    let line = serde_json::to_string(record).context("序列化注册表记录失败")?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("打开注册表 {} 失败", path.display()))?;
    use std::io::Write as _;
    writeln!(f, "{line}").with_context(|| format!("追加写入 {} 失败", path.display()))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 判决分级
// ---------------------------------------------------------------------------

/// SPEC §3：`p_global = min(1, p_raw × test_index)`——首版 Bonferroni（保守优先）。
/// 单独抽成纯函数（无 I/O、无副作用）方便直接单测其单调性质：固定 `p_raw`，
/// `test_index` 越大，`p_global` 只会变大或持平（"让'碰巧显著'的代价随历史可见"，
/// SPEC §3 的设计意图），永远不会小于 `p_raw` 本身，且封顶在 1.0。
fn bonferroni_p_global(p_raw: f64, test_index: usize) -> f64 {
    (p_raw * test_index as f64).min(1.0)
}

fn classify(p_excess_positive: f64, p_global: f64) -> VerdictLevel {
    if p_excess_positive < crate::evaluate::TIER_WATCH_P_MIN {
        return VerdictLevel::Fail;
    }
    if p_global <= ALPHA {
        VerdictLevel::PassGlobal
    } else {
        VerdictLevel::PassRaw
    }
}

fn standard_caveats(cfg: &Config, kind: ExperimentKind) -> Vec<String> {
    let mut caveats = vec![
        "标的池若为手挑池存在幸存者偏差风险（见 DEVELOPMENT.md §6.15）；universe \
         模式的时点宇宙尚未接入 experiment。"
            .to_string(),
        "p_global 只对本系统 experiments/registry.jsonl 记录到的检验累计做 Bonferroni \
         （保守）校正，不追溯覆盖未经 `quantbrew experiment` 跑过的历史人工分析。"
            .to_string(),
    ];
    if cfg.walkforward.as_ref().map(|w| w.grid.len()).unwrap_or(0) == 1 {
        caveats.push(
            "网格只有一项：p_raw 与 p_raw_uncorrected 数值相等（本实验内部没有额外的\
             多重比较，真正的多重比较风险来自跨实验的历史累计，见 p_global）。"
                .to_string(),
        );
    }
    match kind {
        ExperimentKind::FactorGate => caveats.push(
            "通过本证据关（②）只代表该因子单独测试有效，不代表已过③组合关（与在役\
             因子相关性 <0.8 且组合 OOS 不劣于单因子）——见 DEVELOPMENT.md §6.19。"
                .to_string(),
        ),
        ExperimentKind::ParamScan => caveats.push(
            "训练窗选参本身有多重比较代价（DEVELOPMENT.md §6.18 实测：混选网格样本外 \
             常劣于单锚点直跑）——reality_check 的 p_corrected 已经把网格内选择计入，\
             但候选池设计（网格里放了哪些参数）本身的探索仍未计入 p_global。"
                .to_string(),
        ),
        ExperimentKind::StrategyGate => caveats.push(
            "strategy_gate 只编排前四关（管线/证据/组合/OOS），第五关（模拟盘实战\
             对账）不在本命令范围内——见 DEVELOPMENT.md §6.11 信任层级。"
                .to_string(),
        ),
    }
    caveats
}

// ---------------------------------------------------------------------------
// 终端渲染
// ---------------------------------------------------------------------------

fn render_verdict(v: &Verdict) -> String {
    let mut s = String::new();
    s.push_str("=== 实验台判决（quantbrew experiment，SPEC-M31-增量.md） ===\n");
    s.push_str(&format!(
        "kind={}  指纹={}  as_of={}  第 {} 次检验（本系统全史，cached={}）\n",
        v.kind.as_str(),
        v.fingerprint,
        v.as_of,
        v.test_index,
        v.cached
    ));
    s.push_str(&format!("假设摘要：{}\n", v.hypothesis_summary));
    s.push_str(&format!(
        "P(超额>0)={:.1}%  超额年化(配对日线性)={:+.2}%  超额年化(复利口径)={:+.2}%  \
         OOS Sharpe={}  OOS回撤={:.2}%\n",
        v.core_metrics.p_excess_positive * 100.0,
        v.core_metrics.excess_annualized_paired_daily * 100.0,
        v.core_metrics.oos_excess_annualized * 100.0,
        opt_f64(v.core_metrics.oos_sharpe),
        v.core_metrics.oos_max_drawdown * 100.0,
    ));
    s.push_str(&format!(
        "基准同期：年化={:+.2}%  Sharpe={}  回撤={:.2}%\n",
        v.core_metrics.benchmark_annualized_return * 100.0,
        opt_f64(v.core_metrics.benchmark_sharpe),
        v.core_metrics.benchmark_max_drawdown * 100.0,
    ));
    s.push_str(&format!(
        "获胜候选：grid[{}] {}（各窗口训练段实际选中比例 {:.1}%）\n",
        v.core_metrics.winning_grid_index,
        v.core_metrics.winning_params_summary,
        v.core_metrics.winner_selected_ratio * 100.0,
    ));
    s.push_str(&format!(
        "p_raw(本实验网格内已校正)={:.4}  p_raw_uncorrected={:.4}  p_global(全史 Bonferroni)={:.4}\n",
        v.p_raw, v.p_raw_uncorrected, v.p_global
    ));
    s.push_str(&format!("★★★ 判决：{} ★★★\n", v.level.label()));
    if !v.caveats.is_empty() {
        s.push_str("诚实警示：\n");
        for c in &v.caveats {
            s.push_str(&format!("  - {c}\n"));
        }
    }
    s
}

fn opt_f64(x: Option<f64>) -> String {
    match x {
        Some(v) => format!("{v:.4}"),
        None => "N/A".to_string(),
    }
}

// ---------------------------------------------------------------------------
// 主入口
// ---------------------------------------------------------------------------

/// `base_dir`：注册表/产物的根目录前缀（`<base_dir>/experiments/...`）——跟
/// `notify::set_cmd` 等既有命令同一个"不依赖 CWD、测试传临时目录"的模式
/// （main.rs 生产运行传 `Path::new(".")`）。
pub fn experiment_cmd(
    base_dir: &Path,
    hypothesis_path: &Path,
    out: &Path,
    force_rerun: bool,
    reason: Option<&str>,
    as_of_override: Option<NaiveDate>,
) -> anyhow::Result<()> {
    if force_rerun && reason.map(str::trim).unwrap_or("").is_empty() {
        anyhow::bail!(
            "--force-rerun 必须配合 --reason \"理由\"（SPEC-M31-增量.md §2：防止静默刷显著性，\
            重跑的理由要留痕入 experiments/registry.jsonl）"
        );
    }
    if !force_rerun && reason.is_some() {
        anyhow::bail!("--reason 只在配合 --force-rerun 时才有意义");
    }

    let cfg = config::load_config(hypothesis_path)
        .with_context(|| format!("加载假设规格 {} 失败", hypothesis_path.display()))?;
    validate::validate_hypothesis_spec(&cfg)
        .with_context(|| format!("假设规格校验失败: {}", hypothesis_path.display()))?;
    let kind = cfg.kind.expect("validate_hypothesis_spec 已确认存在");

    let files: BTreeMap<Symbol, PathBuf> = cfg
        .data
        .files
        .iter()
        .map(|(sym, path)| (Symbol::from(sym.clone()), path.clone()))
        .collect();
    let market_data_full =
        qb_data::load_market_data(&files, qb_data::CheckMode::Strict, cfg.data.sanity.as_ref())
            .with_context(|| {
                format!(
                    "加载行情数据失败（假设规格 {} 中声明的数据文件）",
                    hypothesis_path.display()
                )
            })?;
    let dates_full = market_data_full.dates();
    if dates_full.is_empty() {
        anyhow::bail!(
            "行情数据为空（假设规格 {} 未产出任何交易日）",
            hypothesis_path.display()
        );
    }
    let as_of = as_of_override.unwrap_or_else(|| *dates_full.last().expect("已确认非空"));

    let owned_benchmark_market_data_full = crate::backtest::load_benchmark_market_data_files_mode(
        &files,
        &cfg.benchmark,
        cfg.data.sanity.as_ref(),
    )?;
    let benchmark_market_data_full: &qb_data::MarketData = owned_benchmark_market_data_full
        .as_ref()
        .unwrap_or(&market_data_full);

    // SPEC §2：数据集指纹覆盖标的池全集（`data.files` 的 key 集合，不是当天恰好有
    // bar 的那几个），累积到 `as_of`——`paper::compute_fingerprint` 内部自己按
    // `date <= as_of` 过滤，这里直接喂未切片的 `market_data_full`。
    let pool: BTreeSet<Symbol> = files.keys().cloned().collect();
    let dataset_fingerprint = crate::paper::compute_fingerprint(&market_data_full, &pool, as_of);
    let fingerprint = compute_hypothesis_fingerprint(&cfg, &dataset_fingerprint);
    let hypothesis_summary = summarize_hypothesis(&cfg, kind);

    let existing_records = read_registry(base_dir)?;
    let cache_hit = existing_records
        .iter()
        .rev()
        .find(|r| r.verdict.fingerprint == fingerprint);

    if let Some(hit) = cache_hit
        && !force_rerun
    {
        let mut cached_verdict = hit.verdict.clone();
        cached_verdict.cached = true;
        write_out(out, &cached_verdict)?;
        println!("{}", render_verdict(&cached_verdict));
        println!(
            "（指纹命中注册表，直接返回归档判决，未重跑；如需强制重跑用 --force-rerun --reason \"...\"）"
        );
        return Ok(());
    }

    // 走到这里：全新指纹，或者 --force-rerun 显式要求重跑（此时 `reason` 一定
    // 非空，上面已经校验过）。
    let market_data =
        market_data_full.slice_by_date_range(*dates_full.first().expect("已确认非空"), as_of);
    let benchmark_dates_full = benchmark_market_data_full.dates();
    let benchmark_market_data = benchmark_market_data_full.slice_by_date_range(
        *benchmark_dates_full
            .first()
            .expect("基准市场数据不应为空（validate_benchmark_symbol 已确认标的存在）"),
        as_of,
    );

    let report =
        walkforward::compute_walkforward_report(&cfg, &market_data, &benchmark_market_data)
            .with_context(|| format!("跑 walk-forward 失败: {}", hypothesis_path.display()))?;

    let sig = report.significance.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "显著性检验未产出结果（OOS 与基准同期的日收益率序列长度不一致，罕见边界情形）"
        )
    })?;
    let rc = report
        .reality_check
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("多重检验校正未产出结果（同上，罕见边界情形）"))?;

    let winner_selected_ratio = report
        .param_stability
        .iter()
        .find(|p| p.grid_index == rc.best_candidate_index)
        .map(|p| p.selected_ratio)
        .unwrap_or(0.0);

    let core_metrics = CoreMetrics {
        p_excess_positive: sig.p_excess_positive,
        oos_excess_annualized: report.oos_metrics.annualized_return
            - report.benchmark_oos_metrics.annualized_return,
        excess_annualized_paired_daily: sig.point_annualized_excess,
        oos_sharpe: report.oos_metrics.sharpe,
        oos_max_drawdown: report.oos_metrics.max_drawdown,
        benchmark_annualized_return: report.benchmark_oos_metrics.annualized_return,
        benchmark_sharpe: report.benchmark_oos_metrics.sharpe,
        benchmark_max_drawdown: report.benchmark_oos_metrics.max_drawdown,
        winner_selected_ratio,
        winning_grid_index: rc.best_candidate_index,
        winning_params_summary: library::summarize_params(
            &cfg.walkforward.as_ref().unwrap().grid[rc.best_candidate_index],
        ),
    };

    let p_raw = rc.p_corrected;
    let p_raw_uncorrected = rc.p_uncorrected;
    // SPEC §3："每次实验的原始 p 值/检验数入账"：这次是全史第几次真实检验，就是
    // 账本里已有的行数（不含本次）+1——冻结写入，不随账本未来变长而回溯改变。
    let test_index = existing_records.len() + 1;
    let p_global = bonferroni_p_global(p_raw, test_index);
    let level = classify(core_metrics.p_excess_positive, p_global);
    let caveats = standard_caveats(&cfg, kind);

    let artifacts_dir_path = artifacts_dir(base_dir);
    std::fs::create_dir_all(&artifacts_dir_path)
        .with_context(|| format!("创建产物目录 {} 失败", artifacts_dir_path.display()))?;
    let artifact_path = artifacts_dir_path.join(format!("{fingerprint}_{test_index}.json"));
    let report_json =
        serde_json::to_string_pretty(&report).context("序列化 walk-forward 报告失败")?;
    std::fs::write(&artifact_path, &report_json)
        .with_context(|| format!("写入产物 {} 失败", artifact_path.display()))?;

    let verdict = Verdict {
        fingerprint: fingerprint.clone(),
        kind,
        hypothesis_summary,
        as_of,
        test_index,
        core_metrics,
        p_raw,
        p_raw_uncorrected,
        p_global,
        level,
        caveats,
        artifact_path,
        cached: false,
    };

    append_registry(
        base_dir,
        &RegistryRecord {
            reason: reason.map(str::to_string),
            verdict: verdict.clone(),
        },
    )?;

    write_out(out, &verdict)?;
    println!("{}", render_verdict(&verdict));
    println!("判决已写入: {}", out.display());
    println!("注册表: {}", registry_path(base_dir).display());

    Ok(())
}

fn write_out(out: &Path, verdict: &Verdict) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(verdict).context("序列化判决 JSON 失败")?;
    std::fs::write(out, &json).with_context(|| format!("写入判决 {} 失败", out.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- p_global（Bonferroni）单调性：SPEC-M31-增量.md §6 ----
    //
    // SPEC §6 原文写的是"p_global 随检验数单调不增"，但 §3 给出的公式
    // （`min(1, p_raw × test_index)`）以及该功能存在的理由（"让'碰巧显著'的代价
    // 随历史可见"——检验数越多，全局显著性应该越难达到，不是越容易）都要求 p_global
    // 随 test_index 单调**不减**（non-decreasing），跟 §6 那一个字面表述矛盾。这不是
    // "冲突停工"级别的问题（同一份文档内部一条公式 + 一条设计意图 vs 一个形容词，
    // 权重明显偏向前者），这里按公式实现并在测试里断言数学上唯一自洽的方向；
    // 已在回报里向协调者标注这处文档表述待修（大概率是"不增"应为"不减"的笔误）。
    #[test]
    fn bonferroni_p_global_is_non_decreasing_in_test_index() {
        let p_raw = 0.05;
        let mut prev = bonferroni_p_global(p_raw, 1);
        for n in 2..=50usize {
            let cur = bonferroni_p_global(p_raw, n);
            assert!(
                cur >= prev,
                "p_global 应该随 test_index 单调不减：n={n} 处 {cur} < 上一步 {prev}"
            );
            prev = cur;
        }
    }

    #[test]
    fn bonferroni_p_global_never_smaller_than_p_raw() {
        for n in 1..=1000usize {
            let p_global = bonferroni_p_global(0.03, n);
            assert!(
                p_global >= 0.03 - 1e-12,
                "校正只应让 p 变大或持平，n={n} 处 p_global={p_global} < p_raw"
            );
        }
    }

    #[test]
    fn bonferroni_p_global_clamps_at_one() {
        assert_eq!(bonferroni_p_global(0.5, 1000), 1.0);
        assert_eq!(bonferroni_p_global(1.0, 1), 1.0);
    }

    // ---- 判决分级：pass_global 必须是 pass_raw 的严格加强 ----

    #[test]
    fn classify_pass_global_implies_pass_raw_conditions() {
        // 核心指标过线 + p_global 过线 -> pass_global。
        assert_eq!(classify(0.815, 0.05), VerdictLevel::PassGlobal);
        // 核心指标过线，但 p_global 没过线（amihud 回归锚点的真实数字：0.815 / 0.168）
        // -> pass_raw，不是 pass_global——这正是 §6.21 人工判决"通过证据关②，但
        // reality_check/Bonferroni 均未过"的机器编码。
        assert_eq!(classify(0.815, 0.168), VerdictLevel::PassRaw);
        // 核心指标没过线（哪怕 p_global 很小）-> fail：pass_global 不能绕过 pass_raw
        // 的必要条件，两级必须是嵌套关系（SPEC §3："pass_raw 必要，pass_global 加权
        // 说明"）。
        assert_eq!(classify(0.5, 0.001), VerdictLevel::Fail);
    }

    #[test]
    fn classify_boundary_values() {
        use crate::evaluate::TIER_WATCH_P_MIN;
        assert_eq!(classify(TIER_WATCH_P_MIN, 1.0), VerdictLevel::PassRaw);
        assert_eq!(classify(TIER_WATCH_P_MIN - 1e-9, 0.01), VerdictLevel::Fail);
        assert_eq!(classify(0.9, ALPHA), VerdictLevel::PassGlobal);
        assert_eq!(classify(0.9, ALPHA + 1e-9), VerdictLevel::PassRaw);
    }

    // ---- 指纹稳定性（SPEC §6）：字段重排/等价规格 -> 同指纹 ----

    /// 一份合法的 factor_gate 假设规格，`grid`/`benchmark`/顶层块的书写顺序跟
    /// `configs/experiment_amihud_gate2.toml` 刻意不同（`[significance]` 挪到最前、
    /// `[cost]` 在 `[engine]` 前面、`StrategyConfig` 内部字段顺序也打乱）——TOML 表/
    /// 键本身没有顺序语义，但这里故意写得跟"正常"顺序不一样，用来验证指纹真的不
    /// 依赖书写顺序或 struct 字段声明顺序（CLAUDE.md 禁令 3）。
    const HYPOTHESIS_TOML_A: &str = r#"
kind = "factor_gate"

[significance]
bootstrap_seed = 42
bootstrap_samples = 200

[cost]
stamp_bps = 5.0
commission_bps = 2.5
min_commission = 5.0

[engine]
rules = "ashare"
initial_cash = 1000000.0
slippage_bps = 2.0

[data]
files = { "600519" = "data/ashare/600519_daily.csv", "510300" = "data/ashare/510300_daily.csv" }

[benchmark]
symbol = "510300"
kind = "buy_and_hold"
weight = 1.0

[walkforward]
metric = "sharpe"
train_days = 126
test_days = 21
warmup_days = 25

[[walkforward.grid]]
weight = 0.95
kind = "factor_combo"
rank_buffer = 2
rebalance_days = 20
top_k = 1
[[walkforward.grid.factors]]
weight = 1.0
name = "amihud_illiq"
lookback = 20
"#;

    /// 跟 `HYPOTHESIS_TOML_A` 语义完全等价的同一份假设，顶层块顺序 + 每个表内部的
    /// 键顺序都换了一遍（`[data]` 挪到最前，`[walkforward.grid]` 字段全部倒序）。
    const HYPOTHESIS_TOML_B: &str = r#"
kind = "factor_gate"

[data]
files = { "510300" = "data/ashare/510300_daily.csv", "600519" = "data/ashare/600519_daily.csv" }

[walkforward]
warmup_days = 25
test_days = 21
train_days = 126
metric = "sharpe"

[[walkforward.grid]]
top_k = 1
rebalance_days = 20
rank_buffer = 2
kind = "factor_combo"
weight = 0.95
[[walkforward.grid.factors]]
lookback = 20
name = "amihud_illiq"
weight = 1.0

[benchmark]
weight = 1.0
kind = "buy_and_hold"
symbol = "510300"

[engine]
slippage_bps = 2.0
initial_cash = 1000000.0
rules = "ashare"

[cost]
min_commission = 5.0
commission_bps = 2.5
stamp_bps = 5.0

[significance]
bootstrap_samples = 200
bootstrap_seed = 42
"#;

    fn parse(text: &str) -> Config {
        toml::from_str(text).expect("测试用假设规格应该总能解析成功")
    }

    #[test]
    fn fingerprint_is_stable_under_field_and_table_reordering() {
        let a = parse(HYPOTHESIS_TOML_A);
        let b = parse(HYPOTHESIS_TOML_B);
        let fp_a = compute_hypothesis_fingerprint(&a, "dataset-fp-fixed");
        let fp_b = compute_hypothesis_fingerprint(&b, "dataset-fp-fixed");
        assert_eq!(
            fp_a, fp_b,
            "语义等价、只是书写顺序不同的两份假设规格必须得到同一个指纹"
        );
    }

    #[test]
    fn fingerprint_is_stable_across_repeated_calls() {
        let a = parse(HYPOTHESIS_TOML_A);
        let fp1 = compute_hypothesis_fingerprint(&a, "dataset-fp-fixed");
        let fp2 = compute_hypothesis_fingerprint(&a, "dataset-fp-fixed");
        assert_eq!(fp1, fp2);
    }

    #[test]
    fn fingerprint_changes_when_a_semantic_field_changes() {
        let a = parse(HYPOTHESIS_TOML_A);
        let mut b = parse(HYPOTHESIS_TOML_A);
        b.walkforward.as_mut().unwrap().grid[0].weight = Some(0.50); // 语义真的变了
        let fp_a = compute_hypothesis_fingerprint(&a, "dataset-fp-fixed");
        let fp_b = compute_hypothesis_fingerprint(&b, "dataset-fp-fixed");
        assert_ne!(fp_a, fp_b, "网格候选参数真的变了，指纹必须跟着变");
    }

    #[test]
    fn fingerprint_changes_when_dataset_fingerprint_changes() {
        let a = parse(HYPOTHESIS_TOML_A);
        let fp_1 = compute_hypothesis_fingerprint(&a, "dataset-fp-fixed");
        let fp_2 = compute_hypothesis_fingerprint(&a, "dataset-fp-different");
        assert_ne!(
            fp_1, fp_2,
            "同一份假设规格喂不同的数据集指纹（比如数据更新过），最终指纹必须跟着变——\
            这才能让 --as-of 换成更晚一天时自然触发重跑，而不是命中一份用旧数据算出的\
            归档判决"
        );
    }

    #[test]
    fn fingerprint_differs_across_experiment_kinds_otherwise_identical() {
        let mut a = parse(HYPOTHESIS_TOML_A);
        let mut b = parse(HYPOTHESIS_TOML_A);
        a.kind = Some(ExperimentKind::FactorGate);
        b.kind = Some(ExperimentKind::StrategyGate);
        let fp_a = compute_hypothesis_fingerprint(&a, "dataset-fp-fixed");
        let fp_b = compute_hypothesis_fingerprint(&b, "dataset-fp-fixed");
        assert_ne!(
            fp_a, fp_b,
            "同一份 walkforward 配置形状，kind 不同代表不同的假设，指纹不能撞在一起"
        );
    }
}
