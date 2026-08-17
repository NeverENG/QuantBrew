//! qb-cli：`quantbrew` 二进制薄壳（SPEC §7，SPEC-M3-增量.md §3.5 策略库+配置校验，
//! SPEC-M4-增量.md walk-forward 样本外验证）。CLI 无交互、幂等，错误信息清晰可定位。

mod backtest;
mod config;
mod library;
mod schema;
mod validate;
mod walkforward;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use qb_core::Symbol;
use qb_data::CheckMode;

use library::DataSummary;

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
        /// 把这次运行追加进策略库（SPEC-M3-增量.md §3.5-A）；不传则行为与之前完全一致。
        #[arg(long)]
        library: Option<PathBuf>,
    },
    /// 单独执行数据质检。
    Check {
        csv_path: PathBuf,
        #[arg(long)]
        lenient: bool,
    },
    /// 输出配置文件的 JSON Schema（供 Agent 生成配置用，SPEC-M3-增量.md §3.5-B）。
    Schema,
    /// 读策略库索引，按策略分组输出对比表（SPEC-M3-增量.md §3.5-A）。
    Library { dir: PathBuf },
    /// walk-forward 样本外验证（SPEC-M4-增量.md）：滚动训练窗选参、测试窗验证，
    /// 报告过拟合缺口与参数稳定性。
    Walkforward {
        config: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Run { config, out, library } => run_cmd(&config, out.as_deref(), library.as_deref()),
        Command::Check { csv_path, lenient } => check_cmd(&csv_path, lenient),
        Command::Schema => schema_cmd(),
        Command::Library { dir } => library::library_cmd(&dir),
        Command::Walkforward { config, out } => walkforward::walkforward_cmd(&config, out.as_deref()),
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

fn schema_cmd() -> anyhow::Result<()> {
    println!("{}", schema::SCHEMA_JSON);
    Ok(())
}

fn run_cmd(config_path: &std::path::Path, out: Option<&std::path::Path>, library: Option<&std::path::Path>) -> anyhow::Result<()> {
    let cfg = config::load_config(config_path)
        .with_context(|| format!("加载配置 {} 失败", config_path.display()))?;

    // 加载期校验（SPEC-M3-增量.md §3.5-B）：在碰任何数据/引擎之前，先确认整份配置本身
    // 合法。校验失败返回结构化 ConfigError（含字段名/非法值/合法范围），这里用 anyhow
    // 的 `{:#}` 展示给用户，但类型本身在库层面依然是结构化的（qb_core::ConfigError）。
    validate::validate_config(&cfg)
        .with_context(|| format!("配置校验失败: {}", config_path.display()))?;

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

    // 已经在 validate_config 里确认过 cfg.strategy.is_some()，这里 expect 不是新增的
    // 失败面，只是把"肯定存在"这件事在类型上表达出来。
    let strat_cfg = cfg
        .strategy
        .as_ref()
        .expect("validate_config 已确认 [strategy] 存在");
    let strategy_result = backtest::run_backtest(&cfg, &market_data, strat_cfg, "strategy", None, false)?;
    let benchmark_result = backtest::run_backtest(&cfg, &market_data, &cfg.benchmark, "benchmark", None, true)?;

    let report = qb_report::build_report(&strategy_result, &benchmark_result);
    println!("{}", qb_report::render_table(&report));

    // report.json 的序列化只做一次，`--out` 和 `--library` 共用同一份字节，保证两处
    // 写出的内容逐字节相同（SPEC-M3-增量.md §3.5 要点 1：确定性边界不能破）。
    let report_json = serde_json::to_string_pretty(&report).context("序列化报告 JSON 失败")?;

    if let Some(out_path) = out {
        std::fs::write(out_path, &report_json)
            .with_context(|| format!("写入报告文件 {} 失败", out_path.display()))?;
        println!("报告已写入: {}", out_path.display());
    }

    if let Some(lib_dir) = library {
        let dates = market_data.dates();
        let data_summary = DataSummary {
            files: cfg.data.files.clone(),
            rows: dates.len(),
            first_date: dates.first().copied(),
            last_date: dates.last().copied(),
        };
        library::write_to_library(lib_dir, strat_cfg, data_summary, report.strategy_metrics.clone(), &report_json)?;
    }

    Ok(())
}
