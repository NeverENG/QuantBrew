//! qb-cli：`quantbrew` 二进制薄壳（SPEC §7）。CLI 无交互、幂等，错误信息清晰可定位。

mod config;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use qb_core::{Strategy, Symbol};
use qb_data::CheckMode;
use qb_engine::{AShareCost, AShareRules, CryptoRules, Engine};
use qb_report::RunResult;
use qb_strategies::{BuyAndHold, SmaCross};

use config::{Config, StrategyConfig};

#[derive(Parser)]
#[command(name = "quantbrew", about = "QuantBrew 回测内核 CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 按配置跑回测并输出报告。
    Run {
        config: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 单独执行数据质检。
    Check {
        csv_path: PathBuf,
        #[arg(long)]
        lenient: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Run { config, out } => run_cmd(&config, out.as_deref()),
        Command::Check { csv_path, lenient } => check_cmd(&csv_path, lenient),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // `{:#}` 把 anyhow 的 context 链打平成一行链式说明，比默认 Debug 更清晰。
            eprintln!("Error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn check_cmd(csv_path: &std::path::Path, lenient: bool) -> anyhow::Result<()> {
    let mode = if lenient { CheckMode::Lenient } else { CheckMode::Strict };
    let bars = qb_data::load_bars_csv(csv_path, mode)
        .with_context(|| format!("质检 {} 失败", csv_path.display()))?;
    println!("OK: {} 行通过质检: {}", bars.len(), csv_path.display());
    Ok(())
}

fn run_cmd(config_path: &std::path::Path, out: Option<&std::path::Path>) -> anyhow::Result<()> {
    let cfg = config::load_config(config_path)
        .with_context(|| format!("加载配置 {} 失败", config_path.display()))?;

    let files: BTreeMap<Symbol, PathBuf> = cfg
        .data
        .files
        .iter()
        .map(|(sym, path)| (Symbol::from(sym.clone()), path.clone()))
        .collect();

    let market_data = qb_data::load_market_data(&files, CheckMode::Strict, cfg.data.sanity.as_ref()).with_context(|| {
        let paths: Vec<String> = files.values().map(|p| p.display().to_string()).collect();
        format!(
            "加载行情数据失败（配置 {} 中声明的数据文件: {}）",
            config_path.display(),
            paths.join(", ")
        )
    })?;

    if market_data.dates().is_empty() {
        anyhow::bail!("行情数据为空（配置 {} 未产出任何交易日）", config_path.display());
    }

    let strategy_result = run_one(&cfg, &market_data, &cfg.strategy, "strategy")?;
    let benchmark_result = run_one(&cfg, &market_data, &cfg.benchmark, "benchmark")?;

    let report = qb_report::build_report(&strategy_result, &benchmark_result);
    println!("{}", qb_report::render_table(&report));

    if let Some(out_path) = out {
        let json = serde_json::to_string_pretty(&report)
            .context("序列化报告 JSON 失败")?;
        std::fs::write(out_path, json)
            .with_context(|| format!("写入报告文件 {} 失败", out_path.display()))?;
        println!("报告已写入: {}", out_path.display());
    }

    Ok(())
}

fn run_one(
    cfg: &Config,
    market_data: &qb_data::MarketData,
    strat_cfg: &StrategyConfig,
    role: &str,
) -> anyhow::Result<RunResult> {
    let rules: Box<dyn qb_core::TradingRules> = match cfg.engine.rules.as_str() {
        "ashare" => Box::new(AShareRules::default()),
        "crypto" => Box::new(CryptoRules),
        other => anyhow::bail!("未知 rules: `{other}`（仅支持 ashare|crypto）"),
    };
    let cost = Box::new(AShareCost {
        commission_bps: cfg.cost.commission_bps,
        min_commission: cfg.cost.min_commission,
        stamp_bps: cfg.cost.stamp_bps,
    });

    let mut strategy = build_strategy(strat_cfg)
        .with_context(|| format!("构造 {role} 策略失败（kind={}）", strat_cfg.kind))?;

    let engine = Engine::new(market_data, rules, cost, cfg.engine.slippage_bps);
    let out = engine.run(strategy.as_mut(), cfg.engine.initial_cash);

    Ok(RunResult {
        name: format!("{}({})", role, strategy.name()),
        equity_curve: out.equity_curve,
        fills: out.fills,
        rejections: out.rejections,
        corporate_events: out.corporate_events,
        initial_cash: cfg.engine.initial_cash,
    })
}

fn build_strategy(cfg: &StrategyConfig) -> anyhow::Result<Box<dyn Strategy>> {
    match cfg.kind.as_str() {
        "buy_and_hold" => {
            let weight = cfg
                .weight
                .ok_or_else(|| anyhow::anyhow!("buy_and_hold 需要 `weight` 字段"))?;
            Ok(Box::new(BuyAndHold::new(weight)))
        }
        "sma_cross" => {
            let fast = cfg
                .fast
                .ok_or_else(|| anyhow::anyhow!("sma_cross 需要 `fast` 字段"))?;
            let slow = cfg
                .slow
                .ok_or_else(|| anyhow::anyhow!("sma_cross 需要 `slow` 字段"))?;
            let weight = cfg
                .weight
                .ok_or_else(|| anyhow::anyhow!("sma_cross 需要 `weight` 字段"))?;
            Ok(Box::new(SmaCross::new(fast, slow, weight)))
        }
        other => anyhow::bail!("未知策略 kind: `{other}`（仅支持 sma_cross|buy_and_hold）"),
    }
}
