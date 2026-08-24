//! 单次回测装配路径（从 `main.rs` 的 `run_one` 提炼出来，SPEC-M4-增量.md 强调："禁止
//! 复制 run_one 逻辑"）——`quantbrew run` 和 `quantbrew walkforward` 共用这一个函数：
//! 前者对全量数据跑一次，后者对每个训练/测试窗切片反复调用它。引擎（qb-engine）
//! 本身零改动，这里只是"组装 rules/cost/strategy，喂给 Engine::run，包一层 RunResult"
//! 的既有装配逻辑，直接复用。

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Context;
use chrono::NaiveDate;
use qb_core::Symbol;
use qb_engine::{AShareCost, AShareRules, CryptoRules, Engine, ExitTrigger, ImpactConfig};
use qb_report::RunResult;

use crate::config::{Config, StrategyConfig};
use crate::validate;

/// 装配"只含一个标的"的 `MarketData`（`files` 模式下 `[benchmark].symbol` 设置时用，
/// #26 amihud 复测任务书第一步）。跟 universe 模式下 `main.rs::run_cmd` 为对照A基准
/// 单独装配 `UNIVERSE_DEFAULT_BENCHMARK_SYMBOL` 单标的市场数据是同一个思路：
/// `BuyAndHold` 对 `ctx.bars` 里出现的*每个*标的都会发信号（SPEC §6 澄清的既有
/// 语义），复用策略侧的多标的 market data 会让基准变成"买光整个池子"，所以要单独
/// 加载一份只含这一个标的的数据。
///
/// `files`（`data.files`，已经按 `validate::validate_benchmark_symbol` 确认过
/// `symbol` 在里面）只取这一个标的对应的路径，重新调用跟策略侧同一个
/// `qb_data::load_market_data` 入口——不是另起一套加载逻辑，只是喂给它一个单条目
/// 的 map。
pub(crate) fn load_single_symbol_market_data(
    files: &BTreeMap<Symbol, PathBuf>,
    symbol: &str,
    sanity: Option<&qb_data::SanityConfig>,
) -> anyhow::Result<qb_data::MarketData> {
    let sym = Symbol::from(symbol);
    let path = files.get(&sym).ok_or_else(|| {
        anyhow::anyhow!(
            "benchmark.symbol=\"{symbol}\" 不在 data.files 里（validate::validate_benchmark_symbol \
            应该已经拦住这种情况；如果直接看到这条报错，说明校验被绕过了，比如调用方没有先跑校验）"
        )
    })?;
    let mut single = BTreeMap::new();
    single.insert(sym, path.clone());
    qb_data::load_market_data(&single, qb_data::CheckMode::Strict, sanity).with_context(|| {
        format!(
            "加载 benchmark.symbol=\"{symbol}\" 单标的基准市场数据失败（路径 {}）",
            path.display()
        )
    })
}

/// files 模式下装配"对照A/基准专用" `MarketData`（#26 amihud 复测任务书第一步）：
/// `[benchmark].symbol` 未设置时返回 `None`（调用方回退到跟策略共用的市场数据，
/// 零回归）；设置时单独装配一份只含这一个标的的数据（理由见
/// [`load_single_symbol_market_data`] 文档）。`walkforward::compute_walkforward_report`
/// 的调用方（`walkforward_cmd`/`experiment::experiment_cmd`）共用这一个函数，不是
/// 各自维护一份"要不要单独装配基准数据"的判断逻辑——这段逻辑原先只在
/// `walkforward.rs` 里写过一次，SPEC-M31-增量.md 的 `experiment` 需要同样的装配，
/// 抽出来避免第三次原地复制（CLAUDE.md 零胶水纪律：不造第二套装配）。
pub(crate) fn load_benchmark_market_data_files_mode(
    files: &BTreeMap<Symbol, PathBuf>,
    benchmark: &StrategyConfig,
    sanity: Option<&qb_data::SanityConfig>,
) -> anyhow::Result<Option<qb_data::MarketData>> {
    match &benchmark.symbol {
        None => Ok(None),
        Some(sym) => {
            println!(
                "对照A/基准：{sym} 买入持有（files 模式单标的基准，#26 amihud 复测任务书第一步）。"
            );
            Ok(Some(load_single_symbol_market_data(files, sym, sanity)?))
        }
    }
}

/// 回测角色：决定 `[risk]` 要不要对这次回测生效（coordinator 裁决，M5 收尾：`[risk]`
/// 默认只作用于 `[strategy]`，除非 `risk.apply_to_benchmark == true`）。
///
/// M7.5 架构巡检：这里替换掉原先的 `is_benchmark: bool` 参数（CLAUDE.md 禁令 2——
/// 布尔参数容易在语义扩散时变成"用两个 bool 拼凑第三种角色"，本项目已经有过
/// `is_benchmark` 从 M5 一路蔓延到 M7 十几个调用点、每个都要记住"true 是基准、
/// false 是策略"这种约定俗成才能读懂的实例）。即使当前只有两个变体，未来"网格全样本
/// 候选"要不要算第三种角色，加一个变体即可，不用把每个调用点的布尔值重新审一遍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 一份"策略参数"在跑：`[strategy]` 本身、walk-forward 的网格候选/对照B/
    /// 全样本打分——即使某些场景里参数抄自 `[benchmark]`（如对照B/网格候选把
    /// benchmark 配置也当一组候选跑），语义上仍然是"策略"，不代表"基准"。
    Strategy,
    /// 这次回测代表的就是 `[benchmark]` 本身（参照系角色）。
    Benchmark,
}

impl Role {
    /// `[risk]` 是否对这个角色生效。
    fn applies_risk(self, risk_cfg: &crate::config::RiskConfig) -> bool {
        match self {
            Role::Strategy => true,
            Role::Benchmark => risk_cfg.apply_to_benchmark,
        }
    }

    /// `[exit]` 是否对这个角色生效（SPEC-M24-增量.md §3，跟 `[risk]` 同一个理由：
    /// 默认只作用于 `[strategy]`）。
    fn applies_exit(self, exit_cfg: &crate::config::ExitConfig) -> bool {
        match self {
            Role::Strategy => true,
            Role::Benchmark => exit_cfg.apply_to_benchmark,
        }
    }
}

/// 用 `cfg.engine`/`cfg.cost` 组装规则与成本模型，用 `strat_cfg` 构造策略，在
/// `market_data` 上跑一次回测，包装成 `RunResult`。`label` 只用于错误信息定位和
/// `RunResult.name` 的展示前缀（如 "wf-train-w0-g3"），不影响回测本身的数值，也
/// 跟 `role` 没有绑定关系（`label` 可以是任意调用点自定义的调试标签）。
/// `trade_start_date` 为 `Some(d)` 时启用 SPEC-M4-增量.md §5 的预热期（`quantbrew
/// run` 恒传 `None`，walk-forward 的窗口化回测才会传 `Some`）。`role` 见
/// [`Role`] 的文档。
pub fn run_backtest(
    cfg: &Config,
    market_data: &qb_data::MarketData,
    strat_cfg: &StrategyConfig,
    label: &str,
    trade_start_date: Option<NaiveDate>,
    role: Role,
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

    let mut strategy = validate::build_strategy(strat_cfg, label, &cfg.data.files)
        .with_context(|| format!("构造 {label} 策略失败（kind={}）", strat_cfg.kind))?;

    let mut engine = Engine::new(market_data, rules, cost, cfg.engine.slippage_bps);
    if let Some(tsd) = trade_start_date {
        engine = engine.with_trade_start_date(tsd);
    }
    // M19：`impact_k` 不配（缺省 0.0）时 `ImpactConfig::default()` 恒不产生额外滑点，
    // 这里始终调用 `with_impact_config`（不像 `with_risk_config` 那样用 `if let Some`
    // 门控）——冲击滑点是无状态纯函数，不需要"不用就不构造"的性能顾虑，见
    // `qb_engine::ImpactConfig` 文档。
    engine = engine.with_impact_config(ImpactConfig {
        impact_k: cfg.cost.impact_k,
        cap_bps: cfg.cost.impact_cap_bps,
    });
    // M25：`cash_yield_annual_pct` 不配（缺省 `None`）时按 0.0 装配——`Engine` 内部
    // `cash_yield_annual_pct<=0.0` 恒不产生利息，这里始终调用（不用 `if let Some`
    // 门控），跟上面 `with_impact_config` 同样的"无状态标量、数值退化即无操作"设计。
    engine = engine.with_cash_yield_annual_pct(cfg.engine.cash_yield_annual_pct.unwrap_or(0.0));
    // SPEC-M5-增量.md §3 + coordinator 裁决（M5 收尾）：`[risk]` 默认只作用于
    // `[strategy]`——基准的存在意义是"什么都不做的参照系"，被熔断后永久空仓的基准
    // （`equal_weight_hold`/`buy_and_hold` 这类一次性策略清仓后不会重新入场）会失去
    // 可比性；`risk.apply_to_benchmark=true` 时恢复"两侧同风控"。
    if let Some(risk_cfg) = &cfg.risk
        && role.applies_risk(risk_cfg)
    {
        engine = engine.with_risk_config(build_risk_config(risk_cfg));
    }
    // SPEC-M24-增量.md §3：`[exit]` 默认只作用于 `[strategy]`，跟 `[risk]` 同一个理由
    // （见 `Role::applies_exit` 文档）。责任链链序固定为 [RiskOverlay, ExitOverlay]，
    // 由 `qb_engine::Engine::run` 内部装配，这里只负责"要不要装配"。
    if let Some(exit_cfg) = &cfg.exit
        && role.applies_exit(exit_cfg)
    {
        engine = engine.with_exit_config(build_exit_config(exit_cfg)?);
    }
    let out = engine.run(strategy.as_mut(), cfg.engine.initial_cash);

    Ok(RunResult {
        name: format!("{}({})", label, strategy.name()),
        equity_curve: out.equity_curve,
        holdings_curve: out.holdings_curve,
        fills: out.fills,
        rejections: out.rejections,
        corporate_events: out.corporate_events,
        risk_events: out.risk_events,
        exit_events: out.exit_events,
        universe_exit_events: out.universe_exit_events,
        initial_cash: cfg.engine.initial_cash,
        cash_curve: out.cash_curve,
        final_portfolio: out.final_portfolio,
        pending_orders: out.pending_orders,
        attribution: out.attribution,
        rebalance_weight_checks: out.rebalance_weight_checks,
        total_cash_interest: out.total_cash_interest,
    })
}

/// 把 `qb-cli` 的 `[risk]` 配置（三项都是 `Option`，成对关系已经在 `validate.rs` 校验
/// 过）转换成 `qb_engine::RiskConfig`（三个子配置各自打包）。
fn build_risk_config(risk: &crate::config::RiskConfig) -> qb_engine::RiskConfig {
    qb_engine::RiskConfig {
        concentration: risk.max_position_weight.map(|max_position_weight| {
            qb_engine::ConcentrationConfig {
                max_position_weight,
            }
        }),
        vol_target: match (risk.vol_target_annual, risk.vol_lookback) {
            (Some(vol_target_annual), Some(vol_lookback)) => Some(qb_engine::VolTargetConfig {
                vol_target_annual,
                vol_lookback,
            }),
            _ => None,
        },
        drawdown: match (risk.max_drawdown, risk.cooldown_days) {
            (Some(max_drawdown), Some(cooldown_days)) => Some(qb_engine::DrawdownConfig {
                max_drawdown,
                cooldown_days,
            }),
            _ => None,
        },
    }
}

/// 把 `qb-cli` 的 `[exit]` 配置转换成 `qb_engine::ExitConfig`（SPEC-M24-增量.md
/// §3/§8）。`trigger` 字符串的合法性已经在 `validate::validate_exit_config` 里校验过，
/// 这里的 `bail!` 分支是防御性的，不依赖"validate 一定先被调用"这个调用顺序假设
/// （跟 `cfg.engine.rules` 的既有处理方式同一个裁量）。
fn build_exit_config(exit: &crate::config::ExitConfig) -> anyhow::Result<qb_engine::ExitConfig> {
    let trigger = match exit.trigger.as_deref() {
        None | Some("low") => ExitTrigger::Low,
        Some("close") => ExitTrigger::Close,
        Some(other) => anyhow::bail!("未知 exit.trigger: `{other}`（仅支持 low|close）"),
    };
    Ok(qb_engine::ExitConfig {
        trigger,
        stop_loss_pct: exit.stop_loss_pct,
        trailing_stop_pct: exit.trailing_stop_pct,
        time_stop_days: exit.time_stop_days,
        exit_cooldown_days: exit.exit_cooldown_days,
    })
}
