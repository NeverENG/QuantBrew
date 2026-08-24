use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Context;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct Config {
    /// `quantbrew experiment` 需要（SPEC-M31-增量.md §1）；`run`/`walkforward`/`paper`
    /// 不需要——跟 `[walkforward]`/`[paper]` 同样的"整段（这里是单个标量字段）可选、
    /// 只有对应命令要求它存在"模式。一份"假设规格"在字段形状上就是一份完整的
    /// `Config`（`[data]`/`[engine]`/`[cost]`/`[benchmark]`/`[walkforward]`/
    /// `[significance]` 等），额外多这一个顶层标量区分"这是被测的假设，以及测的
    /// 是哪一类"——不为假设规格另开一套 TOML 形状（否则 `quantbrew experiment` 就要
    /// 自己维护一份平行的解析/校验逻辑，`run`/`walkforward` 已经验证过的字段
    /// 语义又要在第二个地方重新过一遍，属于本项目要清除的那种"两条装配路径悄悄
    /// 分叉"风险）。
    #[serde(default)]
    pub kind: Option<ExperimentKind>,
    pub data: DataConfig,
    pub engine: EngineConfig,
    pub cost: CostConfig,
    /// `quantbrew run` 需要；`quantbrew walkforward` 不需要（候选参数全部来自
    /// `[[walkforward.grid]]`），所以是可选的（SPEC-M4-增量.md）。
    #[serde(default)]
    pub strategy: Option<StrategyConfig>,
    pub benchmark: StrategyConfig,
    /// `quantbrew walkforward` 需要；`quantbrew run` 不需要。
    #[serde(default)]
    pub walkforward: Option<WalkForwardConfig>,
    /// 风控叠加层（SPEC-M5-增量.md §3）：整段可选，缺省 = 无叠加层（零回归）。同时
    /// 作用于 `[strategy]` 与 `[benchmark]`（乃至 walk-forward 的网格候选/对照）——
    /// "策略无关"是这一层的设计原则，不挂在某个具体策略配置块下面，而是跟
    /// `[strategy]`/`[benchmark]` 同级的独立配置段。
    #[serde(default)]
    pub risk: Option<RiskConfig>,
    /// `quantbrew paper` 需要（SPEC-M6-增量.md §2）；`run`/`walkforward` 不需要——跟
    /// `[walkforward]` 同样的"整段可选、只有对应命令要求它存在"模式（见 `validate.rs`
    /// 的 `validate_paper_config`）。挂在跟 `[strategy]`/`[risk]` 同级的独立配置段，
    /// 因为 `quantbrew paper` 复用的是既有 `[strategy]`/`[benchmark]`/`[risk]` 装配
    /// （`run_backtest` 唯一装配入口），`[paper]` 只补"起点日期 + 台账目录"这两项
    /// paper 特有的信息，不重复定义策略/风控字段。
    #[serde(default)]
    pub paper: Option<PaperConfig>,
    /// 统计显著性检验（SPEC-M7-增量.md）：整段可选，缺省 = 不计算、不输出（零回归——
    /// `run`/`walkforward` 的既有输出逐字节不变）。同 `[risk]`/`[paper]` 的模式：只有
    /// 显式写了这一段，`quantbrew run`/`walkforward` 才会在报告里追加"显著性"小节。
    #[serde(default)]
    pub significance: Option<SignificanceConfig>,
    /// 止损/止盈退出插槽（SPEC-M24-增量.md §3/§8）：整段可选，缺省 = 无插槽（零回归）。
    /// 跟 `[risk]` 同样"策略无关"的独立配置段，不挂在 `[strategy]` 下面——责任链里
    /// `ExitOverlay` 是继 `RiskOverlay` 之后的第二环，链序固定，见
    /// `qb_engine::overlay`。
    #[serde(default)]
    pub exit: Option<ExitConfig>,
}

/// `[significance]` 配置段（SPEC-M7-增量.md §1/§3）。两个字段都可选，各自有缺省值——
/// 写 `[significance]`（空表）就等价于用默认的 2000 次重采样 + 种子 42。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SignificanceConfig {
    /// bootstrap 重采样次数，`[200, 100000]`（SPEC-M7-增量.md §3）。默认 2000。
    #[serde(default = "default_bootstrap_samples")]
    pub bootstrap_samples: usize,
    /// LCG 种子（确定性红线：同配置必须逐字节同输出）。默认 42。
    #[serde(default = "default_bootstrap_seed")]
    pub bootstrap_seed: u64,
}

fn default_bootstrap_samples() -> usize {
    crate::significance::DEFAULT_BOOTSTRAP_SAMPLES
}

fn default_bootstrap_seed() -> u64 {
    crate::significance::DEFAULT_BOOTSTRAP_SEED
}

/// `[paper]` 配置段（SPEC-M6-增量.md §2）。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PaperConfig {
    /// 模拟盘起点日期（"每日重跑"的固定起点，不是"今天往前推 N 天"）。跟
    /// `quantbrew run` 的既有装配路径完全一致地从这一天开始交易——`trade_start_date`
    /// 恒传 `None`（不是"预热"语义），因为切片本身就是从 `inception_date` 开始的
    /// （`MarketData::slice_by_date_range(inception_date, as_of)`），没有历史可"预热"。
    pub inception_date: NaiveDate,
    /// 台账目录：`ledger_dir/ledger.jsonl`（+ `--rebase` 时的 `ledger.jsonl.bak`）。
    /// 相对路径相对于当前工作目录（跟 `[data.files]` 同一约定），不相对于配置文件
    /// 所在目录。
    pub ledger_dir: PathBuf,
}

/// `[data].mode`（SPEC-M26-增量.md §4/§7/§8 阶段1）：`Files`（缺省，现状零回归）=
/// `[data.files]` 手写 symbol->CSV 映射；`Universe` = 按 QuantScout 清单目录 +
/// 本地日线目录动态装配标的池（5000+ 标的规模，不再手写 files 映射）。
///
/// `DATA_MODE_NAMES` 是 `quantbrew schema` 输出里 `data.mode.enum` 的权威来源
/// （绑定测试见 `schema.rs`），新增变体时两处一起改。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DataMode {
    #[default]
    Files,
    Universe,
}

// `#[allow(dead_code)]`：这个常量唯一的消费点是 `schema.rs` 的
// `schema_bounds_match_validation_consts` 绑定测试（`#[cfg(test)]`）——运行期的合法性
// 由 `serde` 对 `DataMode` 枚举的反序列化本身保证（非法字符串在 TOML 解析阶段就会
// 报错，不需要再有一处运行时 `if !DATA_MODE_NAMES.contains(..)` 检查，那样反而是
// 重复校验）。`qb-cli` 是二进制 crate，`dead_code` lint 不认为 `pub` 常量天然有外部
// 消费者，`cfg(test)` 之外的编译单元（`cargo build`/`clippy` 不带 `--all-targets` 时的
// bin target）看不到测试模块，会误报"从未使用"。
#[allow(dead_code)]
pub const DATA_MODE_NAMES: [&str; 2] = ["files", "universe"];

/// `quantbrew experiment` 的假设种类（SPEC-M31-增量.md §1）：
/// - `factor_gate`：单因子证据关（对应 DEVELOPMENT.md §6.19 三关制的②）——网格
///   恰好一项，且这一项恰好一个因子（`crate::experiment::validate_hypothesis_spec`
///   校验，不在这里，因为需要看 `[walkforward].grid` 才能判断形状，这个枚举本身
///   只是标签）。
/// - `param_scan`：有界参数扫描——网格 2~10 项。
/// - `strategy_gate`：完整候选（"五关"前四关，见 DEVELOPMENT.md §6.11/§6.15）——
///   网格恰好一项，代表一份完整策略参数（可以带 `[risk]`/`[exit]` 叠加层）。
///
/// 三种 kind 复用同一条编排路径（`walkforward::compute_walkforward_report`），
/// 差异只在网格形状的结构性校验，不引入新的统计方法（SPEC-M31-增量.md §5 边界）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExperimentKind {
    FactorGate,
    ParamScan,
    StrategyGate,
}

impl ExperimentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ExperimentKind::FactorGate => "factor_gate",
            ExperimentKind::ParamScan => "param_scan",
            ExperimentKind::StrategyGate => "strategy_gate",
        }
    }
}

/// universe 模式下对照A（基准）默认标的（SPEC-M26-增量.md §5 协调者裁决：全市场规模
/// 下 `EqualWeightHold(N=全市场)` 失真——5000 标的×100万本金，每标的分不到 200 元，
/// 对照A会退化成事实上的持币——改用宽基指数 ETF 510300 买入持有）。这是 SPEC 原文
/// 指名的默认标的，不是可配置项：universe 模式下 `[benchmark]` 恒定对这一个标的
/// （从 `data.data_dir` 按 `{symbol}_daily.csv` 约定单独加载一份"只含这一个标的"的
/// `MarketData`，不复用策略侧的全宇宙 `MarketData`——否则 `buy_and_hold` 会对
/// ctx.bars 里出现的*每个*标的都发一次买入信号，SPEC §6 澄清的既有语义，在全宇宙
/// 场景下等价于"买光整个市场"）。装配逻辑见 `main.rs::run_cmd`。
pub const UNIVERSE_DEFAULT_BENCHMARK_SYMBOL: &str = "510300";

#[derive(Debug, Deserialize)]
pub struct DataConfig {
    #[serde(default)]
    pub mode: DataMode,
    /// symbol -> csv 路径。`mode = "files"`（缺省）时必填；`mode = "universe"` 时
    /// 忽略（留空，`validate_common` 不会因为它是空的而报错）。
    #[serde(default)]
    pub files: BTreeMap<String, PathBuf>,
    /// `mode = "universe"` 必填：日线目录（`{symbol}_daily.csv` 命名约定，跟
    /// `[data.files]` 里单个标的的文件命名是同一套约定）。`mode = "files"` 时忽略。
    #[serde(default)]
    pub data_dir: Option<PathBuf>,
    /// `mode = "universe"` 时二选一之一（跟 `history_manifest_dir` 互斥，见该字段
    /// 文档）：清单快照目录（沿用 QuantScout `YYYY-MM-DD.csv` 归档命名约定），只取
    /// *文件名最新*的一份，套用到数据集的整个历史区间（SPEC-M26-增量.md §8 阶段1
    /// 简化，如实披露入场前视偏差，不是"点位重构"）。`mode = "files"` 时忽略。
    #[serde(default)]
    pub universe_manifest_dir: Option<PathBuf>,
    /// `mode = "universe"` 时二选一之一（跟 `universe_manifest_dir` 互斥，见
    /// `validate::validate_common`）：清单快照*目录*，但消费的是目录里*全部*
    /// `YYYY-MM-DD.csv` 月度清单快照（QuantScout 历史宇宙生成工具产出，本仓库真实
    /// 数据 141 份，2015-01~2026-08），逐回测日取"≤该日最近的一份月度清单"确定当日
    /// 成员（SPEC-M26-增量.md §8 阶段3：逐清单时点解析，覆盖 2015-01 起的全部历史
    /// 区间，不再只对"最新快照日之后"这一小段消除入场前视偏差）。跟
    /// `universe_manifest_dir` 语义/命名约定完全一样（同一套 QuantScout 归档格式），
    /// 只是消费方式从"挑一份"变成"全都要"——两者是同一种数据的两种装配策略，不能
    /// 同时设置（`validate_common` 结构化拒绝，避免"两条路径都能装配、悄悄选一个"
    /// 的歧义）。**没有解决**退市幸存者偏差，见 SPEC-M26-增量.md §2，披露边界跟
    /// `universe_manifest_dir` 完全一样。`mode = "files"` 时忽略。
    #[serde(default)]
    pub history_manifest_dir: Option<PathBuf>,
    /// SPEC-M2 §2 锚点质检，`[data.sanity]`，可选（不写则跳过锚点质检）。
    #[serde(default)]
    pub sanity: Option<qb_data::SanityConfig>,
}

#[derive(Debug, Deserialize)]
pub struct EngineConfig {
    pub initial_cash: f64,
    /// "ashare" | "crypto"（SPEC §7）。
    pub rules: String,
    #[serde(default)]
    pub slippage_bps: f64,
    /// 闲置现金收益建模（M25，用户裁决"可以优化"）：现金按日利率计息，
    /// `daily = cash × (annual_pct/100) / 252`（年化转日化用 252 交易日约定，跟
    /// `qb_report` 计算年化收益/Sharpe 用的是同一惯例）。只对正现金计息。缺省
    /// `None` = 不计息，等价于显式配 `0.0`——现状零回归。合法范围 `[0, 20]`（含），
    /// 校验见 `crate::validate`：防止手滑把百分比意图（如"1.5%"）打成十进制小数
    /// （如误填 `150`）。
    #[serde(default)]
    pub cash_yield_annual_pct: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct CostConfig {
    pub commission_bps: f64,
    pub min_commission: f64,
    #[serde(default)]
    pub stamp_bps: f64,
    /// M19 冲击滑点系数，可选——缺省 0.0，等价于不启用（`qb_engine::ImpactConfig`
    /// 的 `Default`，见该结构体文档）。
    #[serde(default)]
    pub impact_k: f64,
    /// 冲击滑点封顶（bps），可选——缺省 `None`（不封顶）。`validate::validate_config`
    /// 要求 `impact_k > 0.0` 时必须显式给出这项，见该函数文档。
    #[serde(default)]
    pub impact_cap_bps: Option<f64>,
}

/// `Clone + Serialize`：策略库（SPEC-M3-增量.md §3.5-A）要把这个结构体序列化去算参数
/// 指纹、也要把它整个存进 index.jsonl 的 `params` 字段，所以需要能克隆、能序列化。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StrategyConfig {
    /// "sma_cross" | "buy_and_hold" | "cs_momentum" | "equal_weight_hold" |
    /// "factor_combo" | "mean_reversion" | "fixed_weight"。
    pub kind: String,
    #[serde(default)]
    pub fast: Option<usize>,
    #[serde(default)]
    pub slow: Option<usize>,
    #[serde(default)]
    pub weight: Option<f64>,
    /// 仅 `cs_momentum`/`mean_reversion` 需要（SPEC-M3-增量.md §3.1、SPEC-M8-增量.md §2）；
    /// `factor_combo` 复用同一个字段名（SPEC-M5-增量.md §2 的示例配置：`kind=
    /// "factor_combo"` 也有顶层的 `top_k`/`rebalance_days`/`weight`，跟 `cs_momentum`
    /// 共用字段，不重复定义）——三种策略各自要求的下界不同（cs_momentum>=2，
    /// factor_combo 由具体因子决定，mean_reversion>=5），加载期分别校验。
    #[serde(default)]
    pub lookback: Option<usize>,
    #[serde(default)]
    pub top_k: Option<usize>,
    #[serde(default)]
    pub rebalance_days: Option<usize>,
    /// 仅 `factor_combo` 需要（SPEC-M5-增量.md §2）：`[[strategy.factors]]` 数组。
    #[serde(default)]
    pub factors: Option<Vec<FactorEntryConfig>>,
    /// 仅 `mean_reversion` 需要（SPEC-M8-增量.md §2）：z <= entry_z 时建仓（超卖）。
    #[serde(default)]
    pub entry_z: Option<f64>,
    /// 仅 `mean_reversion` 需要（SPEC-M8-增量.md §2）：z >= exit_z 时清仓（回归离场）。
    #[serde(default)]
    pub exit_z: Option<f64>,
    /// 仅 `cs_momentum`/`factor_combo` 需要（SPEC-M9-增量.md §1）：排名缓冲带宽度，
    /// 缺省 0（现行为——离场线等于入场线 top_k，零回归）。已持仓标的跌出 top_k 后，
    /// 只要名次仍在 top_(top_k+rank_buffer) 内就继续持有。
    #[serde(default)]
    pub rank_buffer: Option<usize>,
    /// 仅 `cs_momentum`/`factor_combo` 需要（SPEC-M9-增量.md §1）：新建仓位最短持有
    /// 交易日数，缺省 0（不限制，零回归）。
    #[serde(default)]
    pub min_hold_days: Option<usize>,
    /// 仅 `cs_momentum`/`factor_combo` 需要（SPEC-M23-增量.md §5）：仓位算法种类，
    /// "equal_weight" | "inverse_volatility"，缺省等权（零回归）——见
    /// `qb_strategies::{SizingKind, parse_sizing_kind}`。
    #[serde(default)]
    pub sizing_kind: Option<String>,
    /// 仅 `sizing_kind = "inverse_volatility"` 需要（SPEC-M23-增量.md §5）：波动率
    /// 估计窗口（日收益率样本数）。
    #[serde(default)]
    pub sizing_lookback: Option<usize>,
    /// 仅 `[benchmark]` 且 `data.mode = "files"` 时有意义（#26 amihud 复测任务书
    /// 第一步）：设置后，基准单独装配一份"只含这一个标的"的 `MarketData` 跑
    /// `buy_and_hold`，不再复用策略侧的（可能是多标的的）market data——跟 universe
    /// 模式下 `UNIVERSE_DEFAULT_BENCHMARK_SYMBOL` 的单标的基准装配是同一个思路（见
    /// `main.rs`/`walkforward.rs` 的 `benchmark_market_data` 构造，复用
    /// `backtest::load_single_symbol_market_data`）。原因：`BuyAndHold`/
    /// `EqualWeightHold` 这类策略对 `ctx.bars` 里出现的*每个*标的都会发信号
    /// （SPEC §6 澄清的既有语义），基准如果复用策略侧的多标的 market data 就会变成
    /// "买光整个池子"而不是"买这一个指定标的"。未设置（`None`，缺省）时 = 现状零
    /// 回归：基准仍与策略共用同一份 market data。设置时 `kind` 必须是
    /// `"buy_and_hold"`（校验见 `validate::validate_common`）；`data.mode =
    /// "universe"` 下不支持这个字段（那边已经有自己的单标的基准装配，见
    /// `UNIVERSE_DEFAULT_BENCHMARK_SYMBOL`），且这个标的必须是 `[data.files]` 里已
    /// 声明过的品种之一。
    #[serde(default)]
    pub symbol: Option<String>,
    /// 仅 `fixed_weight` 需要（SPEC-M29-增量.md §1）：`symbol -> 目标权重` 表
    /// （`targets = { "518880" = 0.25, ... }`）。权重和必须 ∈ (0, 1.0]（余量为现金），
    /// 每个标的必须已在 `[data.files]` 声明过——两者都在加载期校验
    /// （`qb_strategies::validate_fixed_weight` 管权重和/个体权重/rebalance_days，
    /// "targets ⊆ data.files" 这条跨字段规则在 `qb-cli::validate::build_strategy`
    /// 里检查，因为只有那里才能同时看到 `StrategyConfig` 和完整的 `data.files`）。
    #[serde(default)]
    pub targets: Option<BTreeMap<String, f64>>,
}

/// `[[strategy.factors]]` 的一项（SPEC-M5-增量.md §2）：`name` ∈ 因子注册表
/// （momentum/reversal/low_volatility）、`lookback` 该因子自己的回看窗口、`weight`
/// 该因子在综合分里的线性权重（不要求归一，见 `qb_strategies::validate_factor_combo`
/// 文档注释）。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FactorEntryConfig {
    pub name: String,
    pub lookback: usize,
    pub weight: f64,
}

/// `[risk]` 配置段（SPEC-M5-增量.md §3）：三项独立可选。`Option` 字段之间没有强制
/// 关联的 serde 结构（如"必须成对出现"），成对校验放在 `qb-cli::validate`。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RiskConfig {
    #[serde(default)]
    pub max_drawdown: Option<f64>,
    #[serde(default)]
    pub cooldown_days: Option<usize>,
    #[serde(default)]
    pub vol_target_annual: Option<f64>,
    #[serde(default)]
    pub vol_lookback: Option<usize>,
    #[serde(default)]
    pub max_position_weight: Option<f64>,
    /// coordinator 裁决（M5 收尾）：`[risk]` 默认只作用于 `[strategy]`，不作用于
    /// `[benchmark]`——基准的存在意义是"什么都不做的参照系"，被熔断后永久空仓
    /// （`equal_weight_hold`/`buy_and_hold` 这类一次性策略清仓后再也不会重新入场）
    /// 会让基准失去可比性。显式设 `true` 时恢复"两侧同风控"（适用于"同风控条件下
    /// 策略 vs 等权"的公平对比场景）。默认 `false`，不改变默认行为即为零回归。
    #[serde(default)]
    pub apply_to_benchmark: bool,
}

/// `[exit]` 配置段（SPEC-M24-增量.md §3/§8）：三类规则独立可选，没有"成对字段"关系
/// （每类规则各自只有一个数值参数，不像 `[risk]` 的 `max_drawdown`/`cooldown_days`
/// 需要成对校验）。`apply_to_benchmark` 跟 `[risk]` 同一个理由：默认只作用于
/// `[strategy]`，基准的存在意义是"什么都不做的参照系"。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ExitConfig {
    /// "low"（缺省，贴近盘中止损单语义）| "close"（更保守的可配置选项）。
    #[serde(default)]
    pub trigger: Option<String>,
    #[serde(default)]
    pub stop_loss_pct: Option<f64>,
    #[serde(default)]
    pub trailing_stop_pct: Option<f64>,
    #[serde(default)]
    pub time_stop_days: Option<usize>,
    /// 再入场冷静期（交易日），缺省 0 = 清仓后可立即重新入场。
    #[serde(default)]
    pub exit_cooldown_days: usize,
    #[serde(default)]
    pub apply_to_benchmark: bool,
}

/// `[walkforward]` 配置段（SPEC-M4-增量.md §1）。`grid` 里每一项复用 [`StrategyConfig`]
/// 的形状——"每项是一份完整策略参数"，跟 `[strategy]`/`[benchmark]` 用的是同一个类型，
/// 不为网格单独定义新类型。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WalkForwardConfig {
    pub train_days: usize,
    pub test_days: usize,
    /// "sharpe" | "calmar" | "total_return"：训练窗内选参依据。
    pub metric: String,
    pub grid: Vec<StrategyConfig>,
    /// 指标预热天数（SPEC-M4-增量.md §5）：每个训练/测试窗的切片向前多取这么多根 bar
    /// 只喂策略/算子、不产生交易，让长 lookback 的候选在窗口"正式开始"时已经有足够
    /// 历史可以打分。必须 `>= 网格中最大 lookback + 5`（校验见 `validate.rs`，错误信息
    /// 会给出这个建议值）。
    pub warmup_days: usize,
    /// M19：训练窗尾与测试窗头之间空出的交易日数（隔离带，防渗漏）。可选，缺省 0 =
    /// 现状（不空出，零回归）——见 `walkforward::split_windows` 的文档。
    #[serde(default)]
    pub embargo_days: usize,
}

/// SPEC-M5.5-打磨.md §4（错误信息巡检）：这两条 `map_err` 是"文件不存在"/"TOML 语法
/// 或字段类型错误"这两类高频错误的唯一入口，各自都补了"下一步建议"——前者提醒检查
/// 相对路径是不是相对于当前工作目录（这是最常见的踩坑点：从仓库根目录之外的地方
/// 运行 `quantbrew`），后者指向 `quantbrew schema`/`configs/TEMPLATE-注释版.toml`
/// （`toml` crate 自己的报错已经很清楚地指出行号/列号/期望类型，这里只是在那基础上
/// 补一句"接下来去哪查字段定义"）。
pub fn load_config(path: &std::path::Path) -> anyhow::Result<Config> {
    let text = read_config_text(path)?;
    parse_config_text(&text, path)
}

fn read_config_text(path: &std::path::Path) -> anyhow::Result<String> {
    std::fs::read_to_string(path).map_err(|e| {
        anyhow::anyhow!(
            "读取配置文件 {} 失败: {e}。下一步：确认路径拼写正确、且是相对于当前工作目录（不是仓库根目录）——\
            如果是从别的目录运行 `quantbrew`，试试改用绝对路径或加 `./` 前缀",
            path.display()
        )
    })
}

fn parse_config_text(text: &str, path: &std::path::Path) -> anyhow::Result<Config> {
    toml::from_str(text).map_err(|e| {
        anyhow::anyhow!(
            "解析配置文件 {} 失败: {e}\n下一步：TOML 语法或字段类型不对（比如数字字段被写成了带引号的字符串）；\
            完整字段说明见 `quantbrew schema` 或 configs/TEMPLATE-注释版.toml",
            path.display()
        )
    })
}

/// SPEC-M22-增量.md §1：`--set 点路径=值` 配置覆盖（仅 `run`/`walkforward` 使用；
/// `paper` 明确不接这个参数，见 `main.rs` 的分发逻辑与该 SPEC 文档 §1 末尾理由）。
///
/// 覆盖的落点是"TOML 文本 -> 通用 `toml::Value` 树"这一步之后、"`toml::Value` 树 ->
/// 类型化 `Config`"这一步之前：先把整份配置解析成不区分字段含义的通用树，按点路径
/// 定位、覆盖叶子标量值（`set_override::apply_one`），再把覆盖后的树重新序列化回
/// TOML 文本，喂给跟 [`load_config`] 完全相同的 [`parse_config_text`]。
///
/// 这个"绕经文本"的往返（而不是直接在 `toml::Value` 上调用 `Config::deserialize`）
/// 是刻意的：保证"`--set` 出的配置"与"手工把文件里那一行改成同样内容"两条路径
/// 最终喂给 `toml` crate 反序列化器的是同一个函数调用，不是两条各自独立、可能悄悄
/// 分叉的解析逻辑（等价性验收，SPEC-M22-增量.md §4 第 2 条）。
///
/// 参数指纹（`library::write_to_library`）/校验（`validate::validate_config` 等）都
/// 消费这里返回的 `Config`，覆盖已经生效在其中——不需要额外传递"这次被覆盖过"的
/// 标记，指纹天然基于覆盖后的最终配置（CLAUDE.md 禁令 2：不额外加布尔参数表达这类
/// 状态）。
pub fn load_config_with_overrides(
    path: &std::path::Path,
    overrides: &[String],
) -> anyhow::Result<Config> {
    let text = read_config_text(path)?;
    if overrides.is_empty() {
        // 零回归：不传 `--set` 时，走跟 `load_config` 一模一样的路径（甚至没有多一次
        // TOML 往返），行为与这个功能不存在时完全一致。
        return parse_config_text(&text, path);
    }

    let mut value: toml::Value = text.parse().map_err(|e| {
        anyhow::anyhow!(
            "解析配置文件 {} 失败: {e}\n下一步：TOML 语法不对；完整字段说明见 `quantbrew schema` \
            或 configs/TEMPLATE-注释版.toml",
            path.display()
        )
    })?;

    for raw in overrides {
        crate::set_override::apply_one(&mut value, raw)?;
    }

    let overridden_text = toml::to_string(&value).context("重新序列化 --set 覆盖后的配置失败")?;
    parse_config_text(&overridden_text, path)
}
