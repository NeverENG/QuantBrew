//! 策略参数校验常量与辅助函数（SPEC-M3-增量.md §3.5-B）。
//!
//! 这些 `pub const` 是 qb-cli `quantbrew schema` 输出的 JSON Schema 里对应数值的
//! **唯一权威来源**——qb-cli 有一个测试专门解析 schema JSON 并断言其中的数字等于这里
//! 的常量，两者不一致比没有 schema 更糟（Agent 会被教错），所以必须绑在一起验证。

use std::collections::BTreeMap;

use qb_core::{ConfigError, Symbol};

use crate::factors::FactorKind;

/// SMA 窗口（fast/slow）的最小值。
pub const MIN_SMA_WINDOW: usize = 1;

/// 目标仓位权重的下界（不含）：0.0 表示"清仓"，不是一个合法的目标持仓权重输入
/// （清仓通过策略内部逻辑产生 target_weight=0.0 的信号，但配置里声明的权重本身
/// 必须 > 0，否则这个策略从第一天起就没有意义）。
pub const WEIGHT_MIN_EXCLUSIVE: f64 = 0.0;

/// 目标仓位权重的上界（含）：1.0 = 满仓，不允许 > 1（本内核不支持杠杆）。
pub const WEIGHT_MAX_INCLUSIVE: f64 = 1.0;

/// 校验 target_weight 配置值是否落在 `(WEIGHT_MIN_EXCLUSIVE, WEIGHT_MAX_INCLUSIVE]`。
pub fn validate_weight(weight: f64) -> Result<(), ConfigError> {
    if weight > WEIGHT_MIN_EXCLUSIVE && weight <= WEIGHT_MAX_INCLUSIVE {
        Ok(())
    } else {
        Err(ConfigError {
            field: "weight".to_string(),
            value: weight.to_string(),
            expected: format!("({WEIGHT_MIN_EXCLUSIVE}, {WEIGHT_MAX_INCLUSIVE}]"),
        })
    }
}

/// 校验 SMA 的 (fast, slow) 窗口对：均 >= [`MIN_SMA_WINDOW`]，且 fast < slow。
pub fn validate_sma_windows(fast: usize, slow: usize) -> Result<(), ConfigError> {
    if fast < MIN_SMA_WINDOW {
        return Err(ConfigError {
            field: "fast".to_string(),
            value: fast.to_string(),
            expected: format!(">= {MIN_SMA_WINDOW}"),
        });
    }
    if slow < MIN_SMA_WINDOW {
        return Err(ConfigError {
            field: "slow".to_string(),
            value: slow.to_string(),
            expected: format!(">= {MIN_SMA_WINDOW}"),
        });
    }
    if !(fast < slow) {
        return Err(ConfigError {
            field: "slow".to_string(),
            value: format!("fast={fast}, slow={slow}"),
            expected: "slow > fast".to_string(),
        });
    }
    Ok(())
}

/// `CsMomentum.lookback` 的最小值（SPEC-M3-增量.md §3.1："lookback >= 2"——至少要有
/// t 和 t-lookback 两个不同的点才谈得上"动量"）。
pub const MIN_LOOKBACK: usize = 2;

/// `CsMomentum.top_k` 的最小值。
pub const MIN_TOP_K: usize = 1;

/// `CsMomentum.rebalance_days` 的最小值。
pub const MIN_REBALANCE_DAYS: usize = 1;

/// 校验 `CsMomentum` 的四个参数：lookback/top_k/rebalance_days 均 >= 对应下界，
/// weight ∈ (0,1]（复用 [`validate_weight`]）。
pub fn validate_cs_momentum(
    lookback: usize,
    top_k: usize,
    rebalance_days: usize,
    weight: f64,
) -> Result<(), ConfigError> {
    if lookback < MIN_LOOKBACK {
        return Err(ConfigError {
            field: "lookback".to_string(),
            value: lookback.to_string(),
            expected: format!(">= {MIN_LOOKBACK}"),
        });
    }
    if top_k < MIN_TOP_K {
        return Err(ConfigError {
            field: "top_k".to_string(),
            value: top_k.to_string(),
            expected: format!(">= {MIN_TOP_K}"),
        });
    }
    if rebalance_days < MIN_REBALANCE_DAYS {
        return Err(ConfigError {
            field: "rebalance_days".to_string(),
            value: rebalance_days.to_string(),
            expected: format!(">= {MIN_REBALANCE_DAYS}"),
        });
    }
    validate_weight(weight)
}

/// `MeanReversion.lookback` 的最小值（SPEC-M8-增量.md §2）。**不是**独立选的数字——
/// 等于 `FactorKind::Zscore.min_lookback()`（现在是 5）：`MeanReversion` 内部直接
/// 复用 zscore 因子算 z 分（见 `crate::mean_reversion`），两处对同一个下界各写一份
/// 字面量 `5` 会悄悄分叉（CLAUDE.md 禁令 3 的同类问题），所以这里不写字面量，
/// 直接引用 `FactorKind` 的方法作为唯一权威来源；`mean_reversion_lookback_min_matches_zscore_factor`
/// 测试钉住"这确实还是 5"，防止未来 zscore 的下界改了却忘记检查这里是否也该跟着变。
pub fn min_mean_reversion_lookback() -> usize {
    FactorKind::Zscore.min_lookback()
}

/// `EqualWeightHold` 的标的池大小（N）下界：至少要有一个标的才谈得上"等权"。
pub const MIN_POOL_SIZE: usize = 1;

/// 校验 `MeanReversion` 的五个参数（SPEC-M8-增量.md §2）：
/// - `lookback >= min_mean_reversion_lookback()`（当前是 5，跟 zscore 因子共用下界）；
/// - `entry_z < exit_z`（迟滞带必须朝正确方向，否则"超卖买入/回归离场"的状态机永远
///   不会离场，或者一进场就立刻离场）；
/// - `entry_z < 0`（"超卖"在定义上必须是负的 z 分，entry_z >= 0 没有意义）；
/// - `weight ∈ (0,1]`（复用 [`validate_weight`]）；
/// - `n（标的池大小）>= MIN_POOL_SIZE`（跟 `EqualWeightHold` 同样的运行期常量语义，
///   见 [`validate_equal_weight_hold`] 的文档注释）。
///
/// NaN 显式当作一个独立分支先拒绝，之后的比较才用直接的 `>=`（而不是 `!(a < b)`
/// 这种写法）：对 `f64` 这种偏序类型，`!(a<b)` 在 a/b 是 NaN 时结果是 `true`，跟
/// 看起来等价的 `a>=b`（NaN 时是 `false`）实际语义不同（clippy
/// `neg_cmp_op_on_partial_ord` 就是提醒这个坑）——显式判掉 NaN 之后，两种写法在
/// 剩下的"非 NaN"输入范围内完全等价，可以放心用更直观的 `>=`。
pub fn validate_mean_reversion(
    lookback: usize,
    entry_z: f64,
    exit_z: f64,
    weight: f64,
    n: usize,
) -> Result<(), ConfigError> {
    let min_lb = min_mean_reversion_lookback();
    if lookback < min_lb {
        return Err(ConfigError {
            field: "lookback".to_string(),
            value: lookback.to_string(),
            expected: format!(">= {min_lb}（跟 zscore 因子共用的下界，见文档）"),
        });
    }
    if entry_z.is_nan() || exit_z.is_nan() {
        return Err(ConfigError {
            field: "entry_z".to_string(),
            value: format!("entry_z={entry_z}, exit_z={exit_z}"),
            expected: "entry_z/exit_z 必须是有限数值（不能是 NaN）".to_string(),
        });
    }
    if entry_z >= exit_z {
        return Err(ConfigError {
            field: "entry_z".to_string(),
            value: format!("entry_z={entry_z}, exit_z={exit_z}"),
            expected: "entry_z < exit_z".to_string(),
        });
    }
    if entry_z >= 0.0 {
        return Err(ConfigError {
            field: "entry_z".to_string(),
            value: entry_z.to_string(),
            expected: "< 0（超卖必须是负 z 分）".to_string(),
        });
    }
    validate_weight(weight)?;
    if n < MIN_POOL_SIZE {
        return Err(ConfigError {
            field: "n".to_string(),
            value: n.to_string(),
            expected: format!(">= {MIN_POOL_SIZE}（配置里 data.files 的标的数）"),
        });
    }
    Ok(())
}

/// 校验 `EqualWeightHold` 的两个参数：weight ∈ (0,1]，n（标的池大小）>= [`MIN_POOL_SIZE`]。
pub fn validate_equal_weight_hold(weight: f64, n: usize) -> Result<(), ConfigError> {
    validate_weight(weight)?;
    if n < MIN_POOL_SIZE {
        return Err(ConfigError {
            field: "n".to_string(),
            value: n.to_string(),
            expected: format!(">= {MIN_POOL_SIZE}（配置里 data.files 的标的数）"),
        });
    }
    Ok(())
}

/// `FixedWeight.rebalance_days` 的最小值（SPEC-M29-增量.md §1）。
pub const MIN_FIXED_WEIGHT_REBALANCE_DAYS: usize = 1;

/// 校验 `FixedWeight` 的 `targets` 权重表 + `rebalance_days`（SPEC-M29-增量.md §1）：
/// - `targets` 非空；
/// - 每个标的的权重必须 > 0（0 或负权重的条目没有意义——占着一个标的位置却不建仓，
///   直接从表里删掉这一项即可，不应该允许一个"写了但不生效"的暗坑）；
/// - 权重和 ∈ (0, 1.0]（复用 [`validate_weight`] 的上下界常量：> 0 排除"全 0 权重表"
///   这种退化配置，<= 1.0 是本内核不支持杠杆的既有红线；差额是隐含的现金留存，不
///   需要显式声明）；
/// - `rebalance_days >= `[`MIN_FIXED_WEIGHT_REBALANCE_DAYS`]。
///
/// **不**在这里检查"targets 里的标的是否都在 `data.files` 里"——那条规则需要访问
/// 完整配置（`Config.data.files`），qb-strategies 不感知配置文件形状，这条检查放在
/// `qb-cli::validate::build_strategy`（那里本来就要把 `data.files` 传进来供
/// `equal_weight_hold`/`mean_reversion` 的 N 使用，`fixed_weight` 复用同一份数据，
/// 不是新开一条通道）。
pub fn validate_fixed_weight(
    targets: &BTreeMap<Symbol, f64>,
    rebalance_days: usize,
) -> Result<(), ConfigError> {
    if targets.is_empty() {
        return Err(ConfigError {
            field: "targets".to_string(),
            value: "{}".to_string(),
            expected: "至少一个 symbol -> 权重 条目".to_string(),
        });
    }
    for (symbol, weight) in targets {
        // NaN 显式当作独立分支先拒绝（跟 `validate_mean_reversion` 同一个理由/同一个
        // clippy 坑：`!(a > b)` 对 NaN 恒真但会触发 `neg_cmp_op_on_partial_ord`，
        // 显式判掉 NaN 之后剩下的分支才能放心用直观的 `<=`）。
        if weight.is_nan() || *weight <= WEIGHT_MIN_EXCLUSIVE {
            return Err(ConfigError {
                field: format!("targets[{symbol}]"),
                value: weight.to_string(),
                expected: format!("> {WEIGHT_MIN_EXCLUSIVE}"),
            });
        }
    }
    let sum: f64 = targets.values().sum();
    if !(sum > WEIGHT_MIN_EXCLUSIVE && sum <= WEIGHT_MAX_INCLUSIVE) {
        return Err(ConfigError {
            field: "targets".to_string(),
            value: format!("权重和={sum}"),
            expected: format!(
                "权重和 ∈ ({WEIGHT_MIN_EXCLUSIVE}, {WEIGHT_MAX_INCLUSIVE}]（差额为隐含现金留存）"
            ),
        });
    }
    if rebalance_days < MIN_FIXED_WEIGHT_REBALANCE_DAYS {
        return Err(ConfigError {
            field: "rebalance_days".to_string(),
            value: rebalance_days.to_string(),
            expected: format!(">= {MIN_FIXED_WEIGHT_REBALANCE_DAYS}"),
        });
    }
    Ok(())
}

/// `FactorCombo` 的一份因子条目参数——校验层用的裸值形状（`name` 尚未解析成
/// [`FactorKind`]），与配置层（qb-cli）的字段名一一对应，故意不直接依赖 qb-cli
/// 的类型（qb-strategies 不能反向依赖 qb-cli）。
#[derive(Debug, Clone)]
pub struct FactorSpec {
    pub name: String,
    pub lookback: usize,
    pub weight: f64,
}

/// 校验 `FactorCombo` 的因子列表 + top_k/rebalance_days/weight（SPEC-M5-增量.md §2）：
/// - `factors` 非空；
/// - 每项 `name` ∈ 注册表、`lookback >= 该因子的 min_lookback()`、`weight` 有限且非零
///   （SPEC §2："因子权重不要求归一，z 分组合下比例才有意义，绝对值无意义"——所以
///   校验只要求"有限且非零"，不是 `validate_weight` 的 `(0,1]`，两者是不同的语义）；
/// - `top_k >= MIN_TOP_K`、`rebalance_days >= MIN_REBALANCE_DAYS`；
/// - 整体 `weight`（组合后总仓位）复用 [`validate_weight`]，语义与 `CsMomentum.weight`
///   相同（`(0,1]`，不是因子权重）。
pub fn validate_factor_combo(
    factors: &[FactorSpec],
    top_k: usize,
    rebalance_days: usize,
    weight: f64,
) -> Result<(), ConfigError> {
    if factors.is_empty() {
        return Err(ConfigError {
            field: "factors".to_string(),
            value: "[]".to_string(),
            expected: "至少一个 [[strategy.factors]] 条目".to_string(),
        });
    }
    for (i, f) in factors.iter().enumerate() {
        let Some(kind) = FactorKind::parse(&f.name) else {
            return Err(ConfigError {
                field: format!("factors[{i}].name"),
                value: f.name.clone(),
                expected: FactorKind::ALL_NAMES.join(" | "),
            });
        };
        let min_lb = kind.min_lookback();
        if f.lookback < min_lb {
            return Err(ConfigError {
                field: format!("factors[{i}].lookback"),
                value: f.lookback.to_string(),
                expected: format!(">= {min_lb}（{} 因子的下界）", kind.name()),
            });
        }
        if !f.weight.is_finite() || f.weight == 0.0 {
            return Err(ConfigError {
                field: format!("factors[{i}].weight"),
                value: f.weight.to_string(),
                expected: "有限且非零（不要求归一，正负号决定该因子分数是正向还是反向贡献综合分）"
                    .to_string(),
            });
        }
    }

    if top_k < MIN_TOP_K {
        return Err(ConfigError {
            field: "top_k".to_string(),
            value: top_k.to_string(),
            expected: format!(">= {MIN_TOP_K}"),
        });
    }
    if rebalance_days < MIN_REBALANCE_DAYS {
        return Err(ConfigError {
            field: "rebalance_days".to_string(),
            value: rebalance_days.to_string(),
            expected: format!(">= {MIN_REBALANCE_DAYS}"),
        });
    }
    validate_weight(weight)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weight_zero_is_rejected() {
        let err = validate_weight(0.0).unwrap_err();
        assert_eq!(err.field, "weight");
    }

    #[test]
    fn weight_above_one_is_rejected() {
        let err = validate_weight(1.5).unwrap_err();
        assert_eq!(err.field, "weight");
    }

    #[test]
    fn weight_one_is_accepted() {
        assert!(validate_weight(1.0).is_ok());
    }

    #[test]
    fn weight_negative_is_rejected() {
        assert!(validate_weight(-0.1).is_err());
    }

    #[test]
    fn fast_below_min_is_rejected() {
        let err = validate_sma_windows(0, 5).unwrap_err();
        assert_eq!(err.field, "fast");
    }

    #[test]
    fn slow_below_min_is_rejected() {
        // fast=0 也非法，但我们要单独触发 slow 的下界分支：用 fast>=1 且 slow<1 不可能
        // 同时成立（usize 不能是负数，slow<1 即 slow==0），构造 fast=1, slow=0。
        let err = validate_sma_windows(1, 0).unwrap_err();
        // slow=0 < MIN_SMA_WINDOW，先命中 slow 下界检查。
        assert_eq!(err.field, "slow");
    }

    #[test]
    fn fast_not_less_than_slow_is_rejected() {
        let err = validate_sma_windows(20, 20).unwrap_err();
        assert_eq!(err.field, "slow");
        assert!(err.expected.contains("slow > fast"));
    }

    #[test]
    fn valid_windows_pass() {
        assert!(validate_sma_windows(20, 60).is_ok());
    }

    #[test]
    fn lookback_below_min_is_rejected() {
        let err = validate_cs_momentum(1, 3, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "lookback");
    }

    #[test]
    fn top_k_below_min_is_rejected() {
        let err = validate_cs_momentum(120, 0, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "top_k");
    }

    #[test]
    fn rebalance_days_below_min_is_rejected() {
        let err = validate_cs_momentum(120, 3, 0, 0.95).unwrap_err();
        assert_eq!(err.field, "rebalance_days");
    }

    #[test]
    fn cs_momentum_weight_out_of_range_is_rejected() {
        let err = validate_cs_momentum(120, 3, 20, 1.5).unwrap_err();
        assert_eq!(err.field, "weight");
    }

    #[test]
    fn valid_cs_momentum_params_pass() {
        assert!(validate_cs_momentum(120, 3, 20, 0.95).is_ok());
    }

    #[test]
    fn equal_weight_hold_zero_pool_is_rejected() {
        let err = validate_equal_weight_hold(1.0, 0).unwrap_err();
        assert_eq!(err.field, "n");
    }

    #[test]
    fn equal_weight_hold_weight_out_of_range_is_rejected() {
        let err = validate_equal_weight_hold(0.0, 10).unwrap_err();
        assert_eq!(err.field, "weight");
    }

    #[test]
    fn valid_equal_weight_hold_params_pass() {
        assert!(validate_equal_weight_hold(1.0, 10).is_ok());
    }

    // --- SPEC-M5-增量.md §2：FactorCombo 校验 ---

    fn factor(name: &str, lookback: usize, weight: f64) -> FactorSpec {
        FactorSpec {
            name: name.to_string(),
            lookback,
            weight,
        }
    }

    #[test]
    fn empty_factors_is_rejected() {
        let err = validate_factor_combo(&[], 3, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "factors");
    }

    #[test]
    fn unknown_factor_name_is_rejected() {
        let factors = vec![factor("macd", 20, 1.0)];
        let err = validate_factor_combo(&factors, 3, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "factors[0].name");
    }

    #[test]
    fn factor_lookback_below_min_is_rejected() {
        let factors = vec![factor("momentum", 1, 1.0)];
        let err = validate_factor_combo(&factors, 3, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "factors[0].lookback");
    }

    #[test]
    fn low_volatility_lookback_below_its_own_min_is_rejected() {
        // low_volatility 的下界是 5，不是 momentum/reversal 共用的 2——lookback=3 对
        // momentum 合法，但对 low_volatility 不合法，必须按各自因子种类分别校验。
        let factors = vec![factor("low_volatility", 3, 1.0)];
        let err = validate_factor_combo(&factors, 3, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "factors[0].lookback");
        assert!(err.expected.contains("5"));
    }

    #[test]
    fn factor_weight_zero_is_rejected() {
        let factors = vec![factor("momentum", 20, 0.0)];
        let err = validate_factor_combo(&factors, 3, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "factors[0].weight");
    }

    #[test]
    fn factor_weight_negative_is_accepted() {
        // 因子权重不要求归一/非负——负权重是合法的"反向贡献"（SPEC §2）。
        let factors = vec![factor("momentum", 20, -0.6)];
        assert!(validate_factor_combo(&factors, 3, 20, 0.95).is_ok());
    }

    #[test]
    fn factor_weight_nan_is_rejected() {
        let factors = vec![factor("momentum", 20, f64::NAN)];
        let err = validate_factor_combo(&factors, 3, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "factors[0].weight");
    }

    #[test]
    fn factor_combo_top_k_below_min_is_rejected() {
        let factors = vec![factor("momentum", 20, 1.0)];
        let err = validate_factor_combo(&factors, 0, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "top_k");
    }

    #[test]
    fn factor_combo_rebalance_days_below_min_is_rejected() {
        let factors = vec![factor("momentum", 20, 1.0)];
        let err = validate_factor_combo(&factors, 3, 0, 0.95).unwrap_err();
        assert_eq!(err.field, "rebalance_days");
    }

    #[test]
    fn factor_combo_weight_out_of_range_is_rejected() {
        let factors = vec![factor("momentum", 20, 1.0)];
        let err = validate_factor_combo(&factors, 3, 20, 1.5).unwrap_err();
        assert_eq!(err.field, "weight");
    }

    #[test]
    fn valid_multi_factor_combo_passes() {
        let factors = vec![factor("momentum", 120, 0.6), factor("reversal", 10, 0.4)];
        assert!(validate_factor_combo(&factors, 3, 20, 0.95).is_ok());
    }

    // --- SPEC-M8-增量.md §2：MeanReversion 校验 ---

    #[test]
    fn mean_reversion_lookback_min_matches_zscore_factor() {
        // 防漂移测试（见 `min_mean_reversion_lookback` 的文档注释）：这两个数字必须
        // 永远相等，不是巧合。
        assert_eq!(
            min_mean_reversion_lookback(),
            FactorKind::Zscore.min_lookback()
        );
    }

    #[test]
    fn mean_reversion_lookback_below_min_is_rejected() {
        let err = validate_mean_reversion(4, -2.0, 0.0, 0.95, 10).unwrap_err();
        assert_eq!(err.field, "lookback");
    }

    #[test]
    fn mean_reversion_entry_z_not_below_exit_z_is_rejected() {
        let err = validate_mean_reversion(20, 0.5, 0.0, 0.95, 10).unwrap_err();
        assert_eq!(err.field, "entry_z");
        assert!(err.expected.contains("entry_z < exit_z"));
    }

    #[test]
    fn mean_reversion_entry_z_equal_to_exit_z_is_rejected() {
        // 边界值：entry_z == exit_z 也不合法（必须严格小于，否则迟滞带宽度为 0）。
        let err = validate_mean_reversion(20, -1.0, -1.0, 0.95, 10).unwrap_err();
        assert_eq!(err.field, "entry_z");
    }

    #[test]
    fn mean_reversion_entry_z_non_negative_is_rejected() {
        // entry_z < exit_z 本身成立（-0.0 相关的边界另算），但 entry_z 必须 < 0。
        let err = validate_mean_reversion(20, 0.0, 1.0, 0.95, 10).unwrap_err();
        assert_eq!(err.field, "entry_z");
        assert!(err.expected.contains('0'));
    }

    #[test]
    fn mean_reversion_weight_out_of_range_is_rejected() {
        let err = validate_mean_reversion(20, -2.0, 0.0, 1.5, 10).unwrap_err();
        assert_eq!(err.field, "weight");
    }

    #[test]
    fn mean_reversion_zero_pool_is_rejected() {
        let err = validate_mean_reversion(20, -2.0, 0.0, 0.95, 0).unwrap_err();
        assert_eq!(err.field, "n");
    }

    #[test]
    fn valid_mean_reversion_params_pass() {
        assert!(validate_mean_reversion(20, -2.0, 0.0, 0.95, 10).is_ok());
    }

    // --- SPEC-M29-增量.md §1：FixedWeight 校验 ---

    fn targets(pairs: &[(&str, f64)]) -> BTreeMap<Symbol, f64> {
        pairs.iter().map(|(s, w)| (Symbol::from(*s), *w)).collect()
    }

    #[test]
    fn fixed_weight_empty_targets_is_rejected() {
        let err = validate_fixed_weight(&BTreeMap::new(), 60).unwrap_err();
        assert_eq!(err.field, "targets");
    }

    #[test]
    fn fixed_weight_zero_weight_entry_is_rejected() {
        let t = targets(&[("AAA", 0.6), ("BBB", 0.0)]);
        let err = validate_fixed_weight(&t, 60).unwrap_err();
        assert_eq!(err.field, "targets[BBB]");
    }

    #[test]
    fn fixed_weight_negative_weight_entry_is_rejected() {
        let t = targets(&[("AAA", 0.6), ("BBB", -0.1)]);
        let err = validate_fixed_weight(&t, 60).unwrap_err();
        assert_eq!(err.field, "targets[BBB]");
    }

    #[test]
    fn fixed_weight_sum_above_one_is_rejected() {
        let t = targets(&[("AAA", 0.6), ("BBB", 0.6)]);
        let err = validate_fixed_weight(&t, 60).unwrap_err();
        assert_eq!(err.field, "targets");
        assert!(err.expected.contains("1"));
    }

    #[test]
    fn fixed_weight_sum_exactly_one_is_accepted() {
        let t = targets(&[("AAA", 0.6), ("BBB", 0.4)]);
        assert!(validate_fixed_weight(&t, 60).is_ok());
    }

    #[test]
    fn fixed_weight_sum_below_one_leaves_cash_remainder_and_is_accepted() {
        let t = targets(&[("AAA", 0.25), ("BBB", 0.25), ("CCC", 0.25), ("DDD", 0.25)]);
        assert!(validate_fixed_weight(&t, 60).is_ok());
    }

    #[test]
    fn fixed_weight_rebalance_days_below_min_is_rejected() {
        let t = targets(&[("AAA", 1.0)]);
        let err = validate_fixed_weight(&t, 0).unwrap_err();
        assert_eq!(err.field, "rebalance_days");
    }

    #[test]
    fn mean_reversion_nan_entry_z_is_rejected() {
        // NaN 比较恒假：`entry_z < exit_z` 与 `entry_z < 0` 都会是 false，天然落进
        // 对应的错误分支，不需要专门的 is_finite() 检查——这个测试就是证据。
        let err = validate_mean_reversion(20, f64::NAN, 0.0, 0.95, 10).unwrap_err();
        assert_eq!(err.field, "entry_z");
    }
}
