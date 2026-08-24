//! 配置校验（SPEC-M3-增量.md §3.5-B）：所有策略/引擎/成本参数在加载期显式校验，
//! 返回结构化 [`qb_core::ConfigError`]，禁止 panic。
//!
//! `INITIAL_CASH_MIN_EXCLUSIVE` / `MIN_NONNEGATIVE` 是 `quantbrew schema` 输出里对应
//! 数值的权威来源（有测试把 schema JSON 里的数字和这两个常量绑在一起，见 `schema.rs`）。
//! fast/slow/weight 的权威来源在 qb-strategies（见该 crate 的 `validate` 模块），这里只是
//! 调用 `build_strategy` 顺带触发那边的校验，不重复定义边界值。

use std::collections::BTreeMap;
use std::path::PathBuf;

use qb_core::{ConfigError, Strategy, Symbol};
use qb_strategies::{
    BuyAndHold, CsMomentum, EqualWeightHold, FactorCombo, FactorSpec, FixedWeight, MeanReversion,
    SmaCross,
};

use crate::config::{Config, StrategyConfig};

/// `initial_cash` 的下界（不含）。
pub const INITIAL_CASH_MIN_EXCLUSIVE: f64 = 0.0;

/// 所有 bps 费率字段（`slippage_bps`/`commission_bps`/`stamp_bps`）以及 `min_commission`
/// 的下界（含）。`min_commission` 严格说不是"bps 字段"（它是绝对金额），但同样必须非负，
/// 复用同一个常量值（裁量决定，见回报里的裁量决定清单）。
pub const MIN_NONNEGATIVE: f64 = 0.0;

/// `engine.cash_yield_annual_pct` 的合法范围（M25，含两端）：0 是"不计息"（跟不配置
/// 这个字段等价），20 是上界——防止手滑把百分比意图（如"年化 1.5%"）打成十进制小数
/// （如误填 150），现实里现金活期/货基收益率远到不了 20% 年化。
pub const CASH_YIELD_ANNUAL_PCT_MIN_INCLUSIVE: f64 = 0.0;
pub const CASH_YIELD_ANNUAL_PCT_MAX_INCLUSIVE: f64 = 20.0;

/// `[walkforward].train_days` 下界（SPEC-M4-增量.md §3）。
pub const MIN_TRAIN_DAYS: usize = 126;
/// `[walkforward].test_days` 下界，同时也是"末尾窗口至少保留多少天才不丢弃"的门槛
/// （SPEC-M4-增量.md §1/§3 用的是同一个数字，这里复用同一个常量，不搞两个同值的名字）。
pub const MIN_TEST_DAYS: usize = 21;
/// `[walkforward].metric` 的合法取值。
pub const VALID_METRICS: [&str; 3] = ["sharpe", "calmar", "total_return"];

/// 校验 data/engine/cost 这三块 + `benchmark`——`run` 和 `walkforward` 两条命令共用的部分。
/// `strategy`（仅 `run` 需要）和 `walkforward`（仅 `walkforward` 需要）分别在各自的
/// 校验函数里再检查，不在这里检查（因为两条命令里恰好只有一个是必需的）。
fn validate_common(cfg: &Config) -> Result<(), ConfigError> {
    match cfg.data.mode {
        crate::config::DataMode::Files => {
            if cfg.data.files.is_empty() {
                return Err(ConfigError {
                    field: "data.files".to_string(),
                    value: "{}".to_string(),
                    expected: "至少一个 symbol -> csv 路径".to_string(),
                });
            }
        }
        // SPEC-M26-增量.md §4：universe 模式不写 [data.files]（标的池由清单+日线目录
        // 动态装配），但 data_dir 必须显式给出——没有合理的缺省值可以退化（无法定位
        // 磁盘上的日线数据）。清单来源（`universe_manifest_dir` 单快照 | `history_
        // manifest_dir` 逐清单时点解析，SPEC §8 阶段1/阶段3）二选一，恰好一个：都不给
        // 无法定位清单，都给是"两条装配路径都能跑、悄悄选一个"的歧义，两种情形都结构化
        // 拒绝，不是靠调用方（main.rs）自己约定优先级来"悄悄选定"。
        crate::config::DataMode::Universe => {
            if cfg.data.data_dir.is_none() {
                return Err(ConfigError {
                    field: "data.data_dir".to_string(),
                    value: "<missing>".to_string(),
                    expected: "mode = \"universe\" 时必须给出日线目录".to_string(),
                });
            }
            match (
                &cfg.data.universe_manifest_dir,
                &cfg.data.history_manifest_dir,
            ) {
                (None, None) => {
                    return Err(ConfigError {
                        field: "data.universe_manifest_dir".to_string(),
                        value: "<missing>".to_string(),
                        expected: "mode = \"universe\" 时必须给出 universe_manifest_dir（单快照，\
                            SPEC-M26-增量.md §8 阶段1）或 history_manifest_dir（逐清单时点解析，\
                            §8 阶段3）二者之一"
                            .to_string(),
                    });
                }
                (Some(_), Some(_)) => {
                    return Err(ConfigError {
                        field: "data.history_manifest_dir".to_string(),
                        value: "<both set>".to_string(),
                        expected: "universe_manifest_dir 与 history_manifest_dir 互斥（前者单快照\
                            套全历史，后者逐清单时点解析），只能设置一个"
                            .to_string(),
                    });
                }
                _ => {}
            }
        }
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
    check_nonnegative("cost.impact_k", cfg.cost.impact_k)?;
    if let Some(cap) = cfg.cost.impact_cap_bps {
        check_nonnegative("cost.impact_cap_bps", cap)?;
    }
    // M19 裁量决定：`impact_k > 0`（真的启用了冲击滑点）时必须显式给出封顶。不封顶
    // 的冲击滑点在流动性极差的小票 + 大单组合下可以产生离谱到失真的滑点数字
    // （这项特性存在的意义正是量化小票流动性风险，越是这种场景越不该允许"忘了设
    // 上限"这种配置静默通过）——不是"impact_k 本身不安全"，是"没有上限的 impact_k"
    // 不安全,强制用户对这个数字有意识地做一次决定。
    if cfg.cost.impact_k > 0.0 && cfg.cost.impact_cap_bps.is_none() {
        return Err(ConfigError {
            field: "cost.impact_cap_bps".to_string(),
            value: "<missing>".to_string(),
            expected: "cost.impact_k > 0 时必须显式设置 impact_cap_bps（防止无上限的冲击滑点在小票+大单场景下产生离谱数字）".to_string(),
        });
    }

    if let Some(pct) = cfg.engine.cash_yield_annual_pct
        && !(CASH_YIELD_ANNUAL_PCT_MIN_INCLUSIVE..=CASH_YIELD_ANNUAL_PCT_MAX_INCLUSIVE)
            .contains(&pct)
    {
        return Err(ConfigError {
            field: "engine.cash_yield_annual_pct".to_string(),
            value: pct.to_string(),
            expected: format!(
                "[{CASH_YIELD_ANNUAL_PCT_MIN_INCLUSIVE}, {CASH_YIELD_ANNUAL_PCT_MAX_INCLUSIVE}]"
            ),
        });
    }

    if let Some(risk) = &cfg.risk {
        validate_risk_config(risk)?;
    }

    if let Some(exit) = &cfg.exit {
        validate_exit_config(exit)?;
    }

    if let Some(sig) = &cfg.significance {
        validate_significance_config(sig)?;
    }

    validate_benchmark_symbol(cfg)?;

    build_strategy(&cfg.benchmark, "benchmark", &cfg.data.files)?;

    Ok(())
}

/// `[benchmark].symbol`（#26 amihud 复测任务书第一步）：files 模式下单标的基准装配
/// （main.rs/walkforward.rs 用它单独装配一份"只含这一个标的"的 `MarketData` 跑
/// `buy_and_hold`，见 `config::StrategyConfig::symbol` 的文档）。
///
/// 这里检查全部三条冲突规则，**故意不下沉到 `build_strategy`**（那个函数在真实回测
/// 时也被 `run_backtest` 复用来构造每个窗口/候选的 `Strategy` 实例，传的 `role`
/// 参数在那种场景下是任意调试标签、不是"这是不是 `[benchmark]`"的策略层判断依据——
/// 见 `build_strategy` 文档里记录的真实教训：如果在那里按 `role != "benchmark"`
/// 拒绝，会在 walk-forward 每个窗口真实跑基准时把自己合法的 `[benchmark]` 也拒了）：
/// 1. `kind` 必须是 `"buy_and_hold"`（不是这个 kind 时单独装配的单标的 `MarketData`
///    对 `equal_weight_hold` 等策略而言"能构造但无意义"，跟 universe 模式下同一类
///    理由一致）。
/// 2. `data.mode = "files"` 时，给出的标的必须是 `[data.files]` 里已经声明过的
///    品种之一（否则会一路跑到"文件不存在"这种不知所云的报错）。
/// 3. `data.mode = "universe"` 时不支持这个字段（那边已经有自己固定的单标的基准
///    装配，见 `config::UNIVERSE_DEFAULT_BENCHMARK_SYMBOL`）。
fn validate_benchmark_symbol(cfg: &Config) -> Result<(), ConfigError> {
    let Some(sym) = &cfg.benchmark.symbol else {
        return Ok(());
    };
    if cfg.benchmark.kind != "buy_and_hold" {
        return Err(ConfigError {
            field: "benchmark.symbol".to_string(),
            value: sym.clone(),
            expected: "仅 benchmark.kind = \"buy_and_hold\" 时才能设置 symbol".to_string(),
        });
    }
    match cfg.data.mode {
        crate::config::DataMode::Files => {
            if !cfg.data.files.contains_key(sym) {
                return Err(ConfigError {
                    field: "benchmark.symbol".to_string(),
                    value: sym.clone(),
                    expected: format!(
                        "必须是 data.files 里已声明的标的之一（当前声明的标的: {:?}）",
                        cfg.data.files.keys().collect::<Vec<_>>()
                    ),
                });
            }
        }
        crate::config::DataMode::Universe => {
            return Err(ConfigError {
                field: "benchmark.symbol".to_string(),
                value: sym.clone(),
                expected: "universe 模式下不支持这个字段（该模式下对照A基准固定用 \
                    UNIVERSE_DEFAULT_BENCHMARK_SYMBOL 单独装配，见 config.rs）"
                    .to_string(),
            });
        }
    }
    Ok(())
}

/// `[strategy]`/`walkforward.grid[i]` 也复用 `StrategyConfig` 类型，但 `symbol` 字段
/// 只对 `[benchmark]` 有消费点——结构化拒绝，不是静默忽略（CLAUDE.md 一贯纪律：不留
/// "设了但没用"的暗坑）。跟 `validate_benchmark_symbol` 分开一个函数、由调用方各自
/// 传入自己的字段名前缀（`"strategy"` / `"walkforward.grid[i]"`），因为这条规则本身
/// 跟 `[benchmark]` 无关，不需要访问完整 `Config`。
fn reject_symbol_field(cfg: &StrategyConfig, field_prefix: &str) -> Result<(), ConfigError> {
    if let Some(sym) = &cfg.symbol {
        return Err(ConfigError {
            field: format!("{field_prefix}.symbol"),
            value: sym.clone(),
            expected: "symbol 仅 [benchmark] 支持（单标的基准装配）；这个配置块不支持这个字段"
                .to_string(),
        });
    }
    Ok(())
}

/// `[significance].bootstrap_samples` 的合法范围（SPEC-M7-增量.md §3）。跟
/// `crate::significance::{MIN,MAX}_BOOTSTRAP_SAMPLES` 是同一对数字——`schema.rs`
/// 的绑定测试比对的是这里（校验代码里的权威值），不是 `significance.rs` 里的
/// （那两个常量只是给 `bootstrap_samples` 越界报错的下一步建议提供同一份数字，
/// 两处如果不小心分叉，`schema_bounds_match_validation_consts` 会先挂）。
pub const MIN_BOOTSTRAP_SAMPLES: usize = crate::significance::MIN_BOOTSTRAP_SAMPLES;
pub const MAX_BOOTSTRAP_SAMPLES: usize = crate::significance::MAX_BOOTSTRAP_SAMPLES;

pub fn validate_significance_config(
    sig: &crate::config::SignificanceConfig,
) -> Result<(), ConfigError> {
    if !(MIN_BOOTSTRAP_SAMPLES..=MAX_BOOTSTRAP_SAMPLES).contains(&sig.bootstrap_samples) {
        return Err(ConfigError {
            field: "significance.bootstrap_samples".to_string(),
            value: sig.bootstrap_samples.to_string(),
            expected: format!("[{MIN_BOOTSTRAP_SAMPLES}, {MAX_BOOTSTRAP_SAMPLES}]"),
        });
    }
    Ok(())
}

/// `[risk]` 的三项各自独立可选，但每项内部若有多个字段，要求成对出现（SPEC-M5-增量.md
/// §3 的例子里 `max_drawdown`/`cooldown_days` 总是一起出现，`vol_target_annual`/
/// `vol_lookback` 也是——单独给一半没有意义，无法算出该项的行为，所以在"该项到底要不要
/// 启用"这件事上，要求要么两个都写、要么都不写）。`max_position_weight` 只有一个字段，
/// 没有"成对"问题。
pub const MAX_DRAWDOWN_MIN_EXCLUSIVE: f64 = 0.0;
pub const MAX_DRAWDOWN_MAX_INCLUSIVE: f64 = 1.0;
pub const MIN_COOLDOWN_DAYS: usize = 1;
pub const VOL_TARGET_ANNUAL_MIN_EXCLUSIVE: f64 = 0.0;
/// `vol_lookback` 下界是 2，不是 1——样本标准差(ddof=1)在 n=1 时除以 (n-1)=0，
/// 会产生除零；至少要 2 个收益率样本才有定义。
pub const MIN_VOL_LOOKBACK: usize = 2;
pub const MAX_POSITION_WEIGHT_MIN_EXCLUSIVE: f64 = 0.0;
pub const MAX_POSITION_WEIGHT_MAX_INCLUSIVE: f64 = 1.0;

pub fn validate_risk_config(risk: &crate::config::RiskConfig) -> Result<(), ConfigError> {
    match (risk.max_drawdown, risk.cooldown_days) {
        (Some(max_drawdown), Some(cooldown_days)) => {
            if !(max_drawdown > MAX_DRAWDOWN_MIN_EXCLUSIVE
                && max_drawdown <= MAX_DRAWDOWN_MAX_INCLUSIVE)
            {
                return Err(ConfigError {
                    field: "risk.max_drawdown".to_string(),
                    value: max_drawdown.to_string(),
                    expected: format!(
                        "({MAX_DRAWDOWN_MIN_EXCLUSIVE}, {MAX_DRAWDOWN_MAX_INCLUSIVE}]"
                    ),
                });
            }
            if cooldown_days < MIN_COOLDOWN_DAYS {
                return Err(ConfigError {
                    field: "risk.cooldown_days".to_string(),
                    value: cooldown_days.to_string(),
                    expected: format!(">= {MIN_COOLDOWN_DAYS}"),
                });
            }
        }
        (None, None) => {}
        _ => {
            return Err(ConfigError {
                field: "risk.max_drawdown/cooldown_days".to_string(),
                value: format!(
                    "max_drawdown={:?}, cooldown_days={:?}",
                    risk.max_drawdown, risk.cooldown_days
                ),
                expected: "两者必须同时配置或同时不配置（回撤熔断需要两者才能确定行为）"
                    .to_string(),
            });
        }
    }

    match (risk.vol_target_annual, risk.vol_lookback) {
        (Some(vol_target_annual), Some(vol_lookback)) => {
            if vol_target_annual <= VOL_TARGET_ANNUAL_MIN_EXCLUSIVE {
                return Err(ConfigError {
                    field: "risk.vol_target_annual".to_string(),
                    value: vol_target_annual.to_string(),
                    expected: format!("> {VOL_TARGET_ANNUAL_MIN_EXCLUSIVE}"),
                });
            }
            if vol_lookback < MIN_VOL_LOOKBACK {
                return Err(ConfigError {
                    field: "risk.vol_lookback".to_string(),
                    value: vol_lookback.to_string(),
                    expected: format!(">= {MIN_VOL_LOOKBACK}"),
                });
            }
        }
        (None, None) => {}
        _ => {
            return Err(ConfigError {
                field: "risk.vol_target_annual/vol_lookback".to_string(),
                value: format!(
                    "vol_target_annual={:?}, vol_lookback={:?}",
                    risk.vol_target_annual, risk.vol_lookback
                ),
                expected: "两者必须同时配置或同时不配置（波动率目标缩放需要两者才能确定行为）"
                    .to_string(),
            });
        }
    }

    if let Some(max_position_weight) = risk.max_position_weight
        && !(max_position_weight > MAX_POSITION_WEIGHT_MIN_EXCLUSIVE
            && max_position_weight <= MAX_POSITION_WEIGHT_MAX_INCLUSIVE)
    {
        return Err(ConfigError {
            field: "risk.max_position_weight".to_string(),
            value: max_position_weight.to_string(),
            expected: format!(
                "({MAX_POSITION_WEIGHT_MIN_EXCLUSIVE}, {MAX_POSITION_WEIGHT_MAX_INCLUSIVE}]"
            ),
        });
    }

    Ok(())
}

/// `[exit]` 三类规则各自的合法范围（SPEC-M24-增量.md §8）。跟 `[risk]` 不同，这三项
/// 没有"必须成对出现"的关系——每类规则各自只有一个数值参数，独立校验即可。
pub const STOP_LOSS_PCT_MIN_EXCLUSIVE: f64 = 0.0;
pub const STOP_LOSS_PCT_MAX_INCLUSIVE: f64 = 1.0;
pub const TRAILING_STOP_PCT_MIN_EXCLUSIVE: f64 = 0.0;
pub const TRAILING_STOP_PCT_MAX_INCLUSIVE: f64 = 1.0;
/// 下界 1，不是 0——`time_stop_days=0` 会在建仓当天本身就参与评估，"持有满 0 个
/// 交易日"没有实际意义（跟 `risk.cooldown_days` 下界 1 的同一个理由）。
pub const MIN_TIME_STOP_DAYS: usize = 1;
pub const VALID_EXIT_TRIGGERS: [&str; 2] = ["low", "close"];

pub fn validate_exit_config(exit: &crate::config::ExitConfig) -> Result<(), ConfigError> {
    if let Some(trigger) = &exit.trigger
        && !VALID_EXIT_TRIGGERS.contains(&trigger.as_str())
    {
        return Err(ConfigError {
            field: "exit.trigger".to_string(),
            value: trigger.clone(),
            expected: "low | close".to_string(),
        });
    }

    if let Some(pct) = exit.stop_loss_pct
        && !(pct > STOP_LOSS_PCT_MIN_EXCLUSIVE && pct <= STOP_LOSS_PCT_MAX_INCLUSIVE)
    {
        return Err(ConfigError {
            field: "exit.stop_loss_pct".to_string(),
            value: pct.to_string(),
            expected: format!("({STOP_LOSS_PCT_MIN_EXCLUSIVE}, {STOP_LOSS_PCT_MAX_INCLUSIVE}]"),
        });
    }

    if let Some(pct) = exit.trailing_stop_pct
        && !(pct > TRAILING_STOP_PCT_MIN_EXCLUSIVE && pct <= TRAILING_STOP_PCT_MAX_INCLUSIVE)
    {
        return Err(ConfigError {
            field: "exit.trailing_stop_pct".to_string(),
            value: pct.to_string(),
            expected: format!(
                "({TRAILING_STOP_PCT_MIN_EXCLUSIVE}, {TRAILING_STOP_PCT_MAX_INCLUSIVE}]"
            ),
        });
    }

    if let Some(n) = exit.time_stop_days
        && n < MIN_TIME_STOP_DAYS
    {
        return Err(ConfigError {
            field: "exit.time_stop_days".to_string(),
            value: n.to_string(),
            expected: format!(">= {MIN_TIME_STOP_DAYS}"),
        });
    }

    Ok(())
}

/// 校验整份配置：`quantbrew run` 用。在真正加载数据、跑引擎之前调用，任何一项不满足都
/// 在这里就失败退出，不会跑到一半才报错。
pub fn validate_config(cfg: &Config) -> Result<(), ConfigError> {
    validate_common(cfg)?;

    // SPEC-M26-增量.md §5（阶段1验收后补充裁决）：`universe` 模式下 `[benchmark].kind`
    // 强制为 `buy_and_hold`，结构化拒绝其他取值——横截面策略（`cs_momentum` 等）跑在
    // 单标的基准数据上（`main.rs` 为对照A单独装配的 510300 单标的市场数据）"能构造但
    // 无意义"：`equal_weight_hold`/`mean_reversion` 这类需要多标的截面的策略在只有
    // 一个标的的数据上会立刻被 N=1/截面为空之类的既有校验拒绝或产出没有实际含义的
    // 结果，不如在这里直接拦掉，不静默产出。只在 `run` 命令检查（`paper`/
    // `validate_walkforward_config` 已经在各自的校验函数里结构化拒绝了整个
    // `universe` 模式，不会走到这里）。
    if cfg.data.mode == crate::config::DataMode::Universe && cfg.benchmark.kind != "buy_and_hold" {
        return Err(ConfigError {
            field: "benchmark.kind".to_string(),
            value: cfg.benchmark.kind.clone(),
            expected:
                "universe 模式下必须为 \"buy_and_hold\"（见 SPEC-M26-增量.md §5 阶段1验收后补充裁决）"
                    .to_string(),
        });
    }

    let strat_cfg = cfg.strategy.as_ref().ok_or_else(|| ConfigError {
        field: "strategy".to_string(),
        value: "<missing>".to_string(),
        expected: "run 命令需要 [strategy] 块".to_string(),
    })?;
    // 复用 build_strategy 校验——它内部会调 SmaCross::new / BuyAndHold::new /
    // CsMomentum::new / EqualWeightHold::new / FixedWeight::new，也就是 qb-strategies
    // 那组权威校验规则；这里只丢弃构造出来的 Strategy 实例，只关心校验是否通过。
    // `cfg.data.files` 供 `EqualWeightHold`/`MeanReversion` 的 N（"运行期常量"，协调者
    // 澄清见 qb-strategies::EqualWeightHold 的文档注释）与 `FixedWeight` 的
    // "targets ⊆ data.files" 检查（SPEC-M29-增量.md §1）共用。
    reject_symbol_field(strat_cfg, "strategy")?;
    build_strategy(strat_cfg, "strategy", &cfg.data.files)?;

    Ok(())
}

/// 校验整份配置：`quantbrew paper` 用（SPEC-M6-增量.md §2）。`paper` 复用 `[strategy]`
/// 装配（同 `run`），所以校验规则跟 `validate_config` 几乎一样，只是额外要求 `[paper]`
/// 块存在——跟 `validate_walkforward_config` 要求 `[walkforward]` 存在是同一个模式。
/// `ledger_dir` 不允许是空路径（`PathBuf::new()`，对应 TOML 里写 `ledger_dir = ""`）：
/// 空路径会被当前工作目录本身吸收，`ledger.jsonl` 会直接写在仓库根目录，几乎必然是
/// 笔误而不是有意为之。`inception_date` 本身（是不是"合理"的日期）留到加载数据之后
/// 检查——跟数据里实际有没有那一天的行情有关，这里拿不到 `MarketData`。
pub fn validate_paper_config(cfg: &Config) -> Result<(), ConfigError> {
    validate_common(cfg)?;

    // SPEC-M26-增量.md §4 报告裁量：paper 现阶段不支持 universe 模式，结构化拒绝而
    // 不是让它带着错误的指纹语义跑起来——`paper::fingerprint::compute_fingerprint`
    // 的"标的池"集合来自调用方传入的 `cfg.data.files.keys()`，universe 模式下这个
    // 集合是空的，指纹会完全检测不到"清单/日线目录变了"，比没有指纹更误导（用户会
    // 以为台账被保护起来了，实际上任何数据变化都不会触发 --rebase 提示）。等
    // universe 模式的指纹语义（纳入清单快照标识）定下来再放开，不在本阶段范围。
    if cfg.data.mode == crate::config::DataMode::Universe {
        return Err(ConfigError {
            field: "data.mode".to_string(),
            value: "universe".to_string(),
            expected: "paper 现阶段仅支持 \"files\"（universe 模式下数据指纹的标的池语义尚未定义，\
                会让 --rebase 校验失去意义，见 SPEC-M26-增量.md §4）"
                .to_string(),
        });
    }

    let strat_cfg = cfg.strategy.as_ref().ok_or_else(|| ConfigError {
        field: "strategy".to_string(),
        value: "<missing>".to_string(),
        expected: "paper 命令需要 [strategy] 块（模拟盘跑的就是这份策略）".to_string(),
    })?;
    reject_symbol_field(strat_cfg, "strategy")?;
    build_strategy(strat_cfg, "strategy", &cfg.data.files)?;

    let paper = cfg.paper.as_ref().ok_or_else(|| ConfigError {
        field: "paper".to_string(),
        value: "<missing>".to_string(),
        expected: "paper 命令需要 [paper] 块（inception_date + ledger_dir）".to_string(),
    })?;

    if paper.ledger_dir.as_os_str().is_empty() {
        return Err(ConfigError {
            field: "paper.ledger_dir".to_string(),
            value: "\"\"".to_string(),
            expected: "非空路径（相对于当前工作目录），例如 \"paper_ledger\"".to_string(),
        });
    }

    Ok(())
}

/// 校验整份配置：`quantbrew walkforward` 用（SPEC-M4-增量.md §3）：
/// `train_days >= 126`、`test_days >= 21`、`metric` 合法、`grid` 非空且每项都过既有
/// 策略校验。**不**在这里检查"数据总长度 >= train_days+test_days"——那一项需要已加载的
/// `MarketData`，属于加载数据之后的检查，在 `walkforward.rs` 里单独做。
pub fn validate_walkforward_config(cfg: &Config) -> Result<(), ConfigError> {
    validate_common(cfg)?;

    // SPEC-M26-增量.md §8 阶段1范围之外：walkforward 尚未打通 universe 装配（`walkforward.rs`
    // 自己独立调用 `qb_data::load_market_data(&cfg.data.files, ...)`，universe 模式下
    // `cfg.data.files` 是空的，不拦住的话会一路跑到"行情数据为空"这类不知所云的报错）。
    // 结构化拒绝，等 universe 装配打通 walkforward 再放开。
    if cfg.data.mode == crate::config::DataMode::Universe {
        return Err(ConfigError {
            field: "data.mode".to_string(),
            value: "universe".to_string(),
            expected: "walkforward 现阶段仅支持 \"files\"（universe 装配尚未接入 walkforward，见 SPEC-M26-增量.md §8）"
                .to_string(),
        });
    }

    let wf = cfg.walkforward.as_ref().ok_or_else(|| ConfigError {
        field: "walkforward".to_string(),
        value: "<missing>".to_string(),
        expected: "walkforward 命令需要 [walkforward] 块".to_string(),
    })?;

    if wf.train_days < MIN_TRAIN_DAYS {
        return Err(ConfigError {
            field: "walkforward.train_days".to_string(),
            value: wf.train_days.to_string(),
            expected: format!(">= {MIN_TRAIN_DAYS}"),
        });
    }
    if wf.test_days < MIN_TEST_DAYS {
        return Err(ConfigError {
            field: "walkforward.test_days".to_string(),
            value: wf.test_days.to_string(),
            expected: format!(">= {MIN_TEST_DAYS}"),
        });
    }
    if !VALID_METRICS.contains(&wf.metric.as_str()) {
        return Err(ConfigError {
            field: "walkforward.metric".to_string(),
            value: wf.metric.clone(),
            expected: VALID_METRICS.join(" | "),
        });
    }
    if wf.grid.is_empty() {
        return Err(ConfigError {
            field: "walkforward.grid".to_string(),
            value: "[]".to_string(),
            expected: "至少一组参数".to_string(),
        });
    }

    for (i, grid_cfg) in wf.grid.iter().enumerate() {
        reject_symbol_field(grid_cfg, &format!("walkforward.grid[{i}]"))?;
        build_strategy(grid_cfg, &format!("walkforward.grid[{i}]"), &cfg.data.files)?;
    }

    // SPEC-M4-增量.md §5：warmup_days >= 网格中最大 lookback + 5。校验放在 grid 本身
    // 校验通过之后——这样 max_lookback 至少是从"合法"的网格算出来的，不会把一个本身
    // 就非法的 lookback 值算进建议值里。
    let max_lookback = wf.grid.iter().map(required_history).max().unwrap_or(0);
    let min_warmup_days = max_lookback + WARMUP_SAFETY_MARGIN;
    if wf.warmup_days < min_warmup_days {
        return Err(ConfigError {
            field: "walkforward.warmup_days".to_string(),
            value: wf.warmup_days.to_string(),
            expected: format!(
                ">= {min_warmup_days}（网格中最大 lookback={max_lookback} + {WARMUP_SAFETY_MARGIN}，建议直接设成 {min_warmup_days}）"
            ),
        });
    }

    Ok(())
}

/// 网格上限（SPEC-M31-增量.md §1："网格上限硬编码 ≤10 项，§6.18 纪律入法"）——只
/// `quantbrew experiment` 检查，`quantbrew walkforward` 本身不受限（零回归：既有的
/// `walkforward` 配置/测试用不到这条新规则）。
pub const MAX_EXPERIMENT_GRID_SIZE: usize = 10;
/// `param_scan` 至少要有两组参数才谈得上"扫描"（单项网格退化成 `strategy_gate`）。
pub const MIN_PARAM_SCAN_GRID_SIZE: usize = 2;

/// 校验一份"假设规格"（SPEC-M31-增量.md §1）：`quantbrew experiment` 用。假设规格在
/// 字段形状上就是一份完整的 walk-forward 配置（`[data]`/`[engine]`/`[cost]`/
/// `[benchmark]`/`[walkforward]`），复用 [`validate_walkforward_config`] 做那部分的
/// 校验（train_days/test_days/metric/grid 非空且每项合法/warmup_days 下界/universe
/// 模式拒绝）——不重新写一遍这些规则。这里只加 M31 特有的三条：
/// 1. `[kind]` 必须存在；
/// 2. `[significance]` 必须存在（experiment 的核心判据数字全部来自这一段，跟
///    `run`/`walkforward` 里"整段可选"不同——没有它,判决台没有数字可判）；
/// 3. 网格形状按 `kind` 分别约束（`factor_gate`/`strategy_gate` 恰好一项，
///    `param_scan` 2~10 项；`≤10` 的硬上限对全部三种 kind 都生效）。
pub fn validate_hypothesis_spec(cfg: &Config) -> Result<(), ConfigError> {
    let kind = cfg.kind.ok_or_else(|| ConfigError {
        field: "kind".to_string(),
        value: "<missing>".to_string(),
        expected: "factor_gate | param_scan | strategy_gate（SPEC-M31-增量.md §1）".to_string(),
    })?;

    validate_walkforward_config(cfg)?;

    if cfg.significance.is_none() {
        return Err(ConfigError {
            field: "significance".to_string(),
            value: "<missing>".to_string(),
            expected: "quantbrew experiment 需要 [significance]（判决台的核心指标\
                P(超额>0)/多重检验校正都来自这一段，不像 run/walkforward 那样整段可选）"
                .to_string(),
        });
    }

    let wf = cfg
        .walkforward
        .as_ref()
        .expect("validate_walkforward_config 已确认 [walkforward] 存在");
    let grid_len = wf.grid.len();

    if grid_len > MAX_EXPERIMENT_GRID_SIZE {
        return Err(ConfigError {
            field: "walkforward.grid".to_string(),
            value: grid_len.to_string(),
            expected: format!("<= {MAX_EXPERIMENT_GRID_SIZE}（SPEC-M31-增量.md §1 硬上限）"),
        });
    }

    match kind {
        crate::config::ExperimentKind::FactorGate => {
            if grid_len != 1 {
                return Err(ConfigError {
                    field: "walkforward.grid".to_string(),
                    value: grid_len.to_string(),
                    expected: "factor_gate 恰好一项（单因子证据关，测的是一个因子的信号，\
                        不是网格扫描）"
                        .to_string(),
                });
            }
            let candidate = &wf.grid[0];
            let factor_count = candidate.factors.as_ref().map(|f| f.len()).unwrap_or(0);
            if candidate.kind != "factor_combo" || factor_count != 1 {
                return Err(ConfigError {
                    field: "walkforward.grid[0]".to_string(),
                    value: format!("kind=\"{}\", factors 数=[{factor_count}]", candidate.kind),
                    expected: "kind=\"factor_combo\" 且恰好一个 [[walkforward.grid.factors]]\
                        （单因子）"
                        .to_string(),
                });
            }
        }
        crate::config::ExperimentKind::ParamScan => {
            if !(MIN_PARAM_SCAN_GRID_SIZE..=MAX_EXPERIMENT_GRID_SIZE).contains(&grid_len) {
                return Err(ConfigError {
                    field: "walkforward.grid".to_string(),
                    value: grid_len.to_string(),
                    expected: format!(
                        "[{MIN_PARAM_SCAN_GRID_SIZE}, {MAX_EXPERIMENT_GRID_SIZE}]\
                        （参数扫描至少要有两组参数可比，否则退化成 strategy_gate）"
                    ),
                });
            }
        }
        crate::config::ExperimentKind::StrategyGate => {
            if grid_len != 1 {
                return Err(ConfigError {
                    field: "walkforward.grid".to_string(),
                    value: grid_len.to_string(),
                    expected: "strategy_gate 恰好一项（一份完整候选策略参数，不是网格扫描）"
                        .to_string(),
                });
            }
        }
    }

    Ok(())
}

/// `warmup_days` 下界公式里的安全余量（SPEC-M4-增量.md §5："网格中最大 lookback + 5"）。
const WARMUP_SAFETY_MARGIN: usize = 5;

/// 一份策略参数需要多少天历史才能产出第一个有效值——用来算 `warmup_days` 的下界。
/// 裁量决定（见回报里的裁量决定清单）：`cs_momentum` 是 `lookback`；`sma_cross` 是
/// `slow`（慢线窗口填满前 SMA 无定义，是它真正的"热身"门槛，不是 `fast`）；
/// `factor_combo`（SPEC-M5-增量.md §2 第 4 条："required_history = 各因子 lookback
/// 的最大值"）是 `factors` 列表里 lookback 的最大值；`buy_and_hold`/`equal_weight_hold`
/// 不需要历史（首次调用即可决策），记 0——但 `WARMUP_SAFETY_MARGIN` 仍然无条件生效，
/// 所以纯 buy_and_hold/equal_weight_hold 网格的 `warmup_days` 下界也至少是 5，不是 0
/// （详见回报里对这一点的讨论）。
pub(crate) fn required_history(cfg: &StrategyConfig) -> usize {
    match cfg.kind.as_str() {
        "cs_momentum" => cfg
            .lookback
            .unwrap_or(0)
            .max(sizing_lookback_requirement(cfg)),
        "sma_cross" => cfg.slow.unwrap_or(0),
        "factor_combo" => cfg
            .factors
            .as_ref()
            .map(|fs| fs.iter().map(|f| f.lookback).max().unwrap_or(0))
            .unwrap_or(0)
            .max(sizing_lookback_requirement(cfg)),
        // SPEC-M8-增量.md §2："required_history = lookback+1"——契约给出的字面公式，
        // 跟 sma_cross/cs_momentum/factor_combo 都直接用 lookback 本身不同（+1 是这份
        // 契约的既定要求，不是从 `MeanReversion` 内部实现细节反推的）。
        "mean_reversion" => cfg.lookback.map(|lb| lb + 1).unwrap_or(0),
        // "buy_and_hold"/"equal_weight_hold"/"fixed_weight"：都是首次调用即可决策，
        // 不需要历史窗口（SPEC-M29-增量.md §1 对 fixed_weight 的显式声明：
        // required_history = 0，预热豁免——跟 buy_and_hold/equal_weight_hold 同一类
        // "无窗口"策略，落在下面这个默认分支里，不需要单独列一行）。
        _ => 0,
    }
}

/// SPEC-M23-增量.md §5："必须修正 `qb-cli::validate::required_history` 把
/// `sizing_lookback` 纳入 `max_lookback`"——只有 `sizing_kind == "inverse_volatility"`
/// 时 `sizing_lookback` 才是真实生效的历史需求（`equal_weight`/未配置时 sizer 根本
/// 不看历史，纳入进来只会无谓抬高 `warmup_days` 下界）。不校验 `sizing_lookback` 本身
/// 是否合法（那是 `qb_strategies::parse_sizing_kind` 的职责，在 `build_strategy` 里
/// 已经对 grid 每一项调用过一次）——这里只取字面值参与 max，不合法的值会在
/// `build_strategy` 那一步先被拒绝，走不到这里的计算被采信。
fn sizing_lookback_requirement(cfg: &StrategyConfig) -> usize {
    match cfg.sizing_kind.as_deref() {
        Some("inverse_volatility") => cfg.sizing_lookback.unwrap_or(0),
        _ => 0,
    }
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
/// 让错误信息能定位到具体是哪个配置块。`data_files` 是 `[data.files]` 本身（不再是单纯
/// 的标的数）：`equal_weight_hold`/`mean_reversion` 只用它的标的数（N，"运行期常量"，
/// 不是当日 bar 数），`fixed_weight`（SPEC-M29-增量.md §1）还要用它检查
/// "`targets` 里的标的必须都在 `data.files` 里"——这条跨字段规则只有在这里（build_strategy
/// 内部）才能同时看到 `StrategyConfig`（`targets`）和完整的 `data.files`，qb-strategies
/// 那边（`validate_fixed_weight`）不感知配置文件形状，管不了这条规则。
///
/// **`role` 不是"这份 `StrategyConfig` 扮演什么角色"的策略层判断依据**：加载期校验
/// （`validate_common`/`validate_config`/`validate_walkforward_config`）传的是干净的
/// `"strategy"`/`"benchmark"`/`"walkforward.grid[i]"`，但 `crate::backtest::run_backtest`
/// 在真实回测时把这个函数也当成"构造这次要跑的 Strategy 实例"的唯一入口复用，传的
/// `label` 是任意调试标签（如 `"wf-bench-w0"`、`"wf-train-w0-g3"`），跟"这是不是
/// `[benchmark]`"完全无关（见 `run_backtest` 文档）。`symbol`（#26 amihud 复测任务书
/// 第一步）"只有 `[benchmark]` 能设"这条策略层规则，如果写成"role != benchmark 就
/// 拒绝"，会在 walk-forward 每个窗口真实跑基准时把自己合法的 `[benchmark]` 也拒了
/// （`label="wf-bench-w{i}"` != `"benchmark"`）——这是真实踩过的坑，所以这条规则改在
/// `validate_benchmark_symbol`/`validate_config`/`validate_walkforward_config` 里对
/// 完整 `Config` 一次性检查，不下沉到这个运行时也复用的函数里。
pub fn build_strategy(
    cfg: &StrategyConfig,
    role: &str,
    data_files: &BTreeMap<String, PathBuf>,
) -> Result<Box<dyn Strategy>, ConfigError> {
    let symbol_count = data_files.len();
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
            // SPEC-M9-增量.md §1：两个都是可选字段，缺省 0（现行为，零回归）。
            let rank_buffer = cfg.rank_buffer.unwrap_or(0);
            let min_hold_days = cfg.min_hold_days.unwrap_or(0);
            // SPEC-M23-增量.md §5：sizing_kind/sizing_lookback 是两个可选原始字段，
            // 原样打包成 `SizingSpec` 交给 `CsMomentum::new` 内部解析/校验（不在这里
            // 重复解析——唯一权威来源是 `qb_strategies::parse_sizing_kind`）。
            let sizing = qb_strategies::SizingSpec {
                kind: cfg.sizing_kind.clone(),
                lookback: cfg.sizing_lookback,
            };
            let strat = CsMomentum::new(
                lookback,
                top_k,
                rebalance_days,
                weight,
                rank_buffer,
                min_hold_days,
                sizing,
            )
            .map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        "equal_weight_hold" => {
            let weight = cfg.weight.ok_or_else(|| missing("weight", "equal_weight_hold 需要 weight 字段"))?;
            let strat = EqualWeightHold::new(weight, symbol_count).map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        "factor_combo" => {
            let factors_cfg = cfg
                .factors
                .as_ref()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| missing("factors", "factor_combo 需要至少一个 [[strategy.factors]] 条目"))?;
            let factors: Vec<FactorSpec> = factors_cfg
                .iter()
                .map(|f| FactorSpec {
                    name: f.name.clone(),
                    lookback: f.lookback,
                    weight: f.weight,
                })
                .collect();
            let top_k = cfg.top_k.ok_or_else(|| missing("top_k", "factor_combo 需要 top_k 字段"))?;
            let rebalance_days = cfg
                .rebalance_days
                .ok_or_else(|| missing("rebalance_days", "factor_combo 需要 rebalance_days 字段"))?;
            let weight = cfg.weight.ok_or_else(|| missing("weight", "factor_combo 需要 weight 字段"))?;
            // SPEC-M9-增量.md §1：两个都是可选字段，缺省 0（现行为，零回归）。
            let rank_buffer = cfg.rank_buffer.unwrap_or(0);
            let min_hold_days = cfg.min_hold_days.unwrap_or(0);
            // SPEC-M23-增量.md §5：同 `cs_momentum` 分支，见上面的注释。
            let sizing = qb_strategies::SizingSpec {
                kind: cfg.sizing_kind.clone(),
                lookback: cfg.sizing_lookback,
            };
            let strat = FactorCombo::new(
                factors,
                top_k,
                rebalance_days,
                weight,
                rank_buffer,
                min_hold_days,
                sizing,
            )
            .map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        "mean_reversion" => {
            let lookback = cfg.lookback.ok_or_else(|| missing("lookback", "mean_reversion 需要 lookback 字段"))?;
            let entry_z = cfg.entry_z.ok_or_else(|| missing("entry_z", "mean_reversion 需要 entry_z 字段"))?;
            let exit_z = cfg.exit_z.ok_or_else(|| missing("exit_z", "mean_reversion 需要 exit_z 字段"))?;
            let weight = cfg.weight.ok_or_else(|| missing("weight", "mean_reversion 需要 weight 字段"))?;
            let strat = MeanReversion::new(lookback, entry_z, exit_z, weight, symbol_count).map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        "fixed_weight" => {
            let targets_cfg = cfg
                .targets
                .as_ref()
                .filter(|m| !m.is_empty())
                .ok_or_else(|| missing("targets", "fixed_weight 需要至少一个 [strategy.targets] 条目"))?;
            let rebalance_days = cfg
                .rebalance_days
                .ok_or_else(|| missing("rebalance_days", "fixed_weight 需要 rebalance_days 字段"))?;
            // SPEC-M29-增量.md §1："targets 里的标的必须都在 data.files"——这条跨字段
            // 规则只在这里检查（见 build_strategy 文档），qb_strategies::validate_fixed_weight
            // 不感知配置文件形状，管不了这条。
            for sym in targets_cfg.keys() {
                if !data_files.contains_key(sym) {
                    return Err(ConfigError {
                        field: format!("{role}.targets"),
                        value: sym.clone(),
                        expected: format!(
                            "必须是 data.files 里已声明的标的之一（当前声明的标的: {:?}）",
                            data_files.keys().collect::<Vec<_>>()
                        ),
                    });
                }
            }
            let targets: BTreeMap<Symbol, f64> = targets_cfg
                .iter()
                .map(|(sym, w)| (Symbol::from(sym.clone()), *w))
                .collect();
            let strat = FixedWeight::new(targets, rebalance_days).map_err(|e| e.prefixed(role))?;
            Ok(Box::new(strat))
        }
        other => Err(ConfigError {
            field: format!("{role}.kind"),
            value: other.to_string(),
            expected: "sma_cross | buy_and_hold | cs_momentum | equal_weight_hold | factor_combo | mean_reversion | fixed_weight".to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CostConfig, DataConfig, EngineConfig, PaperConfig};
    use chrono::NaiveDate;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn base_config() -> Config {
        let mut files = BTreeMap::new();
        files.insert("AAA".to_string(), PathBuf::from("data/AAA_daily.csv"));
        Config {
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
                initial_cash: 100_000.0,
                rules: "ashare".to_string(),
                slippage_bps: 2.0,
                cash_yield_annual_pct: None,
            },
            cost: CostConfig {
                commission_bps: 2.5,
                min_commission: 5.0,
                stamp_bps: 5.0,
                impact_k: 0.0,
                impact_cap_bps: None,
            },
            strategy: Some(StrategyConfig {
                kind: "sma_cross".to_string(),
                fast: Some(20),
                slow: Some(60),
                weight: Some(0.95),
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
            }),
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
            walkforward: None,
            risk: None,
            exit: None,
            paper: None,
            significance: None,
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

    // --- SPEC-M26-增量.md §4：`data.mode = "universe"` ---

    #[test]
    fn universe_mode_with_empty_files_and_dirs_present_is_accepted() {
        let mut cfg = base_config();
        cfg.data.mode = crate::config::DataMode::Universe;
        cfg.data.files.clear();
        cfg.data.data_dir = Some(PathBuf::from("data/ashare"));
        cfg.data.universe_manifest_dir = Some(PathBuf::from("data/universe"));
        assert!(
            validate_config(&cfg).is_ok(),
            "universe 模式不应该因为 data.files 是空的而被拒绝"
        );
    }

    #[test]
    fn universe_mode_missing_data_dir_is_rejected() {
        let mut cfg = base_config();
        cfg.data.mode = crate::config::DataMode::Universe;
        cfg.data.files.clear();
        cfg.data.universe_manifest_dir = Some(PathBuf::from("data/universe"));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "data.data_dir");
    }

    #[test]
    fn universe_mode_missing_manifest_dir_is_rejected() {
        let mut cfg = base_config();
        cfg.data.mode = crate::config::DataMode::Universe;
        cfg.data.files.clear();
        cfg.data.data_dir = Some(PathBuf::from("data/ashare"));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "data.universe_manifest_dir");
    }

    // --- SPEC-M26-增量.md §8 阶段3：`data.history_manifest_dir` 二选一 ---

    #[test]
    fn universe_mode_with_history_manifest_dir_only_is_accepted() {
        let mut cfg = base_config();
        cfg.data.mode = crate::config::DataMode::Universe;
        cfg.data.files.clear();
        cfg.data.data_dir = Some(PathBuf::from("data/ashare"));
        cfg.data.history_manifest_dir = Some(PathBuf::from("data/universe_history"));
        assert!(
            validate_config(&cfg).is_ok(),
            "只设置 history_manifest_dir（不设 universe_manifest_dir）应该是合法的，\
            SPEC §8 阶段3二选一的另一支"
        );
    }

    #[test]
    fn universe_mode_with_both_manifest_dirs_set_is_rejected() {
        let mut cfg = base_config();
        cfg.data.mode = crate::config::DataMode::Universe;
        cfg.data.files.clear();
        cfg.data.data_dir = Some(PathBuf::from("data/ashare"));
        cfg.data.universe_manifest_dir = Some(PathBuf::from("data/universe"));
        cfg.data.history_manifest_dir = Some(PathBuf::from("data/universe_history"));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(
            err.field, "data.history_manifest_dir",
            "两个清单来源同时设置是歧义，必须结构化拒绝，不能悄悄选一个"
        );
    }

    #[test]
    fn universe_mode_is_rejected_for_paper() {
        let mut cfg = base_config();
        cfg.data.mode = crate::config::DataMode::Universe;
        cfg.data.files.clear();
        cfg.data.data_dir = Some(PathBuf::from("data/ashare"));
        cfg.data.universe_manifest_dir = Some(PathBuf::from("data/universe"));
        cfg.paper = Some(PaperConfig {
            inception_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            ledger_dir: PathBuf::from("paper_ledger"),
        });
        let err = validate_paper_config(&cfg).unwrap_err();
        assert_eq!(err.field, "data.mode");
    }

    #[test]
    fn universe_mode_is_rejected_for_walkforward() {
        let mut cfg = base_config();
        cfg.data.mode = crate::config::DataMode::Universe;
        cfg.data.files.clear();
        cfg.data.data_dir = Some(PathBuf::from("data/ashare"));
        cfg.data.universe_manifest_dir = Some(PathBuf::from("data/universe"));
        cfg.walkforward = Some(crate::config::WalkForwardConfig {
            train_days: MIN_TRAIN_DAYS,
            test_days: MIN_TEST_DAYS,
            metric: "sharpe".to_string(),
            grid: vec![cfg.benchmark.clone()],
            warmup_days: 0,
            embargo_days: 0,
        });
        let err = validate_walkforward_config(&cfg).unwrap_err();
        assert_eq!(err.field, "data.mode");
    }

    // --- SPEC-M6-增量.md §2：`[paper]` / `validate_paper_config` ---

    #[test]
    fn valid_paper_config_passes() {
        let mut cfg = base_config();
        cfg.paper = Some(PaperConfig {
            inception_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            ledger_dir: PathBuf::from("paper_ledger"),
        });
        assert!(validate_paper_config(&cfg).is_ok());
    }

    #[test]
    fn paper_config_missing_paper_block_is_rejected() {
        let cfg = base_config(); // base_config() 的 paper 字段是 None。
        let err = validate_paper_config(&cfg).unwrap_err();
        assert_eq!(err.field, "paper");
    }

    #[test]
    fn paper_config_missing_strategy_block_is_rejected() {
        let mut cfg = base_config();
        cfg.strategy = None;
        cfg.paper = Some(PaperConfig {
            inception_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            ledger_dir: PathBuf::from("paper_ledger"),
        });
        let err = validate_paper_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy");
    }

    // --- #26 amihud 复测任务书第一步：`[benchmark].symbol` 单标的基准装配 ---

    #[test]
    fn benchmark_symbol_matching_a_declared_file_and_buy_and_hold_kind_passes() {
        let mut cfg = base_config();
        cfg.benchmark.symbol = Some("AAA".to_string());
        assert!(
            validate_config(&cfg).is_ok(),
            "symbol 指向 data.files 里已声明的标的、kind=buy_and_hold，应该通过"
        );
    }

    #[test]
    fn benchmark_symbol_not_in_data_files_is_rejected() {
        let mut cfg = base_config();
        cfg.benchmark.symbol = Some("ZZZ".to_string()); // base_config() 只声明了 "AAA"。
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "benchmark.symbol");
    }

    #[test]
    fn benchmark_symbol_with_non_buy_and_hold_kind_is_rejected() {
        let mut cfg = base_config();
        cfg.benchmark.kind = "equal_weight_hold".to_string();
        cfg.benchmark.symbol = Some("AAA".to_string());
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "benchmark.symbol");
    }

    #[test]
    fn benchmark_symbol_in_universe_mode_is_rejected() {
        let mut cfg = base_config();
        cfg.data.mode = crate::config::DataMode::Universe;
        cfg.data.files.clear();
        cfg.data.data_dir = Some(PathBuf::from("data/ashare"));
        cfg.data.universe_manifest_dir = Some(PathBuf::from("data/universe"));
        cfg.benchmark.symbol = Some("510300".to_string());
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(
            err.field, "benchmark.symbol",
            "universe 模式下这个字段不支持（那边有自己固定的单标的基准装配），\
            应该在这里就被拦住，不是在别的检查点"
        );
    }

    #[test]
    fn strategy_symbol_field_is_rejected_not_silently_ignored() {
        // symbol 只对 [benchmark] 有意义——[strategy] 设了这个字段不应该被静默忽略，
        // 应该结构化拒绝（build_strategy 里的 role 检查）。
        let mut cfg = base_config();
        cfg.strategy.as_mut().unwrap().symbol = Some("AAA".to_string());
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.symbol");
    }

    #[test]
    fn walkforward_grid_symbol_field_is_rejected_not_silently_ignored() {
        // 同上，walkforward.grid[i] 也复用 StrategyConfig，但 symbol 在那里同样没有
        // 消费点，应该结构化拒绝。
        let mut cfg = base_config();
        let mut grid_cfg = cfg.benchmark.clone();
        grid_cfg.symbol = Some("AAA".to_string());
        cfg.walkforward = Some(crate::config::WalkForwardConfig {
            train_days: MIN_TRAIN_DAYS,
            test_days: MIN_TEST_DAYS,
            metric: "sharpe".to_string(),
            grid: vec![grid_cfg],
            warmup_days: 5,
            embargo_days: 0,
        });
        let err = validate_walkforward_config(&cfg).unwrap_err();
        assert_eq!(err.field, "walkforward.grid[0].symbol");
    }

    // --- SPEC-M7-增量.md §3：`[significance]` / `validate_significance_config` ---

    #[test]
    fn significance_config_default_values_pass() {
        let mut cfg = base_config();
        cfg.significance = Some(crate::config::SignificanceConfig {
            bootstrap_samples: 2000,
            bootstrap_seed: 42,
        });
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn significance_config_samples_below_min_is_rejected() {
        let mut cfg = base_config();
        cfg.significance = Some(crate::config::SignificanceConfig {
            bootstrap_samples: 199,
            bootstrap_seed: 42,
        });
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "significance.bootstrap_samples");
    }

    #[test]
    fn significance_config_samples_above_max_is_rejected() {
        let mut cfg = base_config();
        cfg.significance = Some(crate::config::SignificanceConfig {
            bootstrap_samples: 100_001,
            bootstrap_seed: 42,
        });
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "significance.bootstrap_samples");
    }

    #[test]
    fn significance_config_boundary_values_are_accepted() {
        let mut cfg = base_config();
        cfg.significance = Some(crate::config::SignificanceConfig {
            bootstrap_samples: MIN_BOOTSTRAP_SAMPLES,
            bootstrap_seed: 0,
        });
        assert!(validate_config(&cfg).is_ok(), "下界本身应该合法");
        cfg.significance = Some(crate::config::SignificanceConfig {
            bootstrap_samples: MAX_BOOTSTRAP_SAMPLES,
            bootstrap_seed: 0,
        });
        assert!(validate_config(&cfg).is_ok(), "上界本身应该合法");
    }

    #[test]
    fn paper_config_empty_ledger_dir_is_rejected() {
        let mut cfg = base_config();
        cfg.paper = Some(PaperConfig {
            inception_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            ledger_dir: PathBuf::new(),
        });
        let err = validate_paper_config(&cfg).unwrap_err();
        assert_eq!(err.field, "paper.ledger_dir");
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

    // --- M25：engine.cash_yield_annual_pct 校验 ---

    #[test]
    fn cash_yield_annual_pct_absent_is_zero_regression() {
        let cfg = base_config();
        assert!(cfg.engine.cash_yield_annual_pct.is_none());
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn negative_cash_yield_annual_pct_is_rejected() {
        let mut cfg = base_config();
        cfg.engine.cash_yield_annual_pct = Some(-0.1);
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "engine.cash_yield_annual_pct");
    }

    #[test]
    fn cash_yield_annual_pct_above_max_is_rejected() {
        let mut cfg = base_config();
        cfg.engine.cash_yield_annual_pct = Some(20.1);
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "engine.cash_yield_annual_pct");
    }

    #[test]
    fn cash_yield_annual_pct_boundary_values_are_accepted() {
        let mut cfg = base_config();
        cfg.engine.cash_yield_annual_pct = Some(CASH_YIELD_ANNUAL_PCT_MIN_INCLUSIVE);
        assert!(validate_config(&cfg).is_ok(), "下界 0 本身应该合法");
        cfg.engine.cash_yield_annual_pct = Some(CASH_YIELD_ANNUAL_PCT_MAX_INCLUSIVE);
        assert!(validate_config(&cfg).is_ok(), "上界 20 本身应该合法");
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
    fn negative_impact_k_is_rejected() {
        let mut cfg = base_config();
        cfg.cost.impact_k = -1.0;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "cost.impact_k");
    }

    #[test]
    fn negative_impact_cap_bps_is_rejected() {
        let mut cfg = base_config();
        // 必须先给一个合法的 impact_k > 0，否则会先撞到"impact_k>0 时必填封顶"那条
        // 规则之前的路径（impact_k=0 时这里其实还没走到，因为默认 base_config 就是 0），
        // 但 impact_cap_bps 本身的非负检查跟 impact_k 是否 > 0 无关，用 Some(负数) 就
        // 能触发，不需要额外配 impact_k。
        cfg.cost.impact_cap_bps = Some(-10.0);
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "cost.impact_cap_bps");
    }

    #[test]
    fn impact_k_positive_without_cap_is_rejected() {
        let mut cfg = base_config();
        cfg.cost.impact_k = 100.0;
        cfg.cost.impact_cap_bps = None;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "cost.impact_cap_bps");
    }

    #[test]
    fn impact_k_positive_with_cap_is_accepted() {
        let mut cfg = base_config();
        cfg.cost.impact_k = 100.0;
        cfg.cost.impact_cap_bps = Some(100.0);
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn strategy_weight_out_of_range_is_prefixed_with_role() {
        let mut cfg = base_config();
        cfg.strategy.as_mut().unwrap().weight = Some(1.5);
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
        cfg.strategy.as_mut().unwrap().fast = Some(60);
        cfg.strategy.as_mut().unwrap().slow = Some(20);
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.slow");
    }

    #[test]
    fn unknown_strategy_kind_is_rejected() {
        let mut cfg = base_config();
        cfg.strategy.as_mut().unwrap().kind = "momentum".to_string();
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.kind");
    }

    #[test]
    fn missing_required_field_is_rejected() {
        let mut cfg = base_config();
        cfg.strategy.as_mut().unwrap().fast = None;
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.fast");
    }

    // --- SPEC-M3-增量.md §3.1/§3.3 新增策略的配置级校验（复用 qb-strategies 的权威
    // 校验规则，但要确认 qb-cli 这一层真的把 role 前缀和 symbol_count 接上了，不是只
    // 在 qb-strategies 自己的单测里过，qb-cli 这边接线接错）。

    fn cs_momentum_config(
        lookback: Option<usize>,
        top_k: Option<usize>,
        rebalance_days: Option<usize>,
        weight: Option<f64>,
    ) -> StrategyConfig {
        StrategyConfig {
            kind: "cs_momentum".to_string(),
            fast: None,
            slow: None,
            weight,
            lookback,
            top_k,
            rebalance_days,
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        }
    }

    #[test]
    fn cs_momentum_lookback_below_min_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(cs_momentum_config(Some(1), Some(3), Some(20), Some(0.95)));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.lookback");
    }

    #[test]
    fn cs_momentum_missing_top_k_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(cs_momentum_config(Some(120), None, Some(20), Some(0.95)));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.top_k");
    }

    #[test]
    fn cs_momentum_missing_rebalance_days_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(cs_momentum_config(Some(120), Some(3), None, Some(0.95)));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.rebalance_days");
    }

    #[test]
    fn valid_cs_momentum_config_passes() {
        let mut cfg = base_config();
        cfg.strategy = Some(cs_momentum_config(Some(120), Some(3), Some(20), Some(0.95)));
        assert!(validate_config(&cfg).is_ok());
    }

    // --- SPEC-M8-增量.md §2：mean_reversion 在 qb-cli 配置层的接线 ---

    fn mean_reversion_config(
        lookback: Option<usize>,
        entry_z: Option<f64>,
        exit_z: Option<f64>,
        weight: Option<f64>,
    ) -> StrategyConfig {
        StrategyConfig {
            kind: "mean_reversion".to_string(),
            fast: None,
            slow: None,
            weight,
            lookback,
            top_k: None,
            rebalance_days: None,
            factors: None,
            entry_z,
            exit_z,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        }
    }

    #[test]
    fn mean_reversion_lookback_below_min_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(mean_reversion_config(
            Some(4),
            Some(-2.0),
            Some(0.0),
            Some(0.95),
        ));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.lookback");
    }

    #[test]
    fn mean_reversion_entry_z_gte_exit_z_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(mean_reversion_config(
            Some(20),
            Some(1.0),
            Some(0.0),
            Some(0.95),
        ));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.entry_z");
    }

    #[test]
    fn mean_reversion_missing_lookback_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(mean_reversion_config(
            None,
            Some(-2.0),
            Some(0.0),
            Some(0.95),
        ));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.lookback");
        assert_eq!(err.value, "<missing>");
    }

    #[test]
    fn mean_reversion_missing_entry_z_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(mean_reversion_config(Some(20), None, Some(0.0), Some(0.95)));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.entry_z");
        assert_eq!(err.value, "<missing>");
    }

    #[test]
    fn mean_reversion_missing_exit_z_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(mean_reversion_config(
            Some(20),
            Some(-2.0),
            None,
            Some(0.95),
        ));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.exit_z");
        assert_eq!(err.value, "<missing>");
    }

    #[test]
    fn valid_mean_reversion_config_passes() {
        let mut cfg = base_config();
        cfg.strategy = Some(mean_reversion_config(
            Some(20),
            Some(-2.0),
            Some(0.0),
            Some(0.95),
        ));
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn required_history_for_mean_reversion_is_lookback_plus_one() {
        let cfg = mean_reversion_config(Some(20), Some(-2.0), Some(0.0), Some(0.95));
        assert_eq!(
            required_history(&cfg),
            21,
            "SPEC-M8-增量.md §2：required_history = lookback+1"
        );
    }

    /// SPEC-M23-增量.md §5："必须修正 `required_history` 把 `sizing_lookback` 纳入
    /// `max_lookback`"。这条测试专门钉住"纳入"这个动作本身——如果 `.max(...)` 那一行
    /// 被删掉或写反，`required_history` 会退回 60（cs_momentum 自己的 lookback），
    /// 断言会失败。
    #[test]
    fn required_history_for_cs_momentum_takes_sizing_lookback_when_larger() {
        let mut cfg = cs_momentum_config(Some(60), Some(3), Some(20), Some(0.95));
        cfg.sizing_kind = Some("inverse_volatility".to_string());
        cfg.sizing_lookback = Some(200);
        assert_eq!(
            required_history(&cfg),
            200,
            "sizing_lookback(200) > lookback(60)，required_history 应该取更大的那个"
        );
    }

    /// 反向情形：`sizing_kind` 没配置成 `inverse_volatility` 时，`sizing_lookback`
    /// 不该被纳入（哪怕它字面上很大）——`sizing_lookback_requirement` 只在
    /// `sizing_kind == "inverse_volatility"` 时才生效。
    #[test]
    fn required_history_for_cs_momentum_ignores_sizing_lookback_when_kind_is_equal_weight() {
        let mut cfg = cs_momentum_config(Some(60), Some(3), Some(20), Some(0.95));
        cfg.sizing_kind = Some("equal_weight".to_string());
        cfg.sizing_lookback = Some(200);
        assert_eq!(
            required_history(&cfg),
            60,
            "sizing_kind=equal_weight 时 sizing_lookback 不生效，应该仍是策略自己的 lookback"
        );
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
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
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

    // --- SPEC-M4-增量.md §5：warmup_days 校验 ---

    fn walkforward_config(
        warmup_days: usize,
        grid: Vec<StrategyConfig>,
    ) -> crate::config::WalkForwardConfig {
        crate::config::WalkForwardConfig {
            train_days: MIN_TRAIN_DAYS,
            test_days: MIN_TEST_DAYS,
            metric: "sharpe".to_string(),
            grid,
            warmup_days,
            embargo_days: 0,
        }
    }

    #[test]
    fn warmup_days_below_suggested_value_is_rejected_with_suggestion() {
        let mut cfg = base_config();
        // lookback=120 -> 建议值 120+5=125；给一个明显不够的 warmup_days=10。
        cfg.walkforward = Some(walkforward_config(
            10,
            vec![cs_momentum_config(Some(120), Some(3), Some(20), Some(0.95))],
        ));
        let err = validate_walkforward_config(&cfg).unwrap_err();
        assert_eq!(err.field, "walkforward.warmup_days");
        assert!(
            err.expected.contains("125"),
            "错误信息应给出建议值125: {}",
            err.expected
        );
    }

    #[test]
    fn warmup_days_at_suggested_value_passes() {
        let mut cfg = base_config();
        cfg.walkforward = Some(walkforward_config(
            125,
            vec![cs_momentum_config(Some(120), Some(3), Some(20), Some(0.95))],
        ));
        assert!(validate_walkforward_config(&cfg).is_ok());
    }

    #[test]
    fn warmup_days_takes_max_lookback_across_whole_grid() {
        let mut cfg = base_config();
        // 网格里有 lookback=60 和 lookback=250 两项，建议值应该取更大的 250+5=255，
        // 而不是任意一项、也不是平均值。
        cfg.walkforward = Some(walkforward_config(
            10,
            vec![
                cs_momentum_config(Some(60), Some(3), Some(20), Some(0.95)),
                cs_momentum_config(Some(250), Some(3), Some(20), Some(0.95)),
            ],
        ));
        let err = validate_walkforward_config(&cfg).unwrap_err();
        assert!(
            err.expected.contains("255"),
            "应取网格里最大的 lookback: {}",
            err.expected
        );
    }

    #[test]
    fn warmup_days_min_is_still_five_when_grid_has_no_lookback_concept() {
        // 网格全是 buy_and_hold（没有"历史窗口"概念，required_history=0），
        // 建议值仍然是 0+5=5，不是 0——WARMUP_SAFETY_MARGIN 无条件生效。
        let mut cfg = base_config();
        let bah = StrategyConfig {
            kind: "buy_and_hold".to_string(),
            fast: None,
            slow: None,
            weight: Some(0.9),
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
        };
        cfg.walkforward = Some(walkforward_config(0, vec![bah.clone()]));
        let err = validate_walkforward_config(&cfg).unwrap_err();
        assert!(err.expected.contains("5"), "{}", err.expected);

        cfg.walkforward = Some(walkforward_config(5, vec![bah]));
        assert!(validate_walkforward_config(&cfg).is_ok());
    }

    // --- SPEC-M5-增量.md §2：factor_combo 在 qb-cli 配置层的接线 ---

    fn factor_combo_config(
        top_k: Option<usize>,
        rebalance_days: Option<usize>,
        weight: Option<f64>,
        factors: Option<Vec<crate::config::FactorEntryConfig>>,
    ) -> StrategyConfig {
        StrategyConfig {
            kind: "factor_combo".to_string(),
            fast: None,
            slow: None,
            weight,
            lookback: None,
            top_k,
            rebalance_days,
            factors,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        }
    }

    fn factor_entry(name: &str, lookback: usize, weight: f64) -> crate::config::FactorEntryConfig {
        crate::config::FactorEntryConfig {
            name: name.to_string(),
            lookback,
            weight,
        }
    }

    #[test]
    fn factor_combo_missing_factors_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(factor_combo_config(Some(3), Some(20), Some(0.95), None));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.factors");
    }

    #[test]
    fn factor_combo_empty_factors_list_is_rejected_at_config_level() {
        let mut cfg = base_config();
        cfg.strategy = Some(factor_combo_config(
            Some(3),
            Some(20),
            Some(0.95),
            Some(vec![]),
        ));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.factors");
    }

    #[test]
    fn factor_combo_unknown_factor_name_is_rejected_at_config_level_with_role_prefix() {
        let mut cfg = base_config();
        cfg.strategy = Some(factor_combo_config(
            Some(3),
            Some(20),
            Some(0.95),
            Some(vec![factor_entry("macd", 20, 1.0)]),
        ));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "strategy.factors[0].name");
    }

    #[test]
    fn valid_factor_combo_config_passes() {
        let mut cfg = base_config();
        cfg.strategy = Some(factor_combo_config(
            Some(3),
            Some(20),
            Some(0.95),
            Some(vec![
                factor_entry("momentum", 120, 0.6),
                factor_entry("reversal", 10, 0.4),
            ]),
        ));
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn required_history_for_factor_combo_takes_max_factor_lookback() {
        let cfg = factor_combo_config(
            Some(3),
            Some(20),
            Some(0.95),
            Some(vec![
                factor_entry("momentum", 60, 0.6),
                factor_entry("reversal", 200, 0.4),
            ]),
        );
        assert_eq!(
            required_history(&cfg),
            200,
            "应取因子列表里最大的 lookback，不是任意一项"
        );
    }

    #[test]
    fn required_history_for_factor_combo_without_factors_is_zero() {
        let cfg = factor_combo_config(Some(3), Some(20), Some(0.95), None);
        assert_eq!(required_history(&cfg), 0);
    }

    /// SPEC-M23-增量.md §5：`factor_combo` 分支同样要纳入 `sizing_lookback`（跟
    /// `cs_momentum` 分支各自独立的一行 `.max(...)`，必须分别验证，不能只测一个分支
    /// 就假设另一个也对——两处是各自的 `match` 分支，不是共享同一行代码）。
    #[test]
    fn required_history_for_factor_combo_takes_sizing_lookback_when_larger() {
        let mut cfg = factor_combo_config(
            Some(3),
            Some(20),
            Some(0.95),
            Some(vec![factor_entry("momentum", 60, 0.6)]),
        );
        cfg.sizing_kind = Some("inverse_volatility".to_string());
        cfg.sizing_lookback = Some(150);
        assert_eq!(
            required_history(&cfg),
            150,
            "sizing_lookback(150) > 因子最大 lookback(60)，应该取更大的那个"
        );
    }

    #[test]
    fn factor_combo_warmup_days_bound_uses_max_factor_lookback_in_grid() {
        let mut cfg = base_config();
        cfg.walkforward = Some(walkforward_config(
            10,
            vec![factor_combo_config(
                Some(3),
                Some(20),
                Some(0.95),
                Some(vec![
                    factor_entry("momentum", 120, 0.6),
                    factor_entry("reversal", 250, 0.4),
                ]),
            )],
        ));
        let err = validate_walkforward_config(&cfg).unwrap_err();
        assert!(
            err.expected.contains("255"),
            "应取 250+5=255: {}",
            err.expected
        );
    }

    // --- SPEC-M5-增量.md §3：[risk] 配置校验 ---

    fn risk_config(
        max_drawdown: Option<f64>,
        cooldown_days: Option<usize>,
        vol_target_annual: Option<f64>,
        vol_lookback: Option<usize>,
        max_position_weight: Option<f64>,
    ) -> crate::config::RiskConfig {
        risk_config_with_benchmark(
            max_drawdown,
            cooldown_days,
            vol_target_annual,
            vol_lookback,
            max_position_weight,
            false,
        )
    }

    /// `apply_to_benchmark` 显式可控的版本，供 coordinator 裁决新增字段的测试用。
    fn risk_config_with_benchmark(
        max_drawdown: Option<f64>,
        cooldown_days: Option<usize>,
        vol_target_annual: Option<f64>,
        vol_lookback: Option<usize>,
        max_position_weight: Option<f64>,
        apply_to_benchmark: bool,
    ) -> crate::config::RiskConfig {
        crate::config::RiskConfig {
            max_drawdown,
            cooldown_days,
            vol_target_annual,
            vol_lookback,
            max_position_weight,
            apply_to_benchmark,
        }
    }

    #[test]
    fn risk_config_absent_is_zero_regression() {
        let cfg = base_config();
        assert!(cfg.risk.is_none());
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn risk_max_drawdown_without_cooldown_days_is_rejected() {
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(Some(0.20), None, None, None, None));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "risk.max_drawdown/cooldown_days");
    }

    #[test]
    fn risk_cooldown_days_without_max_drawdown_is_rejected() {
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(None, Some(20), None, None, None));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "risk.max_drawdown/cooldown_days");
    }

    #[test]
    fn risk_max_drawdown_out_of_range_is_rejected() {
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(Some(1.5), Some(20), None, None, None));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "risk.max_drawdown");
    }

    #[test]
    fn risk_cooldown_days_zero_is_rejected() {
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(Some(0.20), Some(0), None, None, None));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "risk.cooldown_days");
    }

    #[test]
    fn risk_vol_target_annual_without_vol_lookback_is_rejected() {
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(None, None, Some(0.15), None, None));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "risk.vol_target_annual/vol_lookback");
    }

    #[test]
    fn risk_vol_lookback_below_min_is_rejected() {
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(None, None, Some(0.15), Some(1), None));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "risk.vol_lookback");
    }

    #[test]
    fn risk_max_position_weight_zero_is_rejected() {
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(None, None, None, None, Some(0.0)));
        let err = validate_config(&cfg).unwrap_err();
        assert_eq!(err.field, "risk.max_position_weight");
    }

    #[test]
    fn risk_all_three_items_together_pass() {
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(
            Some(0.20),
            Some(20),
            Some(0.15),
            Some(20),
            Some(0.40),
        ));
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn risk_single_item_max_position_weight_only_is_valid() {
        // SPEC §3："三项全部独立可选（只配其中一项也合法）"。
        let mut cfg = base_config();
        cfg.risk = Some(risk_config(None, None, None, None, Some(0.40)));
        assert!(validate_config(&cfg).is_ok());
    }
}
