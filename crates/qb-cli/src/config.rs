use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Config {
    pub data: DataConfig,
    pub engine: EngineConfig,
    pub cost: CostConfig,
    pub strategy: StrategyConfig,
    pub benchmark: StrategyConfig,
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

#[derive(Debug, Deserialize)]
pub struct StrategyConfig {
    /// "sma_cross" | "buy_and_hold"。
    pub kind: String,
    #[serde(default)]
    pub fast: Option<usize>,
    #[serde(default)]
    pub slow: Option<usize>,
    #[serde(default)]
    pub weight: Option<f64>,
}

pub fn load_config(path: &std::path::Path) -> anyhow::Result<Config> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("读取配置文件 {} 失败: {e}", path.display()))?;
    let cfg: Config = toml::from_str(&text)
        .map_err(|e| anyhow::anyhow!("解析配置文件 {} 失败: {e}", path.display()))?;
    Ok(cfg)
}
