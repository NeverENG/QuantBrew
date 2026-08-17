//! qb-report：绩效指标 + 终端表格 + JSON 输出（SPEC §6）。
//!
//! 只依赖 qb-core（+ serde/chrono）。不做任何 IO 之外的事——报告的输入是引擎已经跑完的
//! `EngineOutput` 等价数据（这里用 `RunResult`），不重新触碰 qb-data/qb-engine。

use chrono::NaiveDate;
use qb_core::{CorporateEventRecord, Fill, Rejection, RiskEvent, Symbol};
use serde::{Deserialize, Serialize};

/// 单次回测（策略或基准）跑完之后，qb-cli 组装出来喂给本 crate 的数据。
#[derive(Debug, Clone)]
pub struct RunResult {
    pub name: String,
    pub equity_curve: Vec<(NaiveDate, f64)>,
    /// 每日持仓标的数（SPEC-M3-增量.md §3.4 组合报告增量项之一："平均持仓标的数"）；
    /// 与 `equity_curve` 同序、同长度对齐，来自 `qb_engine::EngineOutput::holdings_curve`。
    pub holdings_curve: Vec<(NaiveDate, usize)>,
    pub fills: Vec<Fill>,
    pub rejections: Vec<Rejection>,
    pub corporate_events: Vec<CorporateEventRecord>,
    /// 风控叠加层干预记录（SPEC-M5-增量.md §3）。不配 `[risk]` 时恒为空 `Vec`。
    pub risk_events: Vec<RiskEvent>,
    pub initial_cash: f64,
}

/// 绩效指标。Sharpe/Calmar 在分母为 0 时用 `None`（JSON 显式 `null`），不产生 Inf/NaN
/// （裁量决定，见项目说明第 9 条：日收益率均值/标准差(ddof=1)*sqrt(252) 定义 Sharpe；
/// 年化收益率=(1+总收益率)^(252/交易日数)-1；年化波动=日收益率标准差(ddof=1)*sqrt(252)）。
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// 再平衡次数（SPEC-M3-增量.md §3.4）：出现过至少一笔成交的、不同的成交日期数。
    /// 裁量决定（见项目说明）：不依赖策略自己"是不是 CsMomentum"，只从 Fill 的日期
    /// 集合数出来——引擎按 T+1 把同一轮信号产生的订单聚在同一天撮合，这个通用定义
    /// 对单标的策略一样成立（退化为"成交日期数"，即换手事件数）。
    pub num_rebalances: usize,
    /// 平均持仓标的数：`holdings_curve` 每日快照值的算术平均；曲线为空时为 0.0。
    pub avg_holdings: f64,
    /// 年化换手率（SPEC-M3-增量.md §3.4 公式）：Σ|成交额|/2/日均权益×252/天数。
    /// 天数=0 或日均权益<=0 时为 `None`（除零防护），不产生 Inf/NaN。
    pub turnover: Option<f64>,
    /// 停牌拒单计数（SPEC-M3-增量.md §3.4）：`Rejection.reason` 含"停牌"字样的条数
    /// （引擎里"当日无 bar，无法撮合"这条路径的措辞固定含"停牌"二字，见 qb-engine）。
    pub halt_rejections: usize,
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

    let num_rebalances = {
        use std::collections::BTreeSet;
        result.fills.iter().map(|f| f.date).collect::<BTreeSet<_>>().len()
    };

    let avg_holdings = if result.holdings_curve.is_empty() {
        0.0
    } else {
        result.holdings_curve.iter().map(|(_, n)| *n as f64).sum::<f64>() / result.holdings_curve.len() as f64
    };

    let turnover = compute_turnover(result, curve);

    let halt_rejections = result.rejections.iter().filter(|r| r.reason.contains("停牌")).count();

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
        num_rebalances,
        avg_holdings,
        turnover,
        halt_rejections,
    }
}

/// 年化换手率（SPEC-M3-增量.md §3.4）：`Σ|成交额| / 2 / 日均权益 × 252 / 天数`。
/// 除零防护：天数=0 或日均权益<=0 时返回 `None`（不产生 Inf/NaN）。
fn compute_turnover(result: &RunResult, curve: &[(NaiveDate, f64)]) -> Option<f64> {
    let n_days = curve.len();
    if n_days == 0 {
        return None;
    }
    let mean_equity = curve.iter().map(|(_, e)| *e).sum::<f64>() / n_days as f64;
    if mean_equity <= 0.0 {
        return None;
    }
    let total_notional: f64 = result.fills.iter().map(|f| (f.shares * f.price).abs()).sum();
    Some(total_notional / 2.0 / mean_equity * (TRADING_DAYS_PER_YEAR / n_days as f64))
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
    /// SPEC-M5-增量.md §3："进报告 JSON 的 risk_events 数组"。`skip_serializing_if`
    /// 是刻意的裁量决定（不是 SPEC 字面要求）：不配 `[risk]` 时这两个字段恒为空
    /// `Vec`，序列化后完全不出现在 JSON 里——保证"不配 `[risk]` 时 report.json
    /// 逐字节不变"这条零回归红线（SPEC-M5 §4 第 1 条），而不是让所有既有配置的
    /// report.json 都多出两个空数组字段。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub strategy_risk_events: Vec<RiskEvent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub benchmark_risk_events: Vec<RiskEvent>,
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
        strategy_risk_events: strategy.risk_events.clone(),
        benchmark_risk_events: benchmark.risk_events.clone(),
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
        (
            "再平衡次数",
            report.strategy_metrics.num_rebalances.to_string(),
            report.benchmark_metrics.num_rebalances.to_string(),
        ),
        (
            "平均持仓标的数",
            format!("{:.2}", report.strategy_metrics.avg_holdings),
            format!("{:.2}", report.benchmark_metrics.avg_holdings),
        ),
        (
            "年化换手率",
            fmt_opt_pct(report.strategy_metrics.turnover),
            fmt_opt_pct(report.benchmark_metrics.turnover),
        ),
        (
            "停牌拒单次数",
            report.strategy_metrics.halt_rejections.to_string(),
            report.benchmark_metrics.halt_rejections.to_string(),
        ),
    ];

    // SPEC-M5-增量.md §3："终端表格加'风控干预次数'一行"。裁量决定（超出 SPEC 字面
    // 要求）：只有当至少一侧真的发生过风控干预时才加这一行——无条件加会让所有既有
    // 配置（不配 `[risk]`）的终端输出也多一行，破坏"不配 [risk] 时行为逐字节一致"
    // 这条零回归红线（这里比 JSON 报告体更严格：stdout 表格也纳入零回归检查范围）。
    let mut rows = rows;
    if !report.strategy_risk_events.is_empty() || !report.benchmark_risk_events.is_empty() {
        rows.push((
            "风控干预次数",
            report.strategy_risk_events.len().to_string(),
            report.benchmark_risk_events.len().to_string(),
        ));
    }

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
            risk_events: vec![],
            holdings_curve: vec![],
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
            risk_events: vec![],
            holdings_curve: vec![],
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
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        // buy_cost=101, sell_proceeds=119 -> pnl=18>0 -> win
        assert_eq!(m.win_rate, Some(1.0));
        assert_eq!(m.num_trades, 2);
        assert!((m.total_fees - 2.0).abs() < 1e-9);
    }

    fn fill(symbol: &str, side: qb_core::Side, shares: f64, price: f64, date: NaiveDate) -> Fill {
        Fill {
            symbol: Symbol::from(symbol),
            side,
            shares,
            price,
            fee: 0.0,
            date,
        }
    }

    #[test]
    fn num_rebalances_counts_distinct_fill_dates_not_fill_count() {
        // 同一天两笔成交（AAA 买、BBB 买）算一次再平衡；另一天一笔算第二次。
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: vec![(d(1), 100.0), (d(2), 100.0)],
            fills: vec![
                fill("AAA", qb_core::Side::Buy, 1.0, 10.0, d(1)),
                fill("BBB", qb_core::Side::Buy, 1.0, 10.0, d(1)),
                fill("AAA", qb_core::Side::Sell, 1.0, 10.0, d(2)),
            ],
            rejections: vec![],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        assert_eq!(m.num_rebalances, 2, "3 笔成交但只有 2 个不同日期");
        assert_eq!(m.num_trades, 3, "num_trades 仍然是笔数，不是日期数");
    }

    #[test]
    fn avg_holdings_is_mean_of_holdings_curve() {
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: vec![(d(1), 100.0), (d(2), 100.0), (d(3), 100.0)],
            fills: vec![],
            rejections: vec![],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![(d(1), 1), (d(2), 2), (d(3), 3)],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        assert!((m.avg_holdings - 2.0).abs() < 1e-9, "(1+2+3)/3 = 2.0，got {}", m.avg_holdings);
    }

    #[test]
    fn turnover_matches_formula_with_clean_numbers() {
        // equity_curve 两天都是 100.0 -> 日均权益=100.0，天数=2。
        // 两笔成交各 notional=10*10=100.0 -> Σ|成交额|=200.0。
        // turnover = 200.0/2/100.0 * (252/2) = 1.0 * 126.0 = 126.0。
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: vec![(d(1), 100.0), (d(2), 100.0)],
            fills: vec![
                fill("AAA", qb_core::Side::Buy, 10.0, 10.0, d(1)),
                fill("AAA", qb_core::Side::Sell, 10.0, 10.0, d(2)),
            ],
            rejections: vec![],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        let turnover = m.turnover.expect("mean_equity>0 且天数>0，应该有值");
        assert!((turnover - 126.0).abs() < 1e-9, "got {turnover}");
    }

    #[test]
    fn turnover_is_none_when_equity_curve_is_empty() {
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: vec![],
            fills: vec![],
            rejections: vec![],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        assert_eq!(m.turnover, None, "天数=0 应该走除零防护返回 None");
        assert_eq!(m.avg_holdings, 0.0);
    }

    #[test]
    fn halt_rejections_only_counts_reason_containing_halt_keyword() {
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: vec![(d(1), 100.0)],
            fills: vec![],
            rejections: vec![
                Rejection {
                    order: qb_core::Order {
                        symbol: Symbol::from("AAA"),
                        side: qb_core::Side::Buy,
                        shares: 100.0,
                        signal_date: d(1),
                    },
                    reason: "AAA 当日无行情（停牌/无数据），无法撮合".to_string(),
                    date: d(1),
                },
                Rejection {
                    order: qb_core::Order {
                        symbol: Symbol::from("BBB"),
                        side: qb_core::Side::Buy,
                        shares: 100.0,
                        signal_date: d(1),
                    },
                    reason: "涨停拒单：开盘价 11.10 较昨收 10.00 涨幅 11.00% >= 9.90%".to_string(),
                    date: d(1),
                },
            ],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash: 100.0,
        };
        let m = compute_metrics(&result);
        assert_eq!(m.halt_rejections, 1, "只有含“停牌”字样的那一条才算停牌拒单");
    }

    fn minimal_result(name: &str, risk_events: Vec<qb_core::RiskEvent>) -> RunResult {
        RunResult {
            name: name.to_string(),
            equity_curve: vec![(d(1), 100.0)],
            fills: vec![],
            rejections: vec![],
            corporate_events: vec![],
            risk_events,
            holdings_curve: vec![],
            initial_cash: 100.0,
        }
    }

    // --- SPEC-M5-增量.md §3：risk_events 报告接线 + 零回归（不配 [risk] 时字段不出现）---

    #[test]
    fn report_json_omits_risk_events_fields_when_both_empty() {
        let report = build_report(&minimal_result("strategy", vec![]), &minimal_result("benchmark", vec![]));
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            !json.contains("risk_events"),
            "不配 [risk] 时 risk_events 字段不应出现在 JSON 里（零回归红线）: {json}"
        );
    }

    #[test]
    fn report_json_includes_risk_events_when_present() {
        let ev = qb_core::RiskEvent {
            date: d(1),
            kind: "drawdown_breaker".to_string(),
            detail: "test".to_string(),
        };
        let report = build_report(&minimal_result("strategy", vec![ev]), &minimal_result("benchmark", vec![]));
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("strategy_risk_events"));
        assert!(json.contains("drawdown_breaker"));
        assert!(!json.contains("benchmark_risk_events"), "基准侧仍为空，字段应被跳过");
    }

    #[test]
    fn render_table_omits_risk_row_when_no_risk_events() {
        let report = build_report(&minimal_result("strategy", vec![]), &minimal_result("benchmark", vec![]));
        let table = render_table(&report);
        assert!(!table.contains("风控干预次数"), "不配 [risk] 时终端表格不应多出这一行（零回归）");
    }

    #[test]
    fn render_table_includes_risk_row_when_risk_events_present() {
        let ev = qb_core::RiskEvent {
            date: d(1),
            kind: "concentration_clamp".to_string(),
            detail: "test".to_string(),
        };
        let report = build_report(&minimal_result("strategy", vec![ev.clone(), ev]), &minimal_result("benchmark", vec![]));
        let table = render_table(&report);
        assert!(table.contains("风控干预次数"));
        let row = table.lines().find(|l| l.contains("风控干预次数")).unwrap();
        assert!(row.contains('2'), "策略侧应显示 2 次干预: {row}");
    }
}
