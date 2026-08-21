//! qb-strategies：内置基线策略（SPEC §5，SPEC-M3-增量.md §3.1/§3.3 新增截面动量与
//! 等权基准）。只依赖 qb-core，不感知数据来源/运行模式。

mod buy_and_hold;
mod cs_momentum;
mod equal_weight_hold;
mod factor_combo;
mod factors;
mod fixed_weight;
mod mean_reversion;
mod rank_buffer;
mod sizing;
mod sma;
mod sma_cross;
mod validate;

pub use buy_and_hold::BuyAndHold;
pub use cs_momentum::CsMomentum;
pub use equal_weight_hold::EqualWeightHold;
pub use factor_combo::{FactorCombo, FactorSpec};
pub use factors::FactorKind;
pub use fixed_weight::FixedWeight;
pub use mean_reversion::MeanReversion;
pub use sizing::{
    MIN_SIZING_LOOKBACK, SIZING_KIND_NAMES, SizingKind, SizingSpec, parse_sizing_kind,
};
pub use sma::RingSma;
pub use sma_cross::SmaCross;
/// 重新导出校验常量/函数：qb-cli 的 `quantbrew schema` 输出与校验逻辑要绑定同一组数值
/// （SPEC-M3-增量.md §3.5-B），这些常量就是被绑定的"唯一权威来源"。
pub use validate::{
    FactorSpec as ValidateFactorSpec, MIN_FIXED_WEIGHT_REBALANCE_DAYS, MIN_LOOKBACK, MIN_POOL_SIZE,
    MIN_REBALANCE_DAYS, MIN_SMA_WINDOW, MIN_TOP_K, WEIGHT_MAX_INCLUSIVE, WEIGHT_MIN_EXCLUSIVE,
    min_mean_reversion_lookback, validate_cs_momentum, validate_equal_weight_hold,
    validate_factor_combo, validate_fixed_weight, validate_mean_reversion, validate_sma_windows,
    validate_weight,
};
