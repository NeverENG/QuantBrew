//! 配置校验（SPEC-M3-增量.md §3.5-B）：所有策略/引擎/成本参数在加载期显式校验，
//! 返回结构化 [`qb_core::ConfigError`]，禁止 panic。
//!
//! `INITIAL_CASH_MIN_EXCLUSIVE` / `MIN_NONNEGATIVE` 是 `quantbrew schema` 输出里对应
//! 数值的权威来源（有测试把 schema JSON 里的数字和这两个常量绑在一起，见 `schema.rs`）。
//! fast/slow/weight 的权威来源在 qb-strategies（见该 crate 的 `validate` 模块），这里只是
//! 调用 `build_strategy` 顺带触发那边的校验，不重复定义边界值。

use qb_core::{ConfigError, Strategy};
use qb_strategies::{BuyAndHold, CsMomentum, EqualWeightHold, SmaCross};

use crate::config::{Config, StrategyConfig};

/// `initial_cash` 的下界（不含）。
pub const INITIAL_CASH_MIN_EXCLUSIVE: f64 = 0.0;

/// 所有 bps 费率字段（`slippage_bps`/`commission_bps`/`stamp_bps`）以及 `min_commission`
/// 的下界（含）。`min_commission` 严格说不是"bps 字段"（它是绝对金额），但同样必须非负，
/// 复用同一个常量值（裁量决定，见回报里的裁量决定清单）。
pub const MIN_NONNEGATIVE: f64 = 0.0;

/// 校验整份配置：数据文件表非空、引擎/成本参数范围、strategy 与 benchmark 两个策略块
/// 各自的参数（通过尝试构造对应 Strategy 来复用 qb-strategies 的权威校验逻辑）。
/// 在真正加载数据、跑引擎之前调用，任何一项不满足都在这里就失败退出，不会跑到一半才报错。
pub fn validate_config(cfg: &Config) -> Result<(), ConfigError> {
    if cfg.data.files.is_empty() {
        return Err(ConfigError {
            field: "data.files".to_string(),
            value: "{}".to_string(),
            expected: "至少一个 symbol -> csv 路径".to_string(),
        });
    }

    if cfg.engine.initial_cash <= INITIAL_CASH_MIN_EXCLUSIVE {
        return Err(ConfigError {
            field: "engine.initial_cash".to_string(),
            value: cfg.engine.initial_cash.to_string(),
            expected: format!("> {INITIAL_CASH_MIN_EXCLUSIVE}"),
        });
    }

    if cfg.engine.rules != "ashare" && cfg.engine.rules != "crypto" {
        return Err(ConfigError {
            field: "engine.rules".to_string(),
            value: cfg.engine.rules.clone(),
            expected: "ashare | crypto".to_string(),
        });
    }

    check_nonnegative("engine.slippage_bps", cfg.engine.slippage_bps)?;
    check_nonnegative("cost.commission_bps", cfg.cost.commission_bps)?;
    check_nonnegative("cost.min_commission", cfg.cost.min_commission)?;
    check_nonnegative("cost.stamp_bps", cfg.cost.stamp_bps)?;

    // 复用 build_strategy 校验 strategy/benchmark 两块——它内部会调 SmaCross::new /
    // BuyAndHold::new / CsMomentum::new / EqualWeightHold::new，也就是 qb-strategies
    // 那组权威校验规则；这里只丢弃构造出来的 Strategy 实例，只关心校验是否通过。
    // symbol_count（EqualWeightHold 的 N）取 data.files 的标的数——"运行期常量"，
    // 协调者澄清见 qb-strategies::EqualWeightHold 的文档注释。
    let symbol_count = cfg.data.files.len();
    build_strategy(&cfg.strategy, "strategy", symbol_count)?;
    build_strategy(&cfg.benchmark, "benchmark", symbol_count)?;

    Ok(())
}

fn check_nonnegative(field: &str, value: f64) -> Result<(), ConfigError> {
    if value < MIN_NONNEGATIVE {
        Err(ConfigError {
            field: field.to_string(),
            value: value.to_string(),
            expected: format!(">= {MIN_NONNEGATIVE}"),
        })
    } else {
        Ok(())
    }
}

/// 按 `[strategy]`/`[benchmark]` 配置块构造对应的 `Strategy` 实例。`role` 用来把
/// qb-strategies 报的裸字段名（如 `weight`）改写成 `strategy.weight`/`benchmark.weight`，
/// 让错误信息能定位到具体是哪个配置块。`symbol_count` 是 `data.files` 的标的数，只有
/// `equal_weight_hold` 用得到（它的 N 是运行期常量，不是当日 bar 数）。
pub fn build_strategy(cfg: &StrategyConfig, role: &str, symbol_count: usize) -> Result<Box<dyn Strategy>, ConfigError> {
    let missing = |field: &str, expected: &str| ConfigError {
        field: format!("{role}.{field}"),
        value: "<missing>".to_string(),
        expected: expected.to_string(),
    };

    match cfg.kind.as_str() {
        "buy_and_hold" => {
            let weight = cfg.weight.ok_or_else(|| missing("weight", "buy_and_hold 需要 weight 字段"))?;
            let strat = BuyAndHold::new(weight).map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        "sma_cross" => {
            let fast = cfg.fast.ok_or_else(|| missing("fast", "sma_cross 需要 fast 字段"))?;
            let slow = cfg.slow.ok_or_else(|| missing("slow", "sma_cross 需要 slow 字段"))?;
            let weight = cfg.weight.ok_or_else(|| missing("weight", "sma_cross 需要 weight 字段"))?;
            let strat = SmaCross::new(fast, slow, weight).map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        "cs_momentum" => {
            let lookback = cfg.lookback.ok_or_else(|| missing("lookback", "cs_momentum 需要 lookback 字段"))?;
            let top_k = cfg.top_k.ok_or_else(|| missing("top_k", "cs_momentum 需要 top_k 字段"))?;
            let rebalance_days = cfg
                .rebalance_days
                .ok_or_else(|| missing("rebalance_days", "cs_momentum 需要 rebalance_days 字段"))?;
            let weight = cfg.weight.ok_or_else(|| missing("weight", "cs_momentum 需要 weight 字段"))?;
            let strat = CsMomentum::new(lookback, top_k, rebalance_days, weight).map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        "equal_weight_hold" => {
            let weight = cfg.weight.ok_or_else(|| missing("weight", "equal_weight_hold 需要 weight 字段"))?;
            let strat = EqualWeightHold::new(weight, symbol_count).map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        other => Err(ConfigError {
            field: format!("{role}.kind"),
            value: other.to_string(),
            expected: "sma_cross | buy_and_hold | cs_momentum | equal_weight_hold".to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CostConfig, DataConfig, EngineConfig};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn base_config() -> Config {
        let mut files = BTreeMap::new();
        files.insert("AAA".to_string(), PathBuf::from("data/AAA_daily.csv"));
        Config {
            data: DataConfig { files, sanity: None },
            engine: EngineConfig {
                initial_cash: 100_000.0,
                rules: "ashare".to_string(),
                slippage_bps: 2.0,
            },
            cost: CostConfig {
                commission_bps: 2.5,
                min_commission: 5.0,
                stamp_bps: 5.0,
            },
            strategy: StrategyConfig {
                kind: "sma_cross".to_string(),
                fast: Some(20),
                slow: Some(60),
                weight: Some(0.95),
                lookback: None,
                top_k: None,
                rebalance_days: None,
            },
            benchmark: StrategyConfig {
                kind: "buy_and_hold".to_string(),
                fast: None,
                slow: None,
                weight: Some(1.0),
                lookback: None,
                top_k: None,
                rebalance_days: None,
            },
        }
    }

    #[test]
    fn valid_config_passes() {
        assert!(validate_config(&base_config()).is_ok());
    }

    #[test]
    fn empty_files_is_rejected() {
        let mut cfg = base_config();
        cfg.data.files.clear();
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "data.files");
    }

    #[test]
    fn non_positive_initial_cash_is_rejected() {
        let mut cfg = base_config();
        cfg.engine.initial_cash = 0.0;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "engine.initial_cash");
    }

    #[test]
    fn unknown_rules_is_rejected() {
        let mut cfg = base_config();
        cfg.engine.rules = "us_stock".to_string();
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "engine.rules");
    }

    #[test]
    fn negative_slippage_bps_is_rejected() {
        let mut cfg = base_config();
        cfg.engine.slippage_bps = -1.0;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "engine.slippage_bps");
    }

    #[test]
    fn negative_commission_bps_is_rejected() {
        let mut cfg = base_config();
        cfg.cost.commission_bps = -0.1;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "cost.commission_bps");
    }

    #[test]
    fn negative_min_commission_is_rejected() {
        let mut cfg = base_config();
        cfg.cost.min_commission = -5.0;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "cost.min_commission");
    }

    #[test]
    fn negative_stamp_bps_is_rejected() {
        let mut cfg = base_config();
        cfg.cost.stamp_bps = -5.0;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "cost.stamp_bps");
    }

    #[test]
    fn strategy_weight_out_of_range_is_prefixed_with_role() {
        let mut cfg = base_config();
        cfg.strategy.weight = Some(1.5);
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.weight");
    }

    #[test]
    fn benchmark_weight_out_of_range_is_prefixed_with_role() {
        let mut cfg = base_config();
        cfg.benchmark.weight = Some(0.0);
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "benchmark.weight");
    }

    #[test]
    fn strategy_fast_not_less_than_slow_is_rejected() {
        let mut cfg = base_config();
        cfg.strategy.fast = Some(60);
        cfg.strategy.slow = Some(20);
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.slow");
    }

    #[test]
    fn unknown_strategy_kind_is_rejected() {
        let mut cfg = base_config();
        cfg.strategy.kind = "momentum".to_string();
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.kind");
    }

    #[test]
    fn missing_required_field_is_rejected() {
        let mut cfg = base_config();
        cfg.strategy.fast = None;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.fast");
    }

    // --- SPEC-M3-增量.md §3.1/§3.3 新增策略的配置级校验（复用 qb-strategies 的权威
    // 校验规则，但要确认 qb-cli 这一层真的把 role 前缀和 symbol_count 接上了，不是只
    // 在 qb-strategies 自己的单测里过，qb-cli 这边接线接错）。

    fn cs_momentum_config(lookback: Option<usize>, top_k: Option<usize>, rebalance_days: Option<usize>, weight: Option<f64>) -> StrategyConfig {
        StrategyConfig {
            kind: "cs_momentum".to_string(),
            fast: None,
            slow: None,
            weight,
            lookback,
            top_k,
            rebalance_days,
        }
    }

    #[test]
    fn cs_momentum_lookback_below_min_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = cs_momentum_config(Some(1), Some(3), Some(20), Some(0.95));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.lookback");
    }

    #[test]
    fn cs_momentum_missing_top_k_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = cs_momentum_config(Some(120), None, Some(20), Some(0.95));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.top_k");
    }

    #[test]
    fn cs_momentum_missing_rebalance_days_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = cs_momentum_config(Some(120), Some(3), None, Some(0.95));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.rebalance_days");
    }

    #[test]
    fn valid_cs_momentum_config_passes() {
        let mut cfg = base_config();
        cfg.strategy = cs_momentum_config(Some(120), Some(3), Some(20), Some(0.95));
        assert!(validate_config(&cfg).is_ok());
    }

    fn equal_weight_hold_config(weight: Option<f64>) -> StrategyConfig {
        StrategyConfig {
            kind: "equal_weight_hold".to_string(),
            fast: None,
            slow: None,
            weight,
            lookback: None,
            top_k: None,
            rebalance_days: None,
        }
    }

    #[test]
    fn equal_weight_hold_weight_out_of_range_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.benchmark = equal_weight_hold_config(Some(1.5));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "benchmark.weight");
    }

    #[test]
    fn equal_weight_hold_missing_weight_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.benchmark = equal_weight_hold_config(None);
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "benchmark.weight");
    }

    #[test]
    fn valid_equal_weight_hold_config_passes() {
        let mut cfg = base_config();
        cfg.benchmark = equal_weight_hold_config(Some(1.0));
        assert!(validate_config(&cfg).is_ok());
    }
}
