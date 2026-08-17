//! 单次回测装配路径（从 `main.rs` 的 `run_one` 提炼出来，SPEC-M4-增量.md 强调："禁止
//! 复制 run_one 逻辑"）——`quantbrew run` 和 `quantbrew walkforward` 共用这一个函数：
//! 前者对全量数据跑一次，后者对每个训练/测试窗切片反复调用它。引擎（qb-engine）
//! 本身零改动，这里只是"组装 rules/cost/strategy，喂给 Engine::run，包一层 RunResult"
//! 的既有装配逻辑，直接复用。

use anyhow::Context;
use chrono::NaiveDate;
use qb_engine::{AShareCost, AShareRules, CryptoRules, Engine};
use qb_report::RunResult;

use crate::config::{Config, StrategyConfig};
use crate::validate;

/// 用 `cfg.engine`/`cfg.cost` 组装规则与成本模型，用 `strat_cfg` 构造策略，在
/// `market_data` 上跑一次回测，包装成 `RunResult`。`role` 只用于错误信息定位和
/// `RunResult.name` 的展示前缀，不影响回测本身的数值。`trade_start_date` 为
/// `Some(d)` 时启用 SPEC-M4-增量.md §5 的预热期（`quantbrew run` 恒传 `None`，
/// walk-forward 的窗口化回测才会传 `Some`）。`is_benchmark` 标记"这次回测代表的是
/// `[benchmark]` 本身"（不是网格候选/对照B——那些即使参数抄自基准或用来跟基准比较，
/// 本质上仍是在跑"一份策略参数"，见 `walkforward.rs` 的调用点），决定 `[risk]` 要不要
/// 生效——coordinator 裁决（M5 收尾）：`[risk]` 默认只作用于 `[strategy]`，除非
/// `risk.apply_to_benchmark == true`。
pub fn run_backtest(
    cfg: &Config,
    market_data: &qb_data::MarketData,
    strat_cfg: &StrategyConfig,
    role: &str,
    trade_start_date: Option<NaiveDate>,
    is_benchmark: bool,
) -> anyhow::Result<RunResult> {
    let rules: Box<dyn qb_core::TradingRules> = match cfg.engine.rules.as_str() {
        "ashare" => Box::new(AShareRules::default()),
        "crypto" => Box::new(CryptoRules),
        // 已经在 validate_config/validate_walkforward_config 里校验过，这里理论上
        // 不可达；保留是防御性的，不依赖"validate 一定先被调用"这个调用顺序假设。
        other => anyhow::bail!("未知 rules: `{other}`（仅支持 ashare|crypto）"),
    };
    let cost = Box::new(AShareCost {
        commission_bps: cfg.cost.commission_bps,
        min_commission: cfg.cost.min_commission,
        stamp_bps: cfg.cost.stamp_bps,
    });

    let symbol_count = cfg.data.files.len();
    let mut strategy = validate::build_strategy(strat_cfg, role, symbol_count)
        .with_context(|| format!("构造 {role} 策略失败（kind={}）", strat_cfg.kind))?;

    let mut engine = Engine::new(market_data, rules, cost, cfg.engine.slippage_bps);
    if let Some(tsd) = trade_start_date {
        engine = engine.with_trade_start_date(tsd);
    }
    // SPEC-M5-增量.md §3 + coordinator 裁决（M5 收尾）：`[risk]` 默认只作用于
    // `[strategy]`——基准的存在意义是"什么都不做的参照系"，被熔断后永久空仓的基准
    // （`equal_weight_hold`/`buy_and_hold` 这类一次性策略清仓后不会重新入场）会失去
    // 可比性；`risk.apply_to_benchmark=true` 时恢复"两侧同风控"。
    if let Some(risk_cfg) = &cfg.risk
        && (!is_benchmark || risk_cfg.apply_to_benchmark)
    {
        engine = engine.with_risk_config(build_risk_config(risk_cfg));
    }
    let out = engine.run(strategy.as_mut(), cfg.engine.initial_cash);

    Ok(RunResult {
        name: format!("{}({})", role, strategy.name()),
        equity_curve: out.equity_curve,
        holdings_curve: out.holdings_curve,
        fills: out.fills,
        rejections: out.rejections,
        corporate_events: out.corporate_events,
        risk_events: out.risk_events,
        initial_cash: cfg.engine.initial_cash,
        cash_curve: out.cash_curve,
        final_portfolio: out.final_portfolio,
        pending_orders: out.pending_orders,
    })
}

/// 把 `qb-cli` 的 `[risk]` 配置（三项都是 `Option`，成对关系已经在 `validate.rs` 校验
/// 过）转换成 `qb_engine::RiskConfig`（三个子配置各自打包）。
fn build_risk_config(risk: &crate::config::RiskConfig) -> qb_engine::RiskConfig {
    qb_engine::RiskConfig {
        concentration: risk
            .max_position_weight
            .map(|max_position_weight| qb_engine::ConcentrationConfig { max_position_weight }),
        vol_target: match (risk.vol_target_annual, risk.vol_lookback) {
            (Some(vol_target_annual), Some(vol_lookback)) => Some(qb_engine::VolTargetConfig {
                vol_target_annual,
                vol_lookback,
            }),
            _ => None,
        },
        drawdown: match (risk.max_drawdown, risk.cooldown_days) {
            (Some(max_drawdown), Some(cooldown_days)) => Some(qb_engine::DrawdownConfig { max_drawdown, cooldown_days }),
            _ => None,
        },
    }
}
