//! `quantbrew paper`：A股模拟盘（SPEC-M6-增量.md，"每日重放"架构，见 §0）。
//!
//! 架构要点："stateless rerun"——不引入任何流式行情/常驻状态，每次 `step` 都从
//! `[paper].inception_date` 用截至 `as_of`（默认=数据里最新的一天）的全量数据完整重跑
//! 一次回测（`crate::backtest::run_backtest`，跟 `quantbrew run`/`walkforward` 共用
//! 同一个装配入口，不引入第二套装配路径），再把重跑结果跟台账 `ledger.jsonl` 对账、
//! 追加当日快照。
//!
//! `--as-of` 的实现：`qb_data::MarketData::slice_by_date_range`（M4 walk-forward 就已经
//! 有的既有能力，本次 M6 零改动直接复用）——把可见数据砍到 `[inception_date, as_of]`
//! 闭区间，保证"重放第 i 天时引擎看不到 i 之后的数据"。

mod fingerprint;
mod ledger;
mod reconcile;
mod snapshot;

pub use ledger::LedgerEntry;
// SPEC-M17-增量.md："trades --paper 读 ledger 全史 fills"——复用既有的台账读取/路径
// 推导函数，不在 `crates/qb-cli/src/trades.rs` 里重新写一遍"怎么找到台账文件"。
pub(crate) use ledger::read_ledger;
// SPEC-M31-增量.md §2：实验指纹 = 规范化序列化(假设规格 + 数据集指纹)——数据集指纹
// 这一半复用 `quantbrew paper` 已经写好的累积式 FNV-1a 数据指纹（同一份哈希实现，
// 不重新写一遍"怎么给一份 MarketData 算指纹"），不是巧合的相似，是刻意的复用。
pub(crate) use fingerprint::compute_fingerprint;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::NaiveDate;
use qb_core::Symbol;
use qb_data::CheckMode;
use qb_report::RunResult;

use crate::backtest::{Role, run_backtest};
use crate::color;
use crate::config::{Config, PaperConfig};
use crate::validate;

const LEDGER_FILE_NAME: &str = "ledger.jsonl";

pub(crate) fn ledger_path(paper: &PaperConfig) -> PathBuf {
    paper.ledger_dir.join(LEDGER_FILE_NAME)
}

fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".bak");
    PathBuf::from(s)
}

/// 加载 + 校验配置，加载**全量**（不切片）行情数据。`quantbrew run`/`check` 用的是同
/// 一套 `qb_data::load_market_data`，切片留到调用方按 `as_of` 再做——`init`/`status`
/// 不需要切片（`status` 甚至不需要行情数据，只读台账），只有 `step` 需要。
fn load_paper_context(
    config_path: &Path,
) -> anyhow::Result<(Config, PaperConfig, qb_data::MarketData)> {
    let cfg = crate::config::load_config(config_path)
        .with_context(|| format!("加载配置 {} 失败", config_path.display()))?;
    validate::validate_paper_config(&cfg)
        .with_context(|| format!("配置校验失败: {}", config_path.display()))?;
    let paper = cfg
        .paper
        .clone()
        .expect("validate_paper_config 已确认 [paper] 存在");

    let files: BTreeMap<Symbol, PathBuf> = cfg
        .data
        .files
        .iter()
        .map(|(sym, path)| (Symbol::from(sym.clone()), path.clone()))
        .collect();
    let market_data = qb_data::load_market_data(
        &files,
        CheckMode::Strict,
        cfg.data.sanity.as_ref(),
    )
    .with_context(|| {
        format!(
            "加载行情数据失败（配置 {}）。下一步：用 `quantbrew check <路径>` 单独质检某个文件",
            config_path.display()
        )
    })?;

    Ok((cfg, paper, market_data))
}

pub(crate) fn symbol_set(cfg: &Config) -> BTreeSet<Symbol> {
    cfg.data
        .files
        .keys()
        .map(|s| Symbol::from(s.clone()))
        .collect()
}

/// M19 D18 改进（`docs/PROCESSING.md` D18）：`symbols` 里在 `date` 这一天，
/// 行情数据（`sliced`）查不到 bar 的标的清单——即"该标的最新数据日 < as_of"（若
/// 该标的确实有更晚的数据，`bar_on` 在这一天会命中；查不到只可能是这一天之前
/// 就没有新数据，或者从未有过这一天的数据，两者对本函数的调用方而言是同一件事：
/// 这一天，这个标的没有真实成交价可用）。原因不区分（数据源滞后到货/停牌/退市），
/// 见 `snapshot::render_provisional_notice` 的文档。返回按 `Symbol` 排序的清单
/// （`symbols` 本身是 `BTreeSet`，天然有序，`filter` 不改变顺序）。
fn compute_stale_symbols(
    sliced: &qb_data::MarketData,
    symbols: &BTreeSet<Symbol>,
    date: NaiveDate,
) -> Vec<Symbol> {
    symbols
        .iter()
        .filter(|s| sliced.bar_on(s, date).is_none())
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// init
// ---------------------------------------------------------------------------

/// `quantbrew paper init <config>`：校验配置 + 建立台账目录。幂等——重复调用只是
/// 再报一遍现状，不会清空/重建已有台账（"建立"只负责"确保目录存在"，清空台账是
/// `--rebase` 的职责，不是 `init` 的）。
pub fn init_cmd(config_path: &Path) -> anyhow::Result<()> {
    let (cfg, paper, market_data) = load_paper_context(config_path)?;

    std::fs::create_dir_all(&paper.ledger_dir)
        .with_context(|| format!("创建台账目录 {} 失败", paper.ledger_dir.display()))?;

    let ledger_file = ledger_path(&paper);
    let existing = ledger::read_ledger(&ledger_file)?;
    let strat_cfg = cfg
        .strategy
        .as_ref()
        .expect("validate_paper_config 已确认 [strategy] 存在");

    println!("模拟盘已初始化: {}", config_path.display());
    println!("  起点日期 (inception_date): {}", paper.inception_date);
    println!(
        "  台账目录 (ledger_dir):     {}",
        paper.ledger_dir.display()
    );
    println!("  策略 (strategy.kind):      {}", strat_cfg.kind);
    println!(
        "  标的池 ({} 个):            {}",
        cfg.data.files.len(),
        symbol_set(&cfg)
            .iter()
            .map(|s| s.0.clone())
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!(
        "  数据覆盖: {} ~ {}（{} 个交易日）",
        market_data
            .dates()
            .first()
            .map(|d| d.to_string())
            .unwrap_or_default(),
        market_data
            .dates()
            .last()
            .map(|d| d.to_string())
            .unwrap_or_default(),
        market_data.dates().len()
    );
    if existing.is_empty() {
        println!(
            "  台账现状: 空（还没有 step 过）。下一步：`quantbrew paper step {}`",
            config_path.display()
        );
    } else {
        println!(
            "  台账现状: 已有 {} 条记录（{} ~ {}）——init 不会清空已有台账，可以直接 step",
            existing.len(),
            existing.first().unwrap().date,
            existing.last().unwrap().date
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// step
// ---------------------------------------------------------------------------

/// `quantbrew paper step <config> [--as-of DATE] [--rebase]`：SPEC-M6-增量.md §0
/// 步骤 2~4（假设步骤 1"数据更新"已经由 `daily_update.py` 在这之前跑过）。
pub fn step_cmd(config_path: &Path, as_of: Option<NaiveDate>, rebase: bool) -> anyhow::Result<()> {
    let (cfg, paper, market_data) = load_paper_context(config_path)?;
    let ledger_file = ledger_path(&paper);
    let symbols = symbol_set(&cfg);

    let as_of_date = match as_of {
        Some(d) => d,
        None => market_data.dates().last().copied().ok_or_else(|| {
            anyhow::anyhow!("行情数据为空，无法确定 as_of（默认取数据里最新一天）")
        })?,
    };

    if as_of_date < paper.inception_date {
        anyhow::bail!(
            "--as-of {as_of_date} 早于 [paper].inception_date {}。下一步：确认 --as-of 参数，\
            或者这份配置的 inception_date 是不是写错了",
            paper.inception_date
        );
    }
    if !market_data.dates().contains(&as_of_date) {
        anyhow::bail!(
            "--as-of {as_of_date} 在行情数据里不是一个交易日（数据可能还没更新到这一天，或日期本身不对）。\
            下一步：确认 data/ 下的 CSV 已经包含这一天，或者先跑 scripts/daily_update.py"
        );
    }

    let existing = {
        let mut v = ledger::read_ledger(&ledger_file)?;
        v.sort_by_key(|e| e.date);
        v
    };

    // "--as-of 比台账已有的最新记录还早"是用户输入错误（拼错日期、忘了这是台账已经
    // 走过的历史），**不是**数据分歧——必须在这里用专门的、不含"可能是引擎 bug"这类
    // 误导性建议的错误信息挡掉，不能让它流进 `reconcile_existing`（那边只按"数据分歧"
    // 的话术给建议，对这种情况会给出错误的下一步指引）。`--rebase` 允许对台账已有的
    // 任意日期集合重建，不受这条限制（`rebase_ledger` 自己会处理 `existing ∪ {as_of}`
    // 的并集，`as_of` 更早也能得出合理结果）。
    if !rebase
        && let Some(latest) = existing.last()
        && latest.date > as_of_date
    {
        anyhow::bail!(
            "--as-of {as_of_date} 早于台账已有的最新记录日期 {}。下一步：确认 --as-of \
            参数拼写正确（模拟盘只应该往前走）；如果确实要往回修改台账（比如订正过去的\
            记录），需要显式加 --rebase。",
            latest.date
        );
    }

    let sliced = market_data.slice_by_date_range(paper.inception_date, as_of_date);
    if sliced.dates().is_empty() {
        anyhow::bail!(
            "从 inception_date {} 到 --as-of {as_of_date} 之间没有任何交易日",
            paper.inception_date
        );
    }
    let dates: Vec<NaiveDate> = sliced.dates().to_vec();
    let stale_symbols = compute_stale_symbols(&sliced, &symbols, as_of_date);

    let strat_cfg = cfg
        .strategy
        .as_ref()
        .expect("validate_paper_config 已确认 [strategy] 存在");
    let strategy_result = run_backtest(&cfg, &sliced, strat_cfg, "strategy", None, Role::Strategy)
        .with_context(|| "重跑策略回测失败".to_string())?;
    let benchmark_result = run_backtest(
        &cfg,
        &sliced,
        &cfg.benchmark,
        "benchmark",
        None,
        Role::Benchmark,
    )
    .with_context(|| "重跑基准回测失败".to_string())?;

    if rebase {
        return rebase_ledger(
            &cfg,
            &paper,
            &market_data,
            &symbols,
            &existing,
            as_of_date,
            &ledger_file,
        );
    }

    if let Err(d) = reconcile::reconcile_existing(
        &existing,
        &dates,
        as_of_date,
        &sliced,
        &symbols,
        &strategy_result,
    ) {
        anyhow::bail!(reconcile::divergence_message(&d, &ledger_file));
    }

    if existing.iter().any(|e| e.date == as_of_date) {
        println!("今日 ({as_of_date}) 已记账，无变化（幂等：不重复追加台账）。");
        print_snapshot(
            &as_of_date,
            &sliced,
            &strategy_result,
            &benchmark_result,
            &existing,
            &stale_symbols,
        );
        return Ok(());
    }

    let entry = build_frontier_entry(
        &sliced,
        &symbols,
        as_of_date,
        &strategy_result,
        &benchmark_result,
        stale_symbols.clone(),
    )?;
    ledger::append_entry(&ledger_file, &entry)?;

    println!(
        "对账通过：台账已有 {} 条记录与本次重跑逐日一致（数据指纹未变）。",
        existing.len()
    );
    print_snapshot(
        &as_of_date,
        &sliced,
        &strategy_result,
        &benchmark_result,
        &existing,
        &stale_symbols,
    );
    println!(
        "已追加台账记录: {}（现有 {} 条）",
        ledger_file.display(),
        existing.len() + 1
    );

    Ok(())
}

/// `--rebase`：数据指纹变化时显式重建台账（SPEC-M6-增量.md §2）。跟"正常 step"不同，
/// 这里对**每一个**需要落账的日期（台账里原有的日期 ∪ `{as_of}`）各自单独重跑一次
/// （切片到那一天为止），保证每条记录的 `positions`/`planned_orders` 都是那次重跑
/// 真实的"期末"快照，不是从别处reconstruct出来的——重建操作不在日常热路径上，
/// 多花几次重跑的成本换回"每条记录都精确"，是这里的裁量取舍（见回报里的裁量决定）。
fn rebase_ledger(
    cfg: &Config,
    paper: &PaperConfig,
    market_data_full: &qb_data::MarketData,
    symbols: &BTreeSet<Symbol>,
    existing: &[LedgerEntry],
    as_of_date: NaiveDate,
    ledger_file: &Path,
) -> anyhow::Result<()> {
    let mut target_dates: BTreeSet<NaiveDate> = existing.iter().map(|e| e.date).collect();
    target_dates.insert(as_of_date);

    let strat_cfg = cfg
        .strategy
        .as_ref()
        .expect("validate_paper_config 已确认 [strategy] 存在");

    let mut new_entries = Vec::with_capacity(target_dates.len());
    for date in &target_dates {
        let sliced = market_data_full.slice_by_date_range(paper.inception_date, *date);
        if sliced.dates().is_empty() {
            anyhow::bail!(
                "--rebase 重跑到 {date} 时发现没有任何交易日数据（inception_date 是否被改动过？）"
            );
        }
        let strategy_result =
            run_backtest(cfg, &sliced, strat_cfg, "strategy", None, Role::Strategy)
                .with_context(|| format!("--rebase 重跑策略回测失败（date={date}）"))?;
        let benchmark_result = run_backtest(
            cfg,
            &sliced,
            &cfg.benchmark,
            "benchmark",
            None,
            Role::Benchmark,
        )
        .with_context(|| format!("--rebase 重跑基准回测失败（date={date}）"))?;
        let stale_symbols = compute_stale_symbols(&sliced, symbols, *date);
        let entry = build_frontier_entry(
            &sliced,
            symbols,
            *date,
            &strategy_result,
            &benchmark_result,
            stale_symbols,
        )?;
        new_entries.push(entry);
    }

    if ledger_file.exists() {
        let backup = backup_path(ledger_file);
        std::fs::copy(ledger_file, &backup)
            .with_context(|| format!("备份旧台账到 {} 失败", backup.display()))?;
        println!("旧台账已备份: {}", backup.display());
    }
    ledger::write_ledger(ledger_file, &new_entries)?;
    let still_provisional: usize = new_entries
        .iter()
        .filter(|e| !e.provisional_symbols.is_empty())
        .count();
    println!(
        "--rebase 完成：台账已用当前数据重建，共 {} 条记录（{} ~ {}）。",
        new_entries.len(),
        new_entries
            .first()
            .map(|e| e.date.to_string())
            .unwrap_or_default(),
        new_entries
            .last()
            .map(|e| e.date.to_string())
            .unwrap_or_default()
    );
    println!(
        "注意：每条记录的横截面完整性标注（暂估提示）都用当前数据重新算过——如果重建\
        原因是「数据补齐」（D18 场景），之前标注过的暂估会随着新数据到位而清零，这是预期\
        行为，不是标注被静默抹掉；重建后仍有 {still_provisional} 条记录标注了暂估\
        （说明这些日期在当前数据里仍然缺行情，不是这次重建能解决的）。"
    );
    println!(
        "注意：重建出的历史记录里，非最新一天的 planned_orders 是当次重跑里\"那一天恰好是终点\"算出来的真实快照\
        （每个历史日期各自重跑一次到那天为止），不是事后由成交记录反推的近似值。"
    );
    Ok(())
}

/// 把一次"重跑终点恰好是 `date`"的回测结果，打包成台账一行。调用方必须保证
/// `strategy_result`/`benchmark_result` 是切片到 `date` 为止的重跑结果（`date` 就是
/// `sliced.dates().last()`），否则 `final_portfolio`/`pending_orders` 不是 `date`
/// 当天的真实快照。
fn build_frontier_entry(
    sliced: &qb_data::MarketData,
    symbols: &BTreeSet<Symbol>,
    date: NaiveDate,
    strategy_result: &RunResult,
    benchmark_result: &RunResult,
    stale_symbols: Vec<Symbol>,
) -> anyhow::Result<LedgerEntry> {
    let equity = strategy_result
        .equity_curve
        .iter()
        .find(|(d, _)| *d == date)
        .map(|(_, v)| *v)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "重跑结果的权益曲线里找不到 {date}（这不应该发生：切片终点应该恰好是 {date}）"
            )
        })?;
    let cash = strategy_result
        .cash_curve
        .iter()
        .find(|(d, _)| *d == date)
        .map(|(_, v)| *v)
        .unwrap_or(0.0);
    let benchmark_equity = benchmark_result
        .equity_curve
        .iter()
        .find(|(d, _)| *d == date)
        .map(|(_, v)| *v);

    let fills_today: Vec<_> = strategy_result
        .fills
        .iter()
        .filter(|f| f.date == date)
        .cloned()
        .collect();
    let corporate_events_today: Vec<_> = strategy_result
        .corporate_events
        .iter()
        .filter(|c| c.date == date)
        .cloned()
        .collect();
    let risk_events_today: Vec<_> = strategy_result
        .risk_events
        .iter()
        .filter(|r| r.date == date)
        .cloned()
        .collect();
    let data_fingerprint = fingerprint::compute_fingerprint(sliced, symbols, date);

    Ok(LedgerEntry {
        date,
        equity,
        cash,
        positions: strategy_result.final_portfolio.positions.clone(),
        fills_today,
        planned_orders: strategy_result.pending_orders.clone(),
        corporate_events_today,
        risk_events_today,
        data_fingerprint,
        benchmark_equity,
        provisional_symbols: stale_symbols,
    })
}

/// SPEC-M11-增量.md §2：`step` 的快照渲染，跟 `status_cmd` 共用
/// `paper::snapshot::{render_overview_line, render_positions_table, render_plan_block}`
/// 三个纯函数——这里只负责把"重跑刚产出的内存结果"整理成那三个函数要的形状
/// （现价表直接从 `sliced`——本来就是这次重跑用到的切片数据——里取，不需要
/// 像 `status_cmd` 那样单独再加载一遍行情）。`prev_equity` 从 `existing`
/// （追加/对账之前的台账）里找严格早于 `date` 的最后一条记录，覆盖"今天是
/// 第一天"（`None`）和"幂等重复 step 同一天"（用倒数第二条而不是最后一条）两种情形。
fn print_snapshot(
    date: &NaiveDate,
    sliced: &qb_data::MarketData,
    strategy_result: &RunResult,
    benchmark_result: &RunResult,
    existing: &[LedgerEntry],
    stale_symbols: &[Symbol],
) {
    let color_on = color::stdout_colorize();
    let equity = strategy_result
        .equity_curve
        .iter()
        .find(|(d, _)| d == date)
        .map(|(_, v)| *v)
        .unwrap_or(0.0);
    let cash = strategy_result
        .cash_curve
        .iter()
        .find(|(d, _)| d == date)
        .map(|(_, v)| *v)
        .unwrap_or(0.0);
    let bench_equity = benchmark_result
        .equity_curve
        .iter()
        .find(|(d, _)| d == date)
        .map(|(_, v)| *v);
    let prev_equity = existing
        .iter()
        .rev()
        .find(|e| e.date < *date)
        .map(|e| e.equity);

    println!("本日 ({date}) 快照:");
    println!(
        "{}",
        snapshot::render_overview_line(*date, equity, cash, prev_equity, bench_equity, color_on)
    );
    // M19 D18 改进：紧跟在概览行之后打印——"权益是不是暂估"跟"权益本身多少"是同一
    // 优先级的信息，不应该埋在持仓表/成交明细后面才被看到。
    if let Some(notice) = snapshot::render_provisional_notice(stale_symbols, color_on) {
        println!("{notice}");
    }

    let positions = &strategy_result.final_portfolio.positions;
    let mut prices: BTreeMap<Symbol, f64> = BTreeMap::new();
    for symbol in positions.keys() {
        if let Some(bar) = sliced.bar_on(symbol, *date) {
            prices.insert(symbol.clone(), bar.close);
        }
    }
    print!(
        "{}",
        snapshot::render_positions_table(positions, &prices, equity, color_on)
    );

    let fills_today: Vec<_> = strategy_result
        .fills
        .iter()
        .filter(|f| f.date == *date)
        .collect();
    if fills_today.is_empty() {
        println!("当日成交: 无");
    } else {
        println!("当日成交 ({} 笔):", fills_today.len());
        for f in &fills_today {
            println!(
                "  {:<4} {:<8} x {:>10.1} @ {:>10.3}  手续费 {:.2}",
                f.side, f.symbol, f.shares, f.price, f.fee
            );
        }
    }

    // 明日操作计划：参考价=当日收盘价，跟持仓表的现价表是同一份（`sliced.bar_on`
    // 在同一天查询，不需要单独再建一份）。
    let mut ref_prices = prices;
    for o in &strategy_result.pending_orders {
        if let Some(bar) = sliced.bar_on(&o.symbol, *date) {
            ref_prices.insert(o.symbol.clone(), bar.close);
        }
    }
    print!(
        "{}",
        snapshot::render_plan_block(&strategy_result.pending_orders, &ref_prices, color_on)
    );

    let corp: Vec<_> = strategy_result
        .corporate_events
        .iter()
        .filter(|c| c.date == *date)
        .collect();
    println!(
        "  当日公司行为: {}",
        if corp.is_empty() {
            "无".to_string()
        } else {
            format!("{corp:?}")
        }
    );

    let risk: Vec<_> = strategy_result
        .risk_events
        .iter()
        .filter(|r| r.date == *date)
        .collect();
    println!(
        "  当日风控干预: {}",
        if risk.is_empty() {
            "无".to_string()
        } else {
            format!("{risk:?}")
        }
    );
}

// ---------------------------------------------------------------------------
// status
// ---------------------------------------------------------------------------

/// `quantbrew paper status <config>`：纯读台账，不重跑引擎（"stateless rerun"架构下，
/// 只有 `step` 需要重跑；`status` 只是台账的一个只读视图，保持快速、无副作用）。
pub fn status_cmd(config_path: &Path) -> anyhow::Result<()> {
    let cfg = crate::config::load_config(config_path)
        .with_context(|| format!("加载配置 {} 失败", config_path.display()))?;
    validate::validate_paper_config(&cfg)
        .with_context(|| format!("配置校验失败: {}", config_path.display()))?;
    let paper = cfg
        .paper
        .clone()
        .expect("validate_paper_config 已确认 [paper] 存在");
    let ledger_file = ledger_path(&paper);

    let mut entries = ledger::read_ledger(&ledger_file)?;
    entries.sort_by_key(|e| e.date);

    println!("[quantbrew paper status] 配置: {}", config_path.display());
    println!("  起点日期 (inception_date): {}", paper.inception_date);
    println!(
        "  台账目录 (ledger_dir):     {}",
        paper.ledger_dir.display()
    );

    let Some(latest) = entries.last() else {
        println!(
            "  记录数: 0（还没有 step 过）。下一步：`quantbrew paper step {}`",
            config_path.display()
        );
        return Ok(());
    };
    let first = entries.first().expect("非空则必有首个元素");
    println!(
        "  记录数: {} （{} ~ {}）",
        entries.len(),
        first.date,
        latest.date
    );

    let color_on = color::stdout_colorize();
    // SPEC-M11-增量.md §2 第 2 条要求持仓表带现价/盈亏%/仓位%，但台账本身不携带现价
    // （`LedgerEntry.positions` 只有 shares/avg_cost/sellable，见 `paper::ledger`
    // 文档）——`status` 的架构原则是"纯读台账、不重跑引擎"，这里退一步但不违反那条
    // 原则：只加载行情数据取当日收盘价（不重跑回测/不触碰策略状态），加载失败或
    // 缺数据时优雅退化——持仓表照常打印，只是现价/盈亏%/仓位% 那几列变成 N/A，
    // 不是让整个 `status` 命令报错退出（这是裁量决定，见回报）。
    let mut prices: BTreeMap<Symbol, f64> = BTreeMap::new();
    if !latest.positions.is_empty() {
        let files: BTreeMap<Symbol, PathBuf> = cfg
            .data
            .files
            .iter()
            .map(|(s, p)| (Symbol::from(s.clone()), p.clone()))
            .collect();
        match qb_data::load_market_data(&files, CheckMode::Strict, cfg.data.sanity.as_ref()) {
            Ok(market_data) => {
                for symbol in latest.positions.keys() {
                    if let Some(bar) = market_data.bar_on(symbol, latest.date) {
                        prices.insert(symbol.clone(), bar.close);
                    }
                }
            }
            Err(e) => {
                println!(
                    "{}",
                    color::warn(
                        &format!("  注意：加载行情数据失败（{e}），持仓表将不含现价/盈亏%/仓位%"),
                        color_on
                    )
                );
            }
        }
    }

    let prev_equity = entries
        .iter()
        .rev()
        .find(|e| e.date < latest.date)
        .map(|e| e.equity);
    println!("最新快照 ({}):", latest.date);
    println!(
        "{}",
        snapshot::render_overview_line(
            latest.date,
            latest.equity,
            latest.cash,
            prev_equity,
            latest.benchmark_equity,
            color_on
        )
    );
    // M19 D18 改进：台账里已经存了这一天的横截面完整性标注（`step` 写入时算好的），
    // `status` 纯读台账、不重跑引擎，直接读这个既有字段即可，不需要重新加载行情
    // 数据去重新判断一遍。
    if let Some(notice) = snapshot::render_provisional_notice(&latest.provisional_symbols, color_on)
    {
        println!("{notice}");
    }
    print!(
        "{}",
        snapshot::render_positions_table(&latest.positions, &prices, latest.equity, color_on)
    );
    print!(
        "{}",
        snapshot::render_plan_block(&latest.planned_orders, &prices, color_on)
    );

    println!(
        "当日公司行为: {}",
        if latest.corporate_events_today.is_empty() {
            "无".to_string()
        } else {
            format!("{:?}", latest.corporate_events_today)
        }
    );
    println!(
        "当日风控干预: {}",
        if latest.risk_events_today.is_empty() {
            "无".to_string()
        } else {
            format!("{:?}", latest.risk_events_today)
        }
    );

    let strategy_total_return = latest.equity / cfg.engine.initial_cash - 1.0;
    let total_fills: usize = entries.iter().map(|e| e.fills_today.len()).sum();
    let total_risk_events: usize = entries.iter().map(|e| e.risk_events_today.len()).sum();
    println!("历史摘要 (自 {} 起):", paper.inception_date);
    println!("  策略总收益: {:+.2}%", strategy_total_return * 100.0);
    if let Some(be) = latest.benchmark_equity {
        let benchmark_total_return = be / cfg.engine.initial_cash - 1.0;
        println!("  基准总收益: {:+.2}%", benchmark_total_return * 100.0);
    }
    println!("  累计成交: {total_fills} 笔    累计风控干预: {total_risk_events} 次");

    Ok(())
}
