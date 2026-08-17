//! qb-report：绩效指标 + 终端表格 + JSON 输出（SPEC §6）。
//!
//! 只依赖 qb-core（+ serde/chrono）。不做任何 IO 之外的事——报告的输入是引擎已经跑完的
//! `EngineOutput` 等价数据（这里用 `RunResult`），不重新触碰 qb-data/qb-engine。

use chrono::NaiveDate;
use qb_core::{CorporateEventRecord, Fill, Rejection, Symbol};
use serde::Serialize;

/// 单次回测（策略或基准）跑完之后，qb-cli 组装出来喂给本 crate 的数据。
#[derive(Debug, Clone)]
pub struct RunResult {
    pub name: String,
    pub equity_curve: Vec<(NaiveDate, f64)>,
    pub fills: Vec<Fill>,
    pub rejections: Vec<Rejection>,
    pub corporate_events: Vec<CorporateEventRecord>,
    pub initial_cash: f64,
}

/// 绩效指标。Sharpe/Calmar 在分母为 0 时用 `None`（JSON 显式 `null`），不产生 Inf/NaN
/// （裁量决定，见项目说明第 9 条：日收益率均值/标准差(ddof=1)*sqrt(252) 定义 Sharpe；
/// 年化收益率=(1+总收益率)^(252/交易日数)-1；年化波动=日收益率标准差(ddof=1)*sqrt(252)）。
#[derive(Debug, Clone, Serialize)]
pub struct Metrics {
    pub total_return: f64,
    pub annualized_return: f64,
    pub annualized_vol: f64,
    pub sharpe: Option<f64>,
    pub max_drawdown: f64,
    pub max_drawdown_start: Option<NaiveDate>,
    pub max_drawdown_end: Option<NaiveDate>,
    pub calmar: Option<f64>,
    pub num_trades: usize,
    pub total_fees: f64,
    pub fee_ratio: f64,
    pub win_rate: Option<f64>,
}

const TRADING_DAYS_PER_YEAR: f64 = 252.0;

pub fn compute_metrics(result: &RunResult) -> Metrics {
    let curve = &result.equity_curve;
    let n = curve.len();
    let initial = result.initial_cash;
    let final_equity = curve.last().map(|(_, e)| *e).unwrap_or(initial);

    let total_return = if initial > 0.0 {
        (final_equity - initial) / initial
    } else {
        0.0
    };

    // 日收益率序列（相邻权益点之间，含首日相对 initial_cash 的收益）。
    let mut daily_returns = Vec::with_capacity(n);
    let mut prev = initial;
    for (_, eq) in curve {
        if prev > 0.0 {
            daily_returns.push((eq - prev) / prev);
        }
        prev = *eq;
    }

    let annualized_return = if n > 0 && (1.0 + total_return) > 0.0 {
        (1.0 + total_return).powf(TRADING_DAYS_PER_YEAR / n as f64) - 1.0
    } else {
        0.0
    };

    let (mean, std_dev) = mean_and_sample_std(&daily_returns);
    let annualized_vol = std_dev * TRADING_DAYS_PER_YEAR.sqrt();
    let sharpe = if std_dev > 0.0 {
        Some((mean / std_dev) * TRADING_DAYS_PER_YEAR.sqrt())
    } else {
        None
    };

    let (max_drawdown, dd_start, dd_end) = max_drawdown(curve);

    let calmar = if max_drawdown > 0.0 {
        Some(annualized_return / max_drawdown)
    } else {
        None
    };

    let total_fees: f64 = result.fills.iter().map(|f| f.fee).sum();
    let fee_ratio = if initial > 0.0 { total_fees / initial } else { 0.0 };
    let win_rate = compute_win_rate(&result.fills);

    Metrics {
        total_return,
        annualized_return,
        annualized_vol,
        sharpe,
        max_drawdown,
        max_drawdown_start: dd_start,
        max_drawdown_end: dd_end,
        calmar,
        num_trades: result.fills.len(),
        total_fees,
        fee_ratio,
        win_rate,
    }
}

fn mean_and_sample_std(xs: &[f64]) -> (f64, f64) {
    let n = xs.len();
    if n == 0 {
        return (0.0, 0.0);
    }
    let mean = xs.iter().sum::<f64>() / n as f64;
    if n < 2 {
        return (mean, 0.0);
    }
    let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n as f64 - 1.0);
    (mean, var.sqrt())
}

fn max_drawdown(curve: &[(NaiveDate, f64)]) -> (f64, Option<NaiveDate>, Option<NaiveDate>) {
    let mut peak = f64::MIN;
    let mut peak_date: Option<NaiveDate> = None;
    let mut worst = 0.0_f64;
    let mut worst_start = None;
    let mut worst_end = None;
    for (date, eq) in curve {
        if *eq > peak {
            peak = *eq;
            peak_date = Some(*date);
        }
        if peak > 0.0 {
            let dd = (peak - eq) / peak;
            if dd > worst {
                worst = dd;
                worst_start = peak_date;
                worst_end = Some(*date);
            }
        }
    }
    (worst, worst_start, worst_end)
}

/// 胜率（按"持仓深度回合"定义，裁量决定见项目说明第 10 条）：品种份额从 0 变为 >0
/// 开始一个回合，累计买入成本(notional+fee) vs 累计卖出净收入(notional-fee)，回合再次
/// 回到 0 份额时结算，pnl>0 记一次胜。
fn compute_win_rate(fills: &[Fill]) -> Option<f64> {
    use std::collections::BTreeMap;
    struct Round {
        shares_open: f64,
        buy_cost: f64,
        sell_proceeds: f64,
    }
    let mut rounds: BTreeMap<Symbol, Round> = BTreeMap::new();
    let mut wins = 0usize;
    let mut total_rounds = 0usize;

    for fill in fills {
        let round = rounds.entry(fill.symbol.clone()).or_insert(Round {
            shares_open: 0.0,
            buy_cost: 0.0,
            sell_proceeds: 0.0,
        });
        match fill.side {
            qb_core::Side::Buy => {
                round.shares_open += fill.shares;
                round.buy_cost += fill.shares * fill.price + fill.fee;
            }
            qb_core::Side::Sell => {
                round.shares_open -= fill.shares;
                round.sell_proceeds += fill.shares * fill.price - fill.fee;
                if round.shares_open.abs() < qb_core::EPS {
                    total_rounds += 1;
                    if round.sell_proceeds - round.buy_cost > 0.0 {
                        wins += 1;
                    }
                    round.buy_cost = 0.0;
                    round.sell_proceeds = 0.0;
                    round.shares_open = 0.0;
                }
            }
        }
    }

    if total_rounds == 0 {
        None
    } else {
        Some(wins as f64 / total_rounds as f64)
    }
}

/// 完整报告：策略 vs 基准。
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub strategy_name: String,
    pub benchmark_name: String,
    pub strategy_metrics: Metrics,
    pub benchmark_metrics: Metrics,
    pub strategy_equity_curve: Vec<(NaiveDate, f64)>,
    pub benchmark_equity_curve: Vec<(NaiveDate, f64)>,
    pub strategy_fills: Vec<Fill>,
    pub strategy_rejections: Vec<Rejection>,
    /// SPEC-M2-增量.md v2 §3："产生显式记录（报告新增 corporate_events 数组...）"。
    pub strategy_corporate_events: Vec<CorporateEventRecord>,
    pub benchmark_fills: Vec<Fill>,
    pub benchmark_rejections: Vec<Rejection>,
    pub benchmark_corporate_events: Vec<CorporateEventRecord>,
}

pub fn build_report(strategy: &RunResult, benchmark: &RunResult) -> Report {
    Report {
        strategy_name: strategy.name.clone(),
        benchmark_name: benchmark.name.clone(),
        strategy_metrics: compute_metrics(strategy),
        benchmark_metrics: compute_metrics(benchmark),
        strategy_equity_curve: strategy.equity_curve.clone(),
        benchmark_equity_curve: benchmark.equity_curve.clone(),
        strategy_fills: strategy.fills.clone(),
        strategy_rejections: strategy.rejections.clone(),
        strategy_corporate_events: strategy.corporate_events.clone(),
        benchmark_fills: benchmark.fills.clone(),
        benchmark_rejections: benchmark.rejections.clone(),
        benchmark_corporate_events: benchmark.corporate_events.clone(),
    }
}

/// 终端对齐表格：策略 vs 基准两列。
pub fn render_table(report: &Report) -> String {
    let mut out = String::new();
    let rows: Vec<(&str, String, String)> = vec![
        (
            "总收益率",
            fmt_pct(report.strategy_metrics.total_return),
            fmt_pct(report.benchmark_metrics.total_return),
        ),
        (
            "年化收益率",
            fmt_pct(report.strategy_metrics.annualized_return),
            fmt_pct(report.benchmark_metrics.annualized_return),
        ),
        (
            "年化波动",
            fmt_pct(report.strategy_metrics.annualized_vol),
            fmt_pct(report.benchmark_metrics.annualized_vol),
        ),
        (
            "Sharpe",
            fmt_opt(report.strategy_metrics.sharpe),
            fmt_opt(report.benchmark_metrics.sharpe),
        ),
        (
            "最大回撤",
            fmt_pct(report.strategy_metrics.max_drawdown),
            fmt_pct(report.benchmark_metrics.max_drawdown),
        ),
        (
            "Calmar",
            fmt_opt(report.strategy_metrics.calmar),
            fmt_opt(report.benchmark_metrics.calmar),
        ),
        (
            "交易次数",
            report.strategy_metrics.num_trades.to_string(),
            report.benchmark_metrics.num_trades.to_string(),
        ),
        (
            "总费用",
            fmt_money(report.strategy_metrics.total_fees),
            fmt_money(report.benchmark_metrics.total_fees),
        ),
        (
            "费用占初始资金比",
            fmt_pct(report.strategy_metrics.fee_ratio),
            fmt_pct(report.benchmark_metrics.fee_ratio),
        ),
        (
            "胜率",
            fmt_opt_pct(report.strategy_metrics.win_rate),
            fmt_opt_pct(report.benchmark_metrics.win_rate),
        ),
        (
            // SPEC-M2 增量：分红/送转现金流在报告里必须可见，不能只藏在 JSON 的 corporate_events
            // 数组里（裁量决定：终端表格新增这一行，不在契约强制要求之内）。
            "分红现金合计",
            fmt_money(report.strategy_corporate_events.iter().map(|d| d.cash).sum()),
            fmt_money(report.benchmark_corporate_events.iter().map(|d| d.cash).sum()),
        ),
    ];

    let label_w = 18usize;
    let col_w = [&report.strategy_name, &report.benchmark_name]
        .iter()
        .map(|s| s.chars().count())
        .chain(rows.iter().flat_map(|(_, s, b)| [s.chars().count(), b.chars().count()]))
        .max()
        .unwrap_or(10)
        .max(10)
        + 2;

    out.push_str(&format!(
        "{:<label_w$}{:>col_w$}{:>col_w$}\n",
        "指标", report.strategy_name, report.benchmark_name
    ));
    out.push_str(&"-".repeat(label_w + col_w + col_w));
    out.push('\n');
    for (label, s, b) in rows {
        out.push_str(&format!("{label:<label_w$}{s:>col_w$}{b:>col_w$}\n"));
    }
    out
}

fn fmt_pct(x: f64) -> String {
    format!("{:.2}%", x * 100.0)
}

fn fmt_opt(x: Option<f64>) -> String {
    match x {
        Some(v) => format!("{v:.3}"),
        None => "N/A".to_string(),
    }
}

fn fmt_opt_pct(x: Option<f64>) -> String {
    match x {
        Some(v) => fmt_pct(v),
        None => "N/A".to_string(),
    }
}

fn fmt_money(x: f64) -> String {
    format!("{x:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2020, 1, day).unwrap()
    }

    #[test]
    fn total_return_and_max_drawdown() {
        let result = RunResult {
            name: "test".to_string(),
            equity_curve: vec![(d(1), 100.0), (d(2), 120.0), (d(3), 90.0), (d(4), 108.0)],
            fills: vec![],
            rejections: vec![],
            corporate_events: vec![],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        assert!((m.total_return - 0.08).abs() < 1e-9);
        // peak=120 @d2, trough=90 @d3 -> dd = 30/120 = 0.25
        assert!((m.max_drawdown - 0.25).abs() < 1e-9);
        assert_eq!(m.max_drawdown_start, Some(d(2)));
        assert_eq!(m.max_drawdown_end, Some(d(3)));
    }

    #[test]
    fn flat_curve_has_no_sharpe_or_calmar() {
        let result = RunResult {
            name: "flat".to_string(),
            equity_curve: vec![(d(1), 100.0), (d(2), 100.0), (d(3), 100.0)],
            fills: vec![],
            rejections: vec![],
            corporate_events: vec![],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        assert_eq!(m.sharpe, None);
        assert_eq!(m.calmar, None);
        assert_eq!(m.max_drawdown, 0.0);
    }

    #[test]
    fn win_rate_over_full_round_trip() {
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: vec![(d(1), 100.0), (d(2), 110.0)],
            fills: vec![
                Fill {
                    symbol: Symbol::from("AAA"),
                    side: qb_core::Side::Buy,
                    shares: 10.0,
                    price: 10.0,
                    fee: 1.0,
                    date: d(1),
                },
                Fill {
                    symbol: Symbol::from("AAA"),
                    side: qb_core::Side::Sell,
                    shares: 10.0,
                    price: 12.0,
                    fee: 1.0,
                    date: d(2),
                },
            ],
            rejections: vec![],
            corporate_events: vec![],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        // buy_cost=101, sell_proceeds=119 -> pnl=18>0 -> win
        assert_eq!(m.win_rate, Some(1.0));
        assert_eq!(m.num_trades, 2);
        assert!((m.total_fees - 2.0).abs() < 1e-9);
    }
}
