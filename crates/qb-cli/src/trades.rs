//! `quantbrew trades`（SPEC-M17-增量.md）：交易历史与逐笔分析。配对逻辑（回合怎么
//! 配、盈亏怎么算）全部在 `qb_report::build_round_trips`（纯函数，回测报告/模拟盘
//! 两个入口共用）——本模块只做"从哪读数据"的编排 + 终端渲染，不重新实现任何账务
//! 逻辑（契约原文："配对逻辑放 qb-report，CLI 只做编排"）。
//!
//! 两个数据源分别整理成同一份 `TradesData`：
//! - `<report.json>`：`qb_report::Report` 已经有 `Deserialize`（本次新加，纯粹是
//!   "读回来"的能力，不改变 `report.json` 的写出格式——trades 是读取端，不新增
//!   report.json 字段，零回归）。**没有现价来源**：`Report` 不携带任何"标的当前
//!   市场价"的字段（只有历史 `Fill.price`/权益曲线），期末仍持仓的回合在这条路径下
//!   `net_pnl`/`return_pct` 恒为 `None`（"持仓中，浮盈未知"，不是伪造的 0——见
//!   `qb_report::trades` 模块文档）。
//! - `--paper <paper.toml>`：读 ledger 全史 `fills_today`/`corporate_events_today`
//!   聚合成完整流水（同 `paper` 模块既有的台账读取路径），**有现价来源**：额外
//!   `load_market_data` 一次取最新收盘价（跟 `paper status`（M11）给持仓表现价的
//!   做法完全一致——只查价格，不重跑回测，失败时优雅退化成"无现价"而不是硬失败）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::NaiveDate;
use qb_core::{CorporateEventRecord, Fill, Symbol};
use qb_report::RoundTrip;

use crate::color;

struct TradesData {
    fills: Vec<Fill>,
    corporate_events: Vec<CorporateEventRecord>,
    trading_dates: Vec<NaiveDate>,
    latest_close: BTreeMap<Symbol, f64>,
}

fn load_from_report(path: &Path) -> anyhow::Result<TradesData> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("读取 {} 失败: {e}", path.display()))?;
    let report: qb_report::Report = serde_json::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "解析 {} 失败: {e}。下一步：确认这是 `quantbrew run --out <path>` 写出的报告文件",
            path.display()
        )
    })?;
    Ok(TradesData {
        fills: report.strategy_fills,
        corporate_events: report.strategy_corporate_events,
        trading_dates: report
            .strategy_equity_curve
            .iter()
            .map(|(d, _)| *d)
            .collect(),
        // report.json 不携带任何"标的当前市场价"的数据，见模块文档——期末仍持仓的
        // 回合在这条路径下浮盈恒为 N/A，不是这里偷懒，是数据源本身没有这个信息。
        latest_close: BTreeMap::new(),
    })
}

fn load_from_paper(config_path: &Path) -> anyhow::Result<TradesData> {
    let cfg = crate::config::load_config(config_path)
        .with_context(|| format!("加载配置 {} 失败", config_path.display()))?;
    crate::validate::validate_paper_config(&cfg)
        .with_context(|| format!("配置校验失败: {}", config_path.display()))?;
    let paper = cfg
        .paper
        .clone()
        .expect("validate_paper_config 已确认 [paper] 存在");
    let ledger_file = crate::paper::ledger_path(&paper);

    let mut entries = crate::paper::read_ledger(&ledger_file)?;
    entries.sort_by_key(|e| e.date);
    if entries.is_empty() {
        anyhow::bail!(
            "台账 {} 还没有任何记录。下一步：先 `quantbrew paper step {}`",
            ledger_file.display(),
            config_path.display()
        );
    }

    let mut fills = Vec::new();
    let mut corporate_events = Vec::new();
    let mut trading_dates = Vec::with_capacity(entries.len());
    for e in &entries {
        trading_dates.push(e.date);
        fills.extend(e.fills_today.iter().cloned());
        corporate_events.extend(e.corporate_events_today.iter().cloned());
    }

    // 现价：加载一次行情数据取最新收盘（同 `paper status` 的既有模式，见 M11）。
    // 失败时优雅退化——`trades` 是只读分析工具，不该因为取不到现价就整体报错。
    let files: BTreeMap<Symbol, PathBuf> = cfg
        .data
        .files
        .iter()
        .map(|(sym, path)| (Symbol::from(sym.clone()), path.clone()))
        .collect();
    let latest_close = match qb_data::load_market_data(
        &files,
        qb_data::CheckMode::Strict,
        cfg.data.sanity.as_ref(),
    ) {
        Ok(market_data) => {
            let as_of = entries.last().expect("上面已确认非空").date;
            crate::paper::symbol_set(&cfg)
                .into_iter()
                .filter_map(|s| market_data.bar_on(&s, as_of).map(|b| (s, b.close)))
                .collect()
        }
        Err(e) => {
            eprintln!(
                "{}",
                color::warn(
                    &format!("警告：加载行情数据失败（{e}），持仓中的回合无法估浮盈"),
                    color::stderr_colorize()
                )
            );
            BTreeMap::new()
        }
    };

    Ok(TradesData {
        fills,
        corporate_events,
        trading_dates,
        latest_close,
    })
}

pub fn trades_cmd(
    report: Option<&Path>,
    paper: Option<&Path>,
    symbol: Option<&str>,
    last: usize,
    json: bool,
) -> anyhow::Result<()> {
    let data = match (report, paper) {
        (Some(_), Some(_)) => anyhow::bail!("<report.json> 和 --paper 只能二选一，不能同时给"),
        (None, None) => anyhow::bail!("需要提供 <report.json>，或者 --paper <paper.toml>"),
        (Some(r), None) => load_from_report(r)?,
        (None, Some(p)) => load_from_paper(p)?,
    };

    let symbol_filter = symbol.map(Symbol::from);

    let mut rounds = qb_report::build_round_trips(
        &data.fills,
        &data.corporate_events,
        &data.trading_dates,
        &data.latest_close,
    );
    if let Some(sym) = &symbol_filter {
        rounds.retain(|r| &r.symbol == sym);
    }

    let mut fills: Vec<Fill> = data.fills;
    if let Some(sym) = &symbol_filter {
        fills.retain(|f| &f.symbol == sym);
    }
    fills.sort_by_key(|f| f.date);

    if json {
        print_json(&fills, &rounds)?;
        return Ok(());
    }

    let color_on = color::stdout_colorize();
    print_flow_table(&fills, &rounds, last);
    print_round_table(&rounds, color_on);
    print_summary(&fills, &rounds, color_on);
    Ok(())
}

fn print_json(fills: &[Fill], rounds: &[RoundTrip]) -> anyhow::Result<()> {
    #[derive(serde::Serialize)]
    struct FillRow<'a> {
        #[serde(flatten)]
        fill: &'a Fill,
        round_id: Option<usize>,
    }
    let flow: Vec<FillRow> = fills
        .iter()
        .map(|f| FillRow {
            fill: f,
            round_id: qb_report::round_id_for_fill(rounds, &f.symbol, f.date),
        })
        .collect();
    let out = serde_json::json!({
        "trade_flow": flow,
        "round_trips": rounds,
        "summary": summary_json(fills, rounds),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).context("序列化 trades JSON 失败")?
    );
    Ok(())
}

fn print_flow_table(fills: &[Fill], rounds: &[RoundTrip], last: usize) {
    println!("=== A. 交易流水 ===");
    if fills.is_empty() {
        println!("无成交记录");
        return;
    }
    // `--last 0` = 不截尾，显示全部（help 文案原文）；`usize::MAX` 让下面的 `.take()`
    // 实质上不生效，不需要单独分支。
    let take_n = if last == 0 { usize::MAX } else { last };
    let shown: Vec<&Fill> = fills
        .iter()
        .rev()
        .take(take_n)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if shown.len() < fills.len() {
        println!(
            "（共 {} 笔，只显示最新 {} 笔；--last 0 或调大数值可以看更多）",
            fills.len(),
            shown.len()
        );
    }
    println!(
        "{:<12}{:<10}{:<6}{:>12}{:>12}{:>10}{:>8}",
        "日期", "标的", "方向", "股数", "价格", "费用", "回合#"
    );
    for f in shown {
        let round_id = qb_report::round_id_for_fill(rounds, &f.symbol, f.date)
            .map(|id| id.to_string())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "{:<12}{:<10}{:<6}{:>12.1}{:>12.3}{:>10.2}{:>8}",
            f.date.to_string(),
            f.symbol.to_string(),
            f.side.to_string(),
            f.shares,
            f.price,
            f.fee,
            round_id
        );
    }
}

fn print_round_table(rounds: &[RoundTrip], color_on: bool) {
    println!("\n=== B. 回合分析 ===");
    if rounds.is_empty() {
        println!("无回合记录（没有任何买入成交）");
        return;
    }
    println!(
        "{:<6}{:<10}{:<24}{:>8}{:>14}{:>10}{:>12}",
        "回合#", "标的", "开仓日 -> 平仓日", "持有日", "净盈亏额", "收益率", "含分红"
    );
    for r in rounds {
        let close_label = r
            .close_date
            .map(|d| d.to_string())
            .unwrap_or_else(|| "持仓中".to_string());
        let period = format!("{} -> {}", r.open_date, close_label);
        let pnl_cell = format!(
            "{:>14}",
            r.net_pnl
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "N/A".to_string())
        );
        let pnl_cell = r
            .net_pnl
            .map(|v| color::sign(v, &pnl_cell, color_on))
            .unwrap_or(pnl_cell);
        let ret_cell = format!(
            "{:>10}",
            r.return_pct
                .map(|v| format!("{:.2}%", v * 100.0))
                .unwrap_or_else(|| "N/A".to_string())
        );
        let ret_cell = r
            .return_pct
            .map(|v| color::sign(v, &ret_cell, color_on))
            .unwrap_or(ret_cell);
        println!(
            "{:<6}{:<10}{:<24}{:>8}{pnl_cell}{ret_cell}{:>12.2}",
            r.round_id, r.symbol, period, r.holding_days, r.dividends
        );
    }
}

struct RoundExtreme {
    symbol: Symbol,
    date: NaiveDate,
    pnl: f64,
}

fn summary_json(fills: &[Fill], rounds: &[RoundTrip]) -> serde_json::Value {
    let (
        total_closed,
        open_rounds,
        win_rate,
        avg_win,
        avg_loss,
        profit_factor,
        avg_holding_days,
        max_win,
        max_loss,
        total_fees,
        fee_ratio,
    ) = compute_summary(fills, rounds);
    serde_json::json!({
        "total_closed_rounds": total_closed,
        "open_rounds": open_rounds,
        "win_rate": win_rate,
        "avg_win": avg_win,
        "avg_loss": avg_loss,
        "profit_factor": profit_factor,
        "avg_holding_days": avg_holding_days,
        "max_win": max_win.map(|e: RoundExtreme| serde_json::json!({"symbol": e.symbol, "date": e.date, "pnl": e.pnl})),
        "max_loss": max_loss.map(|e: RoundExtreme| serde_json::json!({"symbol": e.symbol, "date": e.date, "pnl": e.pnl})),
        "total_fees": total_fees,
        "fee_to_gross_profit_ratio": fee_ratio,
    })
}

#[allow(clippy::type_complexity)]
fn compute_summary(
    fills: &[Fill],
    rounds: &[RoundTrip],
) -> (
    usize,
    usize,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<RoundExtreme>,
    Option<RoundExtreme>,
    f64,
    Option<f64>,
) {
    let closed: Vec<&RoundTrip> = rounds.iter().filter(|r| !r.is_open).collect();
    let open_rounds = rounds.len() - closed.len();
    // 胜率**必须**直接调用 `compute_win_rate(fills)`，不是从 `rounds` 自己重算
    // （`qb_report::round_trip_win_rate`）——两者在送转发生于持仓期间时会给出不同
    // 数字（`compute_win_rate` 有个已知的送转缺陷，见它自己的文档），SPEC-M17-增量.md
    // 明确要求"若有出入以既有口径为准，不引入第二种口径"：这一行保证 `quantbrew
    // trades` 显示的胜率永远跟 `quantbrew run` 报告表里的胜率是同一次调用算出来的
    // 同一个数字，不是"看起来应该相等"的两次独立计算。
    let win_rate = qb_report::compute_win_rate(fills);

    let wins: Vec<f64> = closed
        .iter()
        .filter(|r| r.is_win == Some(true))
        .filter_map(|r| r.net_pnl)
        .collect();
    let losses: Vec<f64> = closed
        .iter()
        .filter(|r| r.is_win == Some(false))
        .filter_map(|r| r.net_pnl)
        .collect();
    let avg_win = (!wins.is_empty()).then(|| wins.iter().sum::<f64>() / wins.len() as f64);
    let avg_loss = (!losses.is_empty()).then(|| losses.iter().sum::<f64>() / losses.len() as f64);

    // 盈亏比：总盈利 / |总亏损|（标准定义，不是"平均盈利/平均亏损"——样本数不对等时
    // 两种定义会给出不同数字，这里用业内更常见的"总额比"口径）。没有亏损回合时
    // 严格意义上盈亏比是无穷大，用 `None` 表示"未定义"，终端/JSON 都显示 N/A，
    // 不伪造一个巨大的数字。
    let gross_win: f64 = wins.iter().sum();
    let gross_loss: f64 = losses.iter().sum::<f64>().abs();
    let profit_factor = if gross_loss > 0.0 {
        Some(gross_win / gross_loss)
    } else {
        None
    };

    let avg_holding_days = (!closed.is_empty())
        .then(|| closed.iter().map(|r| r.holding_days).sum::<usize>() as f64 / closed.len() as f64);

    let max_win = closed
        .iter()
        .filter_map(|r| r.net_pnl.map(|p| (p, r)))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(p, r)| RoundExtreme {
            symbol: r.symbol.clone(),
            date: r.close_date.unwrap_or(r.open_date),
            pnl: p,
        });
    let max_loss = closed
        .iter()
        .filter_map(|r| r.net_pnl.map(|p| (p, r)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(p, r)| RoundExtreme {
            symbol: r.symbol.clone(),
            date: r.close_date.unwrap_or(r.open_date),
            pnl: p,
        });

    // 费用合计：全部回合（含仍持仓的）——手续费是真实已经付过的钱，不因为回合还没
    // 平仓就不算。毛利：全部"已知净盈亏"（含分红、含仍持仓靠现价估算出来的）里
    // 正的那部分之和——分母用"账面毛利"而不是"只算已平仓的毛利"，回答的问题是
    // "费用相对目前的账面收益规模有多大"，仍持仓的浮盈是这个规模里合理的一部分。
    // 实测踩到的真实坑：Rust `f64` 的 `Sum` 对空迭代器给的是 `-0.0`（IEEE 754
    // 负零），`{:.2}` 格式化会原样打出"-0.00"——`paper_candidate1` 台账还没有任何
    // 成交时就是这个空回合列表的场景，终端会显示一个诡异的"费用合计: -0.00"。
    // `+ 0.0`：IEEE 754 里 `-0.0 + 0.0 == 0.0`（正零），把这个符号位差异吸收掉，
    // 不影响任何非零值。
    let total_fees: f64 = rounds.iter().map(|r| r.fee_total).sum::<f64>() + 0.0;
    let gross_profit: f64 = rounds
        .iter()
        .filter_map(|r| r.net_pnl)
        .filter(|p| *p > 0.0)
        .sum();
    let fee_ratio = (gross_profit > 0.0).then_some(total_fees / gross_profit);

    (
        closed.len(),
        open_rounds,
        win_rate,
        avg_win,
        avg_loss,
        profit_factor,
        avg_holding_days,
        max_win,
        max_loss,
        total_fees,
        fee_ratio,
    )
}

fn print_summary(fills: &[Fill], rounds: &[RoundTrip], color_on: bool) {
    let (
        total_closed,
        open_rounds,
        win_rate,
        avg_win,
        avg_loss,
        profit_factor,
        avg_holding_days,
        max_win,
        max_loss,
        total_fees,
        fee_ratio,
    ) = compute_summary(fills, rounds);

    println!("\n=== 汇总统计 ===");
    println!("已平仓回合数: {total_closed}（另有 {open_rounds} 个持仓中）");
    println!(
        "胜率: {}",
        win_rate
            .map(|w| format!("{:.1}%", w * 100.0))
            .unwrap_or_else(|| "N/A（无已平仓回合）".to_string())
    );
    let fmt_signed_opt = |v: Option<f64>| {
        v.map(|v| color::sign(v, &format!("{v:+.2}"), color_on))
            .unwrap_or_else(|| "N/A".to_string())
    };
    println!(
        "平均盈利: {}   平均亏损: {}",
        fmt_signed_opt(avg_win),
        fmt_signed_opt(avg_loss)
    );
    println!(
        "盈亏比: {}",
        profit_factor
            .map(|p| format!("{p:.2}"))
            .unwrap_or_else(|| "N/A（无亏损回合可比，或尚无已平仓回合）".to_string())
    );
    println!(
        "平均持有天数: {}",
        avg_holding_days
            .map(|d| format!("{d:.1}"))
            .unwrap_or_else(|| "N/A".to_string())
    );
    match max_win {
        Some(e) => println!(
            "最大单笔盈利: {} （{} {}）",
            color::sign(e.pnl, &format!("{:+.2}", e.pnl), color_on),
            e.symbol,
            e.date
        ),
        None => println!("最大单笔盈利: N/A"),
    }
    match max_loss {
        Some(e) => println!(
            "最大单笔亏损: {} （{} {}）",
            color::sign(e.pnl, &format!("{:+.2}", e.pnl), color_on),
            e.symbol,
            e.date
        ),
        None => println!("最大单笔亏损: N/A"),
    }
    println!(
        "费用合计: {total_fees:.2}（占账面毛利比: {}）",
        fee_ratio
            .map(|r| format!("{:.2}%", r * 100.0))
            .unwrap_or_else(|| "N/A".to_string())
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use qb_core::Side;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
    }

    fn fill(symbol: &str, side: Side, shares: f64, price: f64, fee: f64, date: NaiveDate) -> Fill {
        Fill {
            symbol: Symbol::from(symbol),
            side,
            shares,
            price,
            fee,
            date,
        }
    }

    #[test]
    fn compute_summary_matches_hand_calculation() {
        // 两个回合：AAA 赢（+98），BBB 输（-52）——跟 qb-report 那条
        // `multiple_rounds_for_same_symbol_are_numbered_separately` 用的是同一组数字
        // 逻辑（对称构造，独立验证 CLI 侧的聚合不重新发明一套算法）。
        let dates: Vec<NaiveDate> = (1..=10).map(d).collect();
        let fills = vec![
            fill("AAA", Side::Buy, 100.0, 10.0, 1.0, d(1)),
            fill("AAA", Side::Sell, 100.0, 11.0, 1.0, d(2)),
            fill("BBB", Side::Buy, 50.0, 9.0, 1.0, d(4)),
            fill("BBB", Side::Sell, 50.0, 8.0, 1.0, d(5)),
        ];
        let rounds = qb_report::build_round_trips(&fills, &[], &dates, &BTreeMap::new());
        let (
            total_closed,
            open_rounds,
            win_rate,
            avg_win,
            avg_loss,
            profit_factor,
            _avg_days,
            max_win,
            max_loss,
            total_fees,
            _fee_ratio,
        ) = compute_summary(&fills, &rounds);

        assert_eq!(total_closed, 2);
        assert_eq!(open_rounds, 0);
        assert_eq!(win_rate, Some(0.5));
        assert!((avg_win.unwrap() - 98.0).abs() < 1e-9);
        assert!((avg_loss.unwrap() - (-52.0)).abs() < 1e-9);
        assert!((profit_factor.unwrap() - (98.0 / 52.0)).abs() < 1e-9);
        assert_eq!(max_win.unwrap().symbol, Symbol::from("AAA"));
        assert_eq!(max_loss.unwrap().symbol, Symbol::from("BBB"));
        assert!((total_fees - 4.0).abs() < 1e-9);
    }

    #[test]
    fn compute_summary_reports_no_losses_as_undefined_profit_factor() {
        let dates: Vec<NaiveDate> = (1..=10).map(d).collect();
        let fills = vec![
            fill("AAA", Side::Buy, 100.0, 10.0, 1.0, d(1)),
            fill("AAA", Side::Sell, 100.0, 11.0, 1.0, d(2)),
        ];
        let rounds = qb_report::build_round_trips(&fills, &[], &dates, &BTreeMap::new());
        let (_, _, _, _, _, profit_factor, _, _, _, _, _) = compute_summary(&fills, &rounds);
        assert_eq!(
            profit_factor, None,
            "没有亏损回合时盈亏比未定义，不应该伪造一个数字"
        );
    }

    /// 实测踩到的真实坑（跑 `paper_candidate1` 台账演示时发现）：没有任何回合
    /// （空 `Vec`）时，`f64` 的 `Sum` 给出的是 IEEE 754 负零，`{:.2}` 格式化会
    /// 原样打出令人费解的 "-0.00"。`total_fees` 必须显示成干净的 "0.00"。
    #[test]
    fn compute_summary_normalizes_negative_zero_total_fees_when_no_rounds() {
        let fills: Vec<Fill> = vec![];
        let rounds = qb_report::build_round_trips(&fills, &[], &[], &BTreeMap::new());
        assert!(rounds.is_empty());
        let (_, _, _, _, _, _, _, _, _, total_fees, _) = compute_summary(&fills, &rounds);
        assert_eq!(total_fees, 0.0);
        assert!(
            !total_fees.is_sign_negative(),
            "应该是正零，不是负零: {total_fees}"
        );
        assert_eq!(format!("{total_fees:.2}"), "0.00");
    }
}
