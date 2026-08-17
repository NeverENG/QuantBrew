//! 策略参数校验常量与辅助函数（SPEC-M3-增量.md §3.5-B）。
//!
//! 这些 `pub const` 是 qb-cli `quantbrew schema` 输出的 JSON Schema 里对应数值的
//! **唯一权威来源**——qb-cli 有一个测试专门解析 schema JSON 并断言其中的数字等于这里
//! 的常量，两者不一致比没有 schema 更糟（Agent 会被教错），所以必须绑在一起验证。

use qb_core::ConfigError;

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
pub fn validate_cs_momentum(lookback: usize, top_k: usize, rebalance_days: usize, weight: f64) -> Result<(), ConfigError> {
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

/// `EqualWeightHold` 的标的池大小（N）下界：至少要有一个标的才谈得上"等权"。
pub const MIN_POOL_SIZE: usize = 1;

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
}
