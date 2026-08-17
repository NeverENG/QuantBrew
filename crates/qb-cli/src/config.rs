use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct Config {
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
}

#[derive(Debug, Deserialize)]
pub struct DataConfig {
    /// symbol -> csv 路径。
    pub files: BTreeMap<String, PathBuf>,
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
}

#[derive(Debug, Deserialize)]
pub struct CostConfig {
    pub commission_bps: f64,
    pub min_commission: f64,
    #[serde(default)]
    pub stamp_bps: f64,
}

/// `Clone + Serialize`：策略库（SPEC-M3-增量.md §3.5-A）要把这个结构体序列化去算参数
/// 指纹、也要把它整个存进 index.jsonl 的 `params` 字段，所以需要能克隆、能序列化。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StrategyConfig {
    /// "sma_cross" | "buy_and_hold" | "cs_momentum" | "equal_weight_hold"。
    pub kind: String,
    #[serde(default)]
    pub fast: Option<usize>,
    #[serde(default)]
    pub slow: Option<usize>,
    #[serde(default)]
    pub weight: Option<f64>,
    /// 仅 `cs_momentum` 需要（SPEC-M3-增量.md §3.1）。
    #[serde(default)]
    pub lookback: Option<usize>,
    #[serde(default)]
    pub top_k: Option<usize>,
    #[serde(default)]
    pub rebalance_days: Option<usize>,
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
}

pub fn load_config(path: &std::path::Path) -> anyhow::Result<Config> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("读取配置文件 {} 失败: {e}", path.display()))?;
    let cfg: Config = toml::from_str(&text)
        .map_err(|e| anyhow::anyhow!("解析配置文件 {} 失败: {e}", path.display()))?;
    Ok(cfg)
}
