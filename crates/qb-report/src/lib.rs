//! qb-report：绩效指标 + 终端表格 + JSON 输出（SPEC §6）。
//!
//! 只依赖 qb-core（+ serde/chrono）。不做任何 IO 之外的事——报告的输入是引擎已经跑完的
//! `EngineOutput` 等价数据（这里用 `RunResult`），不重新触碰 qb-data/qb-engine。

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use qb_core::{
    CorporateEventRecord, ExitEvent, Fill, Order, Portfolio, RebalanceAttribution,
    RebalanceWeightCheck, RejectReason, Rejection, RiskEvent, Symbol, UniverseExitEvent,
};
use serde::{Deserialize, Serialize};

mod trades;
pub use trades::{RoundTrip, build_round_trips, round_id_for_fill, round_trip_win_rate};

/// 单次回测（策略或基准）跑完之后，qb-cli 组装出来喂给本 crate 的数据。
#[derive(Debug, Clone, Default)]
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
    /// 止损/止盈插槽干预记录（SPEC-M24-增量.md §3/§8）。不配 `[exit]` 时恒为空
    /// `Vec`，来自 `qb_engine::EngineOutput::exit_events`。
    pub exit_events: Vec<ExitEvent>,
    /// 强制清算插槽干预记录（SPEC-M26-增量.md §3）。`exit_dates` 为空（`files` 模式
    /// 恒如此）时恒为空 `Vec`，来自 `qb_engine::EngineOutput::universe_exit_events`。
    pub universe_exit_events: Vec<UniverseExitEvent>,
    pub initial_cash: f64,
    /// 每日快照时刻的账户现金（SPEC-M6-增量.md §2：台账 `cash` 字段需要逐日现金，不能
    /// 只有期末 `final_portfolio.cash`）。来自 `qb_engine::EngineOutput::cash_curve`，
    /// 与 `equity_curve` 同序、同长度对齐。`quantbrew run`/`walkforward` 的既有报告不
    /// 消费这个字段，纯新增可观测量，零回归。
    pub cash_curve: Vec<(NaiveDate, f64)>,
    /// 期末（`equity_curve` 最后一天收盘、日终结算后）账户状态（SPEC-M6-增量.md §2：
    /// 台账 `positions` 字段）。`quantbrew paper step` 的数据切片总是刚好在 `as_of`
    /// 那天截止，所以"期末"就是"as_of 当天"——不需要逐日持仓曲线，只需要这一个
    /// 期末快照。`quantbrew run`/`walkforward` 不消费这个字段。
    pub final_portfolio: Portfolio,
    /// 由 `equity_curve` 最后一天的收盘信号生成、但因数据在这里截止而从未被撮合的挂单
    /// （SPEC-M6-增量.md §2：台账 `planned_orders` 字段，"明日计划订单"）。来自
    /// `qb_engine::EngineOutput::pending_orders`。`quantbrew run`/`walkforward` 不消费。
    pub pending_orders: Vec<Order>,
    /// SPEC-M9-增量.md §2：策略自己积累的因子归因记录（目前只有 `FactorCombo` 产出
    /// 非空数据）。来自 `qb_engine::EngineOutput::attribution`。绝大多数策略/回测
    /// 恒为空 `Vec`，零回归。
    pub attribution: Vec<RebalanceAttribution>,
    /// SPEC-M23-增量.md §4/§6（协调者 2026-08-20 裁决）：每次再平衡的"目标权重合计 vs
    /// 实际成交后市值权重合计"对照量。来自
    /// `qb_engine::EngineOutput::rebalance_weight_checks`。对全部策略统一生效，不区分
    /// sizing_kind——只要该次回测发生过至少一次带正权重信号的再平衡，就会非空。
    pub rebalance_weight_checks: Vec<RebalanceWeightCheck>,
    /// M25（闲置现金收益建模）：全程累计的现金利息（元，绝对金额）。来自
    /// `qb_engine::EngineOutput::total_cash_interest`。不配置
    /// `engine.cash_yield_annual_pct`（或配 0）时恒为 `0.0`，零回归。
    pub total_cash_interest: f64,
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
    /// 停牌拒单计数（SPEC-M3-增量.md §3.4）：`Rejection.reason_kind == RejectReason::Halt`
    /// 的条数。M7.5 架构巡检修订：旧版靠 `Rejection.reason` 是否含"停牌"二字这个
    /// 字符串匹配来判定（CLAUDE.md 禁令 1 的真实反例——改一下措辞就会悄悄破坏这项
    /// 统计），现在统计一律走 `qb_core::RejectReason` 结构化枚举，跟展示用的
    /// `reason` 字符串完全解耦。M16 技术打磨专项：本字段现在直接从
    /// `rejections_by_reason[&RejectReason::Halt]` 读出（同一份统计，不是两次独立
    /// 计算），保证两者恒等——不是靠测试碰巧断言相等，是靠只有一个计算来源。
    pub halt_rejections: usize,
    /// 按 `qb_core::RejectReason` 全部变体分类的拒单计数（M16 技术打磨专项：一次资金
    /// 敏感性分析里，"不足一手拒单"只能靠 `Rejection.reason` 字符串匹配统计——违反
    /// CLAUDE.md 禁令 1，这里把语义补到类型层）。用 `BTreeMap` 而非 `HashMap`
    /// （SPEC §0.2 禁止 `HashMap`，`RejectReason` 已加 `Ord` 专供此处当 key）；
    /// `compute_metrics` 里穷举初始化全部 7 个变体为 0 再计数，因此这个 map 永远是
    /// "全枚举分类"——不会因为某类拒单在这次回测里从未发生就在 JSON 里缺席这个 key,
    /// 序列化成如 `{"BelowOneLot":0,"Halt":0,...}` 的对象（key 是变体名字符串，serde
    /// 对 fieldless enum 的默认序列化行为；JSON 里的 key 顺序是按变体名字母序，不是
    /// 枚举声明顺序——两者都确定性，但不是同一个顺序，详见 `RejectReason` 文档注释）。
    /// `#[serde(default)]`：读老版本
    /// 没有这个字段的 `report.json`/`wf.json` 时补一个空 map，不因为新增必填字段
    /// 让既有报告文件反序列化失败（`crates/qb-cli/src/trades.rs` 会读旧
    /// report.json，这条防护是真实需要，不是防御性摆设）。
    #[serde(default)]
    pub rejections_by_reason: BTreeMap<RejectReason, usize>,
    /// Sortino 比率（SPEC-M5.5-打磨.md §3，rf=0）：跟 Sharpe 同一个分子（日收益率
    /// 均值），分母换成"下行波动"——只用日收益率 < 0 的那些点，样本标准差(ddof=1)，
    /// 但分母的样本数仍取全部交易日数 n（不是只数负收益的天数），即
    /// `downside_var = Σ_{r<0} r² / (n-1)`（裁量决定：这是"目标下行方差"以 rf=0 为
    /// 目标、按全周期样本数取 ddof=1 的口径，跟标准 Sortino 教科书公式用 1/n 而非
    /// 1/(n-1) 略有差异，但跟本项目 Sharpe/年化波动统一用 ddof=1 的既有口径保持一致，
    /// 见 SPEC §3 的要求"与既有口径一致，ddof=1"）。分母为 0（没有任何下行日，或
    /// 交易日数<2）时为 `None`，同 Sharpe 的除零防护。
    pub sortino: Option<f64>,
    /// 相对基准的 alpha（SPEC-M5.5-打磨.md §3）：策略日收益率对基准日收益率做 OLS
    /// 回归，`alpha_annualized = (mean(r_s) - beta*mean(r_b)) × 252`。只在
    /// `build_report` 里为 `strategy_metrics` 填充（基准相对自己求 alpha/beta 没有
    /// 意义）；单独调用 `compute_metrics` 时恒为 `None`（拿不到基准数据）。
    pub alpha: Option<f64>,
    /// 相对基准的 beta（同上 OLS 回归的斜率）：`beta = Cov(r_s,r_b) / Var(r_b)`。
    /// 基准日收益率方差为 0（比如基准是纯现金策略）或两条日收益率序列长度不一致
    /// （日期轴没对齐，"基准列不适用"）时为 `None`。
    pub beta: Option<f64>,
    /// 月度收益表（SPEC-M5.5-打磨.md §3）：只进 JSON，终端不打印（避免表格过宽）。
    /// 每个月的收益率 = 月末权益/月初权益(=上月末权益，第一个月是 initial_cash) − 1。
    pub monthly_returns: Vec<MonthlyReturn>,
    /// M25（闲置现金收益建模，用户裁决"可以优化"）：累计现金利息（元，绝对金额，跟
    /// `total_fees` 同一种"费用类汇总"口径，只是符号相反——利息是收入不是支出）。
    /// 直接取自 `RunResult::total_cash_interest`（引擎侧唯一计算来源，这里不重算）。
    /// `skip_serializing_if`/`default`：不配置 `engine.cash_yield_annual_pct`（或配 0）
    /// 时恒为 `0.0`，序列化时整个 key 都不出现在 report.json 里——保证"不启用这项
    /// 功能时 report.json 逐字节不变"（零回归红线），跟 M5 `risk_events`/M24
    /// `exit_events` 的先例同一个理由（见 `Report` 结构体那几个字段的文档注释）。
    /// `default` 补 `Deserialize` 侧缺省值，读老版本 report.json（没有这个字段）时
    /// 不会因为多出的必填字段报错。
    #[serde(skip_serializing_if = "is_zero", default)]
    pub total_cash_interest: f64,
}

/// `Metrics::total_cash_interest` 的 `skip_serializing_if` 谓词：浮点数没有内建的
/// `is_zero`（不像 `Vec::is_empty` 是标准库现成方法），这里补一个同名风格的小函数。
fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// 单个月份的收益率（`Metrics::monthly_returns` 的元素）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MonthlyReturn {
    pub year: i32,
    pub month: u32,
    pub return_pct: f64,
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
    let fee_ratio = if initial > 0.0 {
        total_fees / initial
    } else {
        0.0
    };
    let win_rate = compute_win_rate(&result.fills, &result.corporate_events);

    let num_rebalances = {
        use std::collections::BTreeSet;
        result
            .fills
            .iter()
            .map(|f| f.date)
            .collect::<BTreeSet<_>>()
            .len()
    };

    let avg_holdings = if result.holdings_curve.is_empty() {
        0.0
    } else {
        result
            .holdings_curve
            .iter()
            .map(|(_, n)| *n as f64)
            .sum::<f64>()
            / result.holdings_curve.len() as f64
    };

    let turnover = compute_turnover(result, curve);

    let rejections_by_reason = count_rejections_by_reason(&result.rejections);
    // 从同一份统计里读，不单独再数一遍——halt_rejections 与 rejections_by_reason[Halt]
    // 恒等是靠"只有一个计算来源"保证的,不是靠约定。`.get(...).unwrap_or(0)`防御性写法：
    // 即便未来 map 因为某种反序列化路径变得稀疏（如老 report.json 经 `#[serde(default)]`
    // 补出空 map),这里也不会 panic。
    let halt_rejections = rejections_by_reason
        .get(&RejectReason::Halt)
        .copied()
        .unwrap_or(0);

    let sortino = compute_sortino(&daily_returns, mean);
    let monthly_returns = compute_monthly_returns(curve, initial);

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
        rejections_by_reason,
        sortino,
        alpha: None,
        beta: None,
        monthly_returns,
        total_cash_interest: result.total_cash_interest,
    }
}

/// 按 `RejectReason` 全部变体分类计数（`Metrics::rejections_by_reason` 的计算逻辑）。
/// `match` 刻意不写 `_` 兜底：未来给 `RejectReason` 新增变体时,这里会编译失败,
/// 逼着改这里同步补一个计数器,而不是让新的拒单原因悄悄漏统计（同一防呆原则见
/// `qb_core::RejectReason` 文档注释、`AShareRules::validate` 的穷举拒单分支）。
fn count_rejections_by_reason(rejections: &[Rejection]) -> BTreeMap<RejectReason, usize> {
    let mut halt = 0usize;
    let mut price_limit = 0usize;
    let mut insufficient_sellable = 0usize;
    let mut no_position = 0usize;
    let mut non_positive_shares = 0usize;
    let mut below_one_lot = 0usize;
    let mut insufficient_cash = 0usize;

    for r in rejections {
        match r.reason_kind {
            RejectReason::Halt => halt += 1,
            RejectReason::PriceLimit => price_limit += 1,
            RejectReason::InsufficientSellable => insufficient_sellable += 1,
            RejectReason::NoPosition => no_position += 1,
            RejectReason::NonPositiveShares => non_positive_shares += 1,
            RejectReason::BelowOneLot => below_one_lot += 1,
            RejectReason::InsufficientCash => insufficient_cash += 1,
        }
    }

    // 穷举写入全部 7 个 key（即使计数为 0）——`rejections_by_reason` 是"全枚举分类"，
    // 不是稀疏 map：某类拒单这次回测里一次没发生，JSON 里仍然要看到它的 key 是 0，
    // 而不是这个 key 干脆不存在（两者对消费方语义不同：前者是"确认统计过、结果是
    // 零"，后者容易被误读成"没统计这一类"）。
    let mut by_reason = BTreeMap::new();
    by_reason.insert(RejectReason::Halt, halt);
    by_reason.insert(RejectReason::PriceLimit, price_limit);
    by_reason.insert(RejectReason::InsufficientSellable, insufficient_sellable);
    by_reason.insert(RejectReason::NoPosition, no_position);
    by_reason.insert(RejectReason::NonPositiveShares, non_positive_shares);
    by_reason.insert(RejectReason::BelowOneLot, below_one_lot);
    by_reason.insert(RejectReason::InsufficientCash, insufficient_cash);
    by_reason
}

/// Sortino 比率（见 `Metrics::sortino` 文档注释的口径说明）：分子跟 Sharpe 共用同一个
/// `mean`（日收益率均值，rf=0），分母是"目标下行方差"的平方根再年化。
fn compute_sortino(daily_returns: &[f64], mean: f64) -> Option<f64> {
    let n = daily_returns.len();
    if n < 2 {
        return None;
    }
    let downside_sq_sum: f64 = daily_returns
        .iter()
        .filter(|r| **r < 0.0)
        .map(|r| r * r)
        .sum();
    let downside_var = downside_sq_sum / (n as f64 - 1.0);
    if downside_var <= 0.0 {
        return None;
    }
    let downside_dev = downside_var.sqrt();
    Some((mean / downside_dev) * TRADING_DAYS_PER_YEAR.sqrt())
}

/// 月度收益表（见 `Metrics::monthly_returns` 文档注释的口径说明）：按 `(year, month)`
/// 分组 `equity_curve`，每组的收益率 = 组内最后一个权益点 / 组开始前的权益 − 1
/// （"组开始前的权益" = 上一组最后一个权益点，第一组则是 `initial_cash`）。
fn compute_monthly_returns(curve: &[(NaiveDate, f64)], initial_cash: f64) -> Vec<MonthlyReturn> {
    let mut out = Vec::new();
    let mut month_start_equity = initial_cash;
    let mut current_key: Option<(i32, u32)> = None;
    let mut last_in_month = initial_cash;

    let flush =
        |out: &mut Vec<MonthlyReturn>, key: (i32, u32), start_equity: f64, end_equity: f64| {
            let ret = if start_equity > 0.0 {
                end_equity / start_equity - 1.0
            } else {
                0.0
            };
            out.push(MonthlyReturn {
                year: key.0,
                month: key.1,
                return_pct: ret,
            });
        };

    for (date, eq) in curve {
        let key = (date.year(), date.month());
        match current_key {
            None => {
                current_key = Some(key);
                last_in_month = *eq;
            }
            Some(k) if k == key => {
                last_in_month = *eq;
            }
            Some(k) => {
                flush(&mut out, k, month_start_equity, last_in_month);
                month_start_equity = last_in_month;
                current_key = Some(key);
                last_in_month = *eq;
            }
        }
    }
    if let Some(k) = current_key {
        flush(&mut out, k, month_start_equity, last_in_month);
    }
    out
}

/// 相对基准的 alpha/beta（SPEC-M5.5-打磨.md §3，OLS）：`beta = Cov(r_s,r_b)/Var(r_b)`，
/// `alpha_annualized = (mean(r_s) - beta×mean(r_b)) × 252`。只有 `build_report`
/// 调用（需要同时拿到策略和基准两条 `RunResult`），单独用 `compute_metrics` 时
/// `Metrics.alpha`/`beta` 恒为 `None`。
///
/// "基准列不适用"（SPEC 原文）时返回 `(None, None)`：两条日收益率序列长度不一致
/// （日期轴没对齐，常见于 walk-forward 的窗口化切片）、天数<2、或基准方差为 0
/// （比如基准是从不交易的纯现金策略，日收益率恒为 0，回归无意义）。
fn compute_alpha_beta(strategy: &RunResult, benchmark: &RunResult) -> (Option<f64>, Option<f64>) {
    let r_s = daily_returns_of(&strategy.equity_curve, strategy.initial_cash);
    let r_b = daily_returns_of(&benchmark.equity_curve, benchmark.initial_cash);
    if r_s.len() != r_b.len() || r_s.len() < 2 {
        return (None, None);
    }
    let n = r_s.len() as f64;
    let mean_s = r_s.iter().sum::<f64>() / n;
    let mean_b = r_b.iter().sum::<f64>() / n;
    let cov: f64 = r_s
        .iter()
        .zip(r_b.iter())
        .map(|(s, b)| (s - mean_s) * (b - mean_b))
        .sum::<f64>()
        / (n - 1.0);
    let var_b: f64 = r_b.iter().map(|b| (b - mean_b).powi(2)).sum::<f64>() / (n - 1.0);
    if var_b <= 0.0 {
        return (None, None);
    }
    let beta = cov / var_b;
    let alpha_daily = mean_s - beta * mean_b;
    (Some(alpha_daily * TRADING_DAYS_PER_YEAR), Some(beta))
}

/// 从权益曲线重算日收益率序列（与 `compute_metrics` 内部的逻辑一致，独立抽出来给
/// `compute_alpha_beta` 复用，避免两处口径悄悄分叉）。`pub`：SPEC-M7-增量.md §1
/// 的 bootstrap 显著性检验（实现在 qb-cli，本 crate 不新增任何字段/类型，"引擎/报告层
/// 结构零改动"）需要从策略/基准的权益曲线重新推出配对日收益率序列去算超额收益，
/// 复用这同一条口径，而不是在 qb-cli 里重新写一遍"怎么从权益曲线倒推日收益率"——
/// 两处独立实现同一件事，是比"跨 crate 暴露一个纯函数"更容易悄悄分叉的风险。
pub fn daily_returns_of(curve: &[(NaiveDate, f64)], initial_cash: f64) -> Vec<f64> {
    let mut out = Vec::with_capacity(curve.len());
    let mut prev = initial_cash;
    for (_, eq) in curve {
        if prev > 0.0 {
            out.push((eq - prev) / prev);
        }
        prev = *eq;
    }
    out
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
    let total_notional: f64 = result
        .fills
        .iter()
        .map(|f| (f.shares * f.price).abs())
        .sum();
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
/// 开始一个回合，回到 0 份额时结算，`sell_proceeds - buy_cost > 0`（不含分红）记
/// 一次胜。
///
/// **M17.5（2026-08-19）：改为复用 [`trades::build_round_trips`] 作为回合配对的
/// 单一事实源**，废弃了自己另一份朴素的"买入份额-卖出份额"累计。M17 开发
/// `quantbrew trades` 时用真实数据（`momentum_10.toml`）做一致性对照，发现旧实现
/// 有个真实缺陷：它不知道送转事件，标的持仓期间发生送转后，份额累计永远无法再
/// 精确回到 0（送转凭空增加的份额从未被计入"买入"），导致那个标的**从送转那一刻
/// 起，此后再也不会被计入任何一个新回合**——不是"少算了几个边界情形"，是那个
/// 标的接下来数年的换仓活动整个从胜率统计里消失（实测：`momentum_10.toml` 真实
/// 回合数应为 113 个，旧实现只数出 81 个）。
///
/// 协调者已正式授权本次修复（M17.5）：改法是"架构正确的那个"——不是给旧实现
/// 打补丁去认识送转，而是让它不再维护自己的一套回合状态机，直接复用
/// `build_round_trips` 已经处理好送转/分红的配对结果。这是"不引入第二种口径"
/// 这条纪律的终极形态：不是"两处各自实现、写测试断言相等"，而是**只有一处实现**，
/// `Metrics.win_rate`（`quantbrew run`/`walkforward` 报告表）和 `quantbrew trades`
/// 的回合分析永远读同一个数字。
///
/// 授权披露：这个修复会改变既有配置的 `report.json` 里 `win_rate` 字段的数值
/// （任何持仓期间发生过送转的真实数据都会变）——这是协调者明确认定的"修正不是
/// 回归"，受影响的 demo 配置新旧对照见回报。
pub fn compute_win_rate(fills: &[Fill], corporate_events: &[CorporateEventRecord]) -> Option<f64> {
    // `trading_dates`/`latest_close` 只影响 `holding_days`/仍持仓回合的浮盈估算，
    // 跟胜率计算完全无关（`round_trip_win_rate` 只看已平仓回合的 `is_win`），传空
    // 值零成本——不需要为了算一个胜率而重新拼一份"完整交易日轴"。
    let rounds = trades::build_round_trips(
        fills,
        corporate_events,
        &[],
        &std::collections::BTreeMap::new(),
    );
    trades::round_trip_win_rate(&rounds)
}

/// 完整报告：策略 vs 基准。
///
/// `Deserialize`（SPEC-M17-增量.md 新增需求，此前只序列化不反序列化）：`quantbrew
/// trades <report.json>` 要把已经落盘的报告读回来做逐笔分析——纯粹追加一个 trait
/// 实现，不改变任何字段/序列化输出，`report.json` 的既有写出路径完全不变（零回归）。
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// report.json 都多出两个空数组字段。`#[serde(default)]`（SPEC-M17-增量.md
    /// 新增 `Deserialize` 时补上，此前只序列化、这个组合从没被读回来过，是真实
    /// 踩到的坑：没有 `default` 时，字段被 `skip_serializing_if` 省略掉的 JSON
    /// 反过来解析会直接报"missing field"——绝大多数既有 report.json 恰好都是这个
    /// "省略掉"的常态形状，`quantbrew trades <report.json>` 读第一份真实报告就炸了。
    /// 只补 `Deserialize` 侧的缺省值，不改变任何序列化输出，零回归）。
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub strategy_risk_events: Vec<RiskEvent>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub benchmark_risk_events: Vec<RiskEvent>,
    /// SPEC-M24-增量.md §3/§8："进报告 JSON 的 exit_events 数组"——跟 `risk_events`
    /// 同一个先例（`skip_serializing_if`/`default` 的理由完全相同：不配 `[exit]` 时
    /// report.json 逐字节不变，见上面 `strategy_risk_events` 的文档注释）。
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub strategy_exit_events: Vec<ExitEvent>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub benchmark_exit_events: Vec<ExitEvent>,
    /// SPEC-M26-增量.md §3："账务/报告显式标注'宇宙退出强制平仓'事件类型"——跟
    /// `exit_events` 同一个先例（`skip_serializing_if`/`default` 的理由完全相同：
    /// `exit_dates` 为空、即不在 `universe` 模式下有显式退出记录时，report.json
    /// 逐字节不变，见上面 `strategy_risk_events` 的文档注释）。
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub strategy_universe_exit_events: Vec<UniverseExitEvent>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub benchmark_universe_exit_events: Vec<UniverseExitEvent>,
    /// SPEC-M9-增量.md §2："进 report.json（`rebalance_attribution` 数组，空缺省时
    /// skip）"。契约字面只给了这一个字段名（不像 risk_events 那样区分 strategy_/
    /// benchmark_ 两侧）——裁量决定：只取 `[strategy]` 侧（`FactorCombo` 唯一有意义的
    /// 使用场景是当选股策略本身，本仓库现有全部 demo 配置的 `[benchmark]` 都不是
    /// `factor_combo`），不对称地也留一份 `benchmark_rebalance_attribution`，避免凭空
    /// 造一个契约没提过的字段；如果未来真的需要对基准侧也做归因，再按需补。空
    /// `Vec`（绝大多数策略/回测的常态）时 `skip_serializing_if` 保证不出现在 JSON 里，
    /// 零回归；`default` 同上，补 `Deserialize` 侧的缺省值。
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub rebalance_attribution: Vec<RebalanceAttribution>,
    /// SPEC-M23-增量.md §4/§6（协调者 2026-08-20 裁决："§4 保留，§6 措辞修正为交易
    /// 行为零回归——新增报告字段不改变成交/权益/指标数值，同 M20 加
    /// `rejections_by_reason` 的先例"）：每次再平衡的"目标权重合计 vs 实际成交后
    /// 市值权重合计"对照量。跟 `risk_events` 一样区分 strategy_/benchmark_ 两侧
    /// （不像 `rebalance_attribution` 那样只留策略侧——这项对照是引擎层通用概念，
    /// 对全部策略统一生效，不区分 sizing_kind/策略种类，基准侧同样有意义：
    /// `equal_weight_hold` 基准的唯一一次建仓也会产生一条记录）。`skip_serializing_if`
    /// 只在真的没有任何带正权重信号的再平衡时才生效（极短回测/纯观察型基准等边界
    /// 情形），绝大多数回测里这两个字段都会非空——这是有意的："对等权缺省同样填充"
    /// （SPEC §6），不做 `sizing_kind` 门控。
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub strategy_rebalance_weight_checks: Vec<RebalanceWeightCheck>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub benchmark_rebalance_weight_checks: Vec<RebalanceWeightCheck>,
}

pub fn build_report(strategy: &RunResult, benchmark: &RunResult) -> Report {
    let mut strategy_metrics = compute_metrics(strategy);
    // 相对基准的 alpha/beta（SPEC-M5.5-打磨.md §3）只在这里（两条 RunResult 都到手时）
    // 才能算，`compute_metrics` 本身拿不到基准数据，所以先算好再回填。基准自己的
    // alpha/beta 恒为 None（"相对自己"没有意义）。
    let (alpha, beta) = compute_alpha_beta(strategy, benchmark);
    strategy_metrics.alpha = alpha;
    strategy_metrics.beta = beta;

    Report {
        strategy_name: strategy.name.clone(),
        benchmark_name: benchmark.name.clone(),
        strategy_metrics,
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
        strategy_exit_events: strategy.exit_events.clone(),
        benchmark_exit_events: benchmark.exit_events.clone(),
        strategy_universe_exit_events: strategy.universe_exit_events.clone(),
        benchmark_universe_exit_events: benchmark.universe_exit_events.clone(),
        rebalance_attribution: strategy.attribution.clone(),
        strategy_rebalance_weight_checks: strategy.rebalance_weight_checks.clone(),
        benchmark_rebalance_weight_checks: benchmark.rebalance_weight_checks.clone(),
    }
}

/// SPEC-M9-增量.md §2：终端摘要口径——**各因子 `|加权z|` 占比的全期平均**。对每一次
/// "入选记录组"（同一个 `(date, symbol)` 下的全部因子归因，来自同一次再平衡的同一个
/// 入选标的），先算每个因子 `|weighted_contribution|` 占该组总和的比例（"这个因子在
/// 这一次选股决定里占了多少权重"），再对全部组求算术平均——不是简单对所有原始行取
/// 平均（那样量纲不统一、正负号会抵消，"贡献占比"这个概念要求先取绝对值、按组归一化，
/// 再跨组平均）。组内 `|weighted_contribution|` 全为 0（因子当天在截面上没有区分度）
/// 的组直接跳过，不计入平均（占比在这种组里没有定义）。
///
/// 返回值按因子名字母序排列（确定性；不是按占比排序，避免"因子权重相近时排序抖动"）。
pub fn factor_attribution_summary(attribution: &[RebalanceAttribution]) -> Vec<(String, f64)> {
    use std::collections::BTreeMap;

    // 按 (date, symbol) 分组，组内按 factor_name 排序保证确定性遍历。
    let mut groups: BTreeMap<(NaiveDate, Symbol), Vec<&RebalanceAttribution>> = BTreeMap::new();
    for a in attribution {
        groups
            .entry((a.date, a.symbol.clone()))
            .or_default()
            .push(a);
    }

    let mut sum_share: BTreeMap<String, f64> = BTreeMap::new();
    let mut counted_groups: BTreeMap<String, usize> = BTreeMap::new();
    for entries in groups.values() {
        let total: f64 = entries
            .iter()
            .map(|e| e.contribution.weighted_contribution.abs())
            .sum();
        if total <= 0.0 {
            continue;
        }
        for e in entries {
            let share = e.contribution.weighted_contribution.abs() / total;
            *sum_share.entry(e.factor_name.clone()).or_insert(0.0) += share;
            *counted_groups.entry(e.factor_name.clone()).or_insert(0) += 1;
        }
    }

    sum_share
        .into_iter()
        .map(|(name, sum)| {
            let n = counted_groups[&name] as f64;
            (name, sum / n)
        })
        .collect()
}

/// 终端对齐表格：策略 vs 基准两列。逐字节确定性输出（SPEC 红线：不配色时的既有
/// 契约，任何调用方——尤其非 TTY/`NO_COLOR` 场景——都必须拿到跟这个函数完全一样的
/// 字节）。
pub fn render_table(report: &Report) -> String {
    render_table_impl(report, false)
}

/// SPEC-M11-增量.md §1/§3：着色版本——盈亏正红负绿（A 股习惯，README 已注明）、
/// 表头加粗、超额结论行醒目化。是否调用这个函数 vs. 上面的 `render_table` 完全由
/// 调用方决定（TTY 探测 + `NO_COLOR` 判断是 qb-cli 的职责，见 `qb-cli/src/color.rs`）——
/// 本 crate 不做任何环境探测，只提供"给定要不要上色，产出对应字符串"这一个纯函数，
/// 保持"qb-report 不碰 IO/环境"这条既有边界（SPEC 原文，见模块文档）。
pub fn render_table_colored(report: &Report) -> String {
    render_table_impl(report, true)
}

/// 上色策略：非负（含 0）按 A 股"涨=红"处理，负数按"跌=绿"处理——跟金额/百分比的
/// 正负号本身绑定，不依赖任何格式化后的字符串再解析一遍（`value` 直接来自
/// `Metrics` 的原始 `f64`/`Option<f64>` 字段；`text` 只是已经排好版的展示字符串，
/// 颜色包裹在排版**之后**做，不影响 `{:>col_w$}` 的宽度计算——ANSI 转义序列本身
/// 不是"可见字符"，但如果在 pad 之前就包上转义码，`.chars().count()`/宽度计算会把
/// 转义字节也算进去，导致对齐错位；这里"先排版、后上色"的顺序是刻意的）。
fn paint_sign(value: f64, text: &str) -> String {
    let style = if value >= 0.0 { red() } else { green() };
    colorize(style, text)
}

fn red() -> anstyle::Style {
    anstyle::Style::new().fg_color(Some(anstyle::AnsiColor::Red.into()))
}

fn green() -> anstyle::Style {
    anstyle::Style::new().fg_color(Some(anstyle::AnsiColor::Green.into()))
}

fn bold() -> anstyle::Style {
    anstyle::Style::new().effects(anstyle::Effects::BOLD)
}

fn bold_sign(value: f64) -> anstyle::Style {
    let base = if value >= 0.0 { red() } else { green() };
    base.effects(anstyle::Effects::BOLD)
}

fn colorize(style: anstyle::Style, text: &str) -> String {
    format!("{style}{text}{style:#}")
}

/// 每一行"要不要上色、按哪个原始值的符号上色"的单一事实源——只有这里列出的行才会
/// 在 `render_table_colored` 里被着色，别处（计数类、无正负意义的行）保持原样。
/// `None` = 这一侧不上色（比如 Alpha 行的基准列恒为字面量 "N/A"，不是数字，着色
/// 没有意义）。
fn color_spec_for(label: &str, report: &Report) -> (Option<f64>, Option<f64>) {
    match label {
        "总收益率" => (
            Some(report.strategy_metrics.total_return),
            Some(report.benchmark_metrics.total_return),
        ),
        "年化收益率" => (
            Some(report.strategy_metrics.annualized_return),
            Some(report.benchmark_metrics.annualized_return),
        ),
        "Alpha(年化)" => (report.strategy_metrics.alpha, None),
        _ => (None, None),
    }
}

fn render_table_impl(report: &Report, color: bool) -> String {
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
            // SPEC-M5.5-打磨.md §3：Sortino（下行波动，rf=0），跟 Sharpe 挨着放。
            "Sortino",
            fmt_opt(report.strategy_metrics.sortino),
            fmt_opt(report.benchmark_metrics.sortino),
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
            // SPEC-M5.5-打磨.md §3：相对基准的 alpha/beta，只有 strategy 侧有意义
            // （基准相对自己求 alpha/beta 没有意义，恒为 N/A）。
            "Alpha(年化)",
            fmt_opt_pct(report.strategy_metrics.alpha),
            "N/A".to_string(),
        ),
        (
            "Beta",
            fmt_opt(report.strategy_metrics.beta),
            "N/A".to_string(),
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
            fmt_money(
                report
                    .strategy_corporate_events
                    .iter()
                    .map(|d| d.cash)
                    .sum(),
            ),
            fmt_money(
                report
                    .benchmark_corporate_events
                    .iter()
                    .map(|d| d.cash)
                    .sum(),
            ),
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

    // SPEC-M24-增量.md §3/§8：同一个裁量决定（超出 SPEC 字面要求）——只有至少一侧真的
    // 发生过止损/止盈插槽干预时才加这一行，不配 `[exit]` 时终端输出逐字节不变。
    if !report.strategy_exit_events.is_empty() || !report.benchmark_exit_events.is_empty() {
        rows.push((
            "止损/止盈干预次数",
            report.strategy_exit_events.len().to_string(),
            report.benchmark_exit_events.len().to_string(),
        ));
    }

    // SPEC-M26-增量.md §3：同一个裁量决定——只有至少一侧真的发生过宇宙退出强制清算
    // （或拦截重入）时才加这一行，`exit_dates` 为空时终端输出逐字节不变。
    if !report.strategy_universe_exit_events.is_empty()
        || !report.benchmark_universe_exit_events.is_empty()
    {
        rows.push((
            "宇宙退出强制平仓次数",
            report.strategy_universe_exit_events.len().to_string(),
            report.benchmark_universe_exit_events.len().to_string(),
        ));
    }

    let label_w = 18usize;
    let col_w = [&report.strategy_name, &report.benchmark_name]
        .iter()
        .map(|s| s.chars().count())
        .chain(
            rows.iter()
                .flat_map(|(_, s, b)| [s.chars().count(), b.chars().count()]),
        )
        .max()
        .unwrap_or(10)
        .max(10)
        + 2;

    let header_line = format!(
        "{:<label_w$}{:>col_w$}{:>col_w$}\n",
        "指标", report.strategy_name, report.benchmark_name
    );
    out.push_str(&if color {
        colorize(bold(), &header_line)
    } else {
        header_line
    });
    out.push_str(&"-".repeat(label_w + col_w + col_w));
    out.push('\n');
    for (label, s, b) in rows {
        // 先排版（padding 基于纯文本长度），再决定要不要给已经排好版的整格上色——
        // 顺序反过来会让 ANSI 转义字节被 `{:>col_w$}` 当成"可见字符"参与宽度计算，
        // 破坏对齐（见 `paint_sign` 文档注释）。
        let s_cell = format!("{s:>col_w$}");
        let b_cell = format!("{b:>col_w$}");
        let (s_cell, b_cell) = if color {
            let (sc, bc) = color_spec_for(label, report);
            (
                sc.map(|v| paint_sign(v, &s_cell)).unwrap_or(s_cell),
                bc.map(|v| paint_sign(v, &b_cell)).unwrap_or(b_cell),
            )
        } else {
            (s_cell, b_cell)
        };
        out.push_str(&format!("{label:<label_w$}{s_cell}{b_cell}\n"));
    }

    // SPEC-M5.5-打磨.md §3："终端报告尾部追加一行结论提示：策略相对基准的年化超额"。
    // 裁量决定（超出 SPEC 字面要求，SPEC 本身允许"做不到跨命令提示就只做超额收益行"）：
    // 只实现超额收益这一行，不实现"该参数是否经过 walkforward 样本外验证"的提示——
    // 后者需要在 `quantbrew run` 里反查一个可能存在的策略库目录、按参数指纹匹配
    // `index.jsonl`/walk-forward 报告里的记录，这是跨命令的状态关联，`run` 命令本身
    // 现在完全不知道"策略库目录在哪"（`--library` 只在写入时才知道，`--out`/无参数
    // 时压根不涉及策略库），要做到这一点需要新增命令行参数、读取并解析另一个文件、
    // 处理"找不到匹配记录"等一系列新分支——超出"不引入复杂状态"这条限速带，所以只做
    // 前半句，如 SPEC 原文允许的那样。
    let excess_return =
        report.strategy_metrics.annualized_return - report.benchmark_metrics.annualized_return;
    let conclusion_line = format!(
        "\n结论：{} 相对 {} 的年化超额收益为 {}\n",
        report.strategy_name,
        report.benchmark_name,
        fmt_pct_signed(excess_return)
    );
    // SPEC-M11-增量.md §3："超额结论行醒目化"：加粗 + 按符号上色（这一行本来就是
    // `render_table` 尾部唯一的"一句话结论"，粗体让它在滚动输出里更容易被一眼找到）。
    out.push_str(&if color {
        colorize(bold_sign(excess_return), &conclusion_line)
    } else {
        conclusion_line
    });

    // SPEC-M9-增量.md §2："终端不打印全量，只在报告尾部加一行摘要"。只有真的产出过
    // 归因记录（`FactorCombo`）时才加这一行——`rebalance_attribution` 为空时（绝大多数
    // 策略）完全不触碰这段逻辑，零回归。
    if !report.rebalance_attribution.is_empty() {
        let summary = factor_attribution_summary(&report.rebalance_attribution);
        let parts: Vec<String> = summary
            .iter()
            .map(|(name, share)| format!("{name}={:.1}%", share * 100.0))
            .collect();
        out.push_str(&format!(
            "因子贡献占比（各因子 |加权z| 占比的全期平均，口径见 README）：{}\n",
            parts.join("，")
        ));
    }

    out
}

fn fmt_pct_signed(x: f64) -> String {
    format!("{:+.2}%", x * 100.0)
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
    use std::collections::BTreeMap;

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
            ..Default::default()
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
            ..Default::default()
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
            ..Default::default()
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
            ..Default::default()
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
            ..Default::default()
        };
        let m = compute_metrics(&result);
        assert!(
            (m.avg_holdings - 2.0).abs() < 1e-9,
            "(1+2+3)/3 = 2.0，got {}",
            m.avg_holdings
        );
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
            ..Default::default()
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
            ..Default::default()
        };
        let m = compute_metrics(&result);
        assert_eq!(m.turnover, None, "天数=0 应该走除零防护返回 None");
        assert_eq!(m.avg_holdings, 0.0);
    }

    #[test]
    fn halt_rejections_counts_by_reason_kind_not_by_reason_string() {
        // M7.5 架构巡检：`halt_rejections` 改成看 `reason_kind == RejectReason::Halt`，
        // 不再靠 `reason` 字符串里有没有"停牌"二字。这里刻意构造两条"文本和分类对不上"
        // 的记录来证明这一点：一条文本提到"停牌"但分类是 PriceLimit（不该被计入）；
        // 一条文本完全没提"停牌"但分类确实是 Halt（应该被计入）。如果统计逻辑还在
        // 靠字符串匹配，这个测试就会失败——这是区分"真的换了实现"和"只是加了个没人用
        // 的字段"的关键测试。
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
                    // 文本里没有"停牌"字样，但结构化分类确实是 Halt——应该被计入。
                    reason: "AAA 当日无行情（无数据），无法撮合".to_string(),
                    reason_kind: RejectReason::Halt,
                    date: d(1),
                },
                Rejection {
                    order: qb_core::Order {
                        symbol: Symbol::from("BBB"),
                        side: qb_core::Side::Buy,
                        shares: 100.0,
                        signal_date: d(1),
                    },
                    // 文本里提到"停牌"，但结构化分类是 PriceLimit——不应该被计入
                    // （旧版靠字符串匹配的实现会在这里数错）。
                    reason: "涨停拒单（当日非停牌，纯粹是文本里塞了这两个字用来测试）".to_string(),
                    reason_kind: RejectReason::PriceLimit,
                    date: d(1),
                },
                Rejection {
                    order: qb_core::Order {
                        symbol: Symbol::from("CCC"),
                        side: qb_core::Side::Sell,
                        shares: 100.0,
                        signal_date: d(1),
                    },
                    reason: "T+1 可卖检查未通过".to_string(),
                    reason_kind: RejectReason::InsufficientSellable,
                    date: d(1),
                },
            ],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash: 100.0,
            ..Default::default()
        };
        let m = compute_metrics(&result);
        assert_eq!(
            m.halt_rejections, 1,
            "只有 reason_kind == Halt 的那一条才算停牌拒单"
        );
        // M16 技术打磨专项：halt_rejections 必须与 rejections_by_reason[Halt] 恒等——
        // 两者现在共享同一次计算,这条断言锁死"向后兼容"的承诺（不是两套独立逻辑碰巧
        // 数出同一个数）。
        assert_eq!(
            m.halt_rejections,
            m.rejections_by_reason[&RejectReason::Halt],
            "halt_rejections 必须与 rejections_by_reason 里 Halt 类的值一致"
        );
        assert_eq!(m.rejections_by_reason[&RejectReason::PriceLimit], 1);
        assert_eq!(
            m.rejections_by_reason[&RejectReason::InsufficientSellable],
            1
        );
        // 其余没在这个场景里出现过的分类，也必须是"存在但为 0"，而不是缺席这个 key
        // （全枚举分类：见 rejections_by_reason 字段文档注释）。
        assert_eq!(m.rejections_by_reason[&RejectReason::NoPosition], 0);
        assert_eq!(m.rejections_by_reason[&RejectReason::NonPositiveShares], 0);
        assert_eq!(m.rejections_by_reason[&RejectReason::BelowOneLot], 0);
        assert_eq!(m.rejections_by_reason[&RejectReason::InsufficientCash], 0);
        assert_eq!(
            m.rejections_by_reason.len(),
            7,
            "rejections_by_reason 必须穷举全部 7 个 RejectReason 变体,不能是稀疏 map"
        );
    }

    /// M16 技术打磨专项：验证 `rejections_by_reason` 真的能序列化成 JSON——
    /// `BTreeMap<RejectReason, usize>` 能不能被 serde_json 接受是运行时行为
    /// （fieldless enum 当 map key 时 serde 走 `serialize_unit_variant`，serde_json
    /// 的 `MapKeySerializer` 把它转成字符串 key），不是编译期就能保证的事，光靠
    /// 前一个测试里对内存中 map 的断言测不出序列化失败。
    #[test]
    fn rejections_by_reason_serializes_to_json_object_keyed_by_variant_name() {
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: vec![(d(1), 100.0)],
            fills: vec![],
            rejections: vec![Rejection {
                order: qb_core::Order {
                    symbol: Symbol::from("AAA"),
                    side: qb_core::Side::Buy,
                    shares: 50.0,
                    signal_date: d(1),
                },
                reason: "买入数量不足一手".to_string(),
                reason_kind: RejectReason::BelowOneLot,
                date: d(1),
            }],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash: 100.0,
            ..Default::default()
        };
        let m = compute_metrics(&result);
        let json = serde_json::to_string(&m.rejections_by_reason).expect(
            "BTreeMap<RejectReason, usize> 必须能序列化成 JSON——这是本字段能进 report.json 的前提",
        );
        assert!(
            json.contains("\"BelowOneLot\":1"),
            "变体名应作为 JSON key，计数应准确：{json}"
        );
        assert!(
            json.contains("\"Halt\":0"),
            "未触发的分类也应该以 0 出现在 JSON 里（全枚举分类）：{json}"
        );

        // 完整 Metrics 序列化也要能带上这个字段（不只是子结构能序列化）。
        let full_json = serde_json::to_string(&m).unwrap();
        assert!(full_json.contains("rejections_by_reason"));
    }

    /// M16 技术打磨专项：老版本 report.json（没有 rejections_by_reason 字段）必须
    /// 依然能反序列化——`#[serde(default)]` 防止新增必填字段炸掉既有报告文件
    /// （`crates/qb-cli/src/trades.rs` 会读旧 report.json，这不是防御性摆设）。
    #[test]
    fn metrics_without_rejections_by_reason_field_deserializes_with_empty_default() {
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: vec![(d(1), 100.0)],
            initial_cash: 100.0,
            ..Default::default()
        };
        let m = compute_metrics(&result);
        let mut json = serde_json::to_value(&m).unwrap();
        json.as_object_mut().unwrap().remove("rejections_by_reason");
        let round_tripped: Metrics = serde_json::from_value(json)
            .expect("缺 rejections_by_reason 字段的老 report.json 也应该能反序列化");
        assert!(round_tripped.rejections_by_reason.is_empty());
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
            ..Default::default()
        }
    }

    // --- SPEC-M5-增量.md §3：risk_events 报告接线 + 零回归（不配 [risk] 时字段不出现）---

    #[test]
    fn report_json_omits_risk_events_fields_when_both_empty() {
        let report = build_report(
            &minimal_result("strategy", vec![]),
            &minimal_result("benchmark", vec![]),
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            !json.contains("risk_events"),
            "不配 [risk] 时 risk_events 字段不应出现在 JSON 里（零回归红线）: {json}"
        );
    }

    /// SPEC-M17-增量.md：`quantbrew trades <report.json>` 第一次读真实报告就踩到的
    /// 坑——`skip_serializing_if` 省略掉的字段，`Deserialize` 若没有配套
    /// `#[serde(default)]`，反序列化会直接报 "missing field"。这条测试锁死
    /// "省略了可选字段的 report.json 依然能被读回来"这件事，不依赖 `quantbrew trades`
    /// 命令本身，直接在 `Report` 类型层面验证（Serialize 后 Deserialize 应该
    /// 逐字段还原，不因为省略了空数组字段就失败）。
    #[test]
    fn report_with_omitted_optional_fields_round_trips_through_json() {
        let report = build_report(
            &minimal_result("strategy", vec![]),
            &minimal_result("benchmark", vec![]),
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("risk_events") && !json.contains("rebalance_attribution"));
        let round_tripped: Report = serde_json::from_str(&json)
            .expect("省略了可选字段的 report.json 也应该能被 Deserialize 读回来");
        assert!(round_tripped.strategy_risk_events.is_empty());
        assert!(round_tripped.benchmark_risk_events.is_empty());
        assert!(round_tripped.rebalance_attribution.is_empty());
        assert_eq!(round_tripped.strategy_name, report.strategy_name);
    }

    #[test]
    fn report_json_includes_risk_events_when_present() {
        let ev = qb_core::RiskEvent {
            date: d(1),
            kind: qb_core::RiskEventKind::DrawdownBreaker,
            detail: "test".to_string(),
        };
        let report = build_report(
            &minimal_result("strategy", vec![ev]),
            &minimal_result("benchmark", vec![]),
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("strategy_risk_events"));
        assert!(json.contains("drawdown_breaker"));
        assert!(
            !json.contains("benchmark_risk_events"),
            "基准侧仍为空，字段应被跳过"
        );
    }

    #[test]
    fn render_table_omits_risk_row_when_no_risk_events() {
        let report = build_report(
            &minimal_result("strategy", vec![]),
            &minimal_result("benchmark", vec![]),
        );
        let table = render_table(&report);
        assert!(
            !table.contains("风控干预次数"),
            "不配 [risk] 时终端表格不应多出这一行（零回归）"
        );
    }

    #[test]
    fn render_table_includes_risk_row_when_risk_events_present() {
        let ev = qb_core::RiskEvent {
            date: d(1),
            kind: qb_core::RiskEventKind::ConcentrationClamp,
            detail: "test".to_string(),
        };
        let report = build_report(
            &minimal_result("strategy", vec![ev.clone(), ev]),
            &minimal_result("benchmark", vec![]),
        );
        let table = render_table(&report);
        assert!(table.contains("风控干预次数"));
        let row = table.lines().find(|l| l.contains("风控干预次数")).unwrap();
        assert!(row.contains('2'), "策略侧应显示 2 次干预: {row}");
    }

    // --- SPEC-M9-增量.md §2：rebalance_attribution 报告接线 + 摘要口径 ---

    fn attribution_row(
        date: NaiveDate,
        symbol: &str,
        factor_name: &str,
        z_score: f64,
        weight: f64,
    ) -> qb_core::RebalanceAttribution {
        qb_core::RebalanceAttribution {
            date,
            symbol: Symbol::from(symbol),
            factor_name: factor_name.to_string(),
            contribution: qb_core::FactorContribution {
                weighted_contribution: weight * z_score,
                z_score,
            },
        }
    }

    #[test]
    fn report_json_omits_rebalance_attribution_when_empty() {
        let report = build_report(
            &minimal_result("strategy", vec![]),
            &minimal_result("benchmark", vec![]),
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            !json.contains("rebalance_attribution"),
            "没有归因数据时（绝大多数策略）不应出现在 JSON 里（零回归红线）: {json}"
        );
    }

    #[test]
    fn report_json_includes_rebalance_attribution_when_present() {
        let attribution = vec![attribution_row(d(1), "AAA", "momentum", 0.5, 0.6)];
        let strategy = RunResult {
            attribution,
            ..minimal_result("strategy", vec![])
        };
        let report = build_report(&strategy, &minimal_result("benchmark", vec![]));
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("rebalance_attribution"));
        assert!(json.contains("momentum"));
    }

    #[test]
    fn factor_attribution_summary_matches_hand_calculation() {
        // 两次再平衡，各一个入选标的：
        // 第一组：momentum 加权贡献 0.6*0.5=0.3，reversal 加权贡献 0.4*(-0.5)=-0.2 ->
        //   |0.3|+|0.2|=0.5 -> momentum 占 60%，reversal 占 40%。
        // 第二组：momentum 加权贡献 0.6*(-0.2)=-0.12，reversal 加权贡献 0.4*0.8=0.32 ->
        //   |0.12|+|0.32|=0.44 -> momentum 占 12/44≈27.27%，reversal 占 32/44≈72.73%。
        // 全期平均：momentum=(60%+27.27%)/2≈43.64%，reversal=(40%+72.73%)/2≈56.36%。
        let attribution = vec![
            attribution_row(d(1), "AAA", "momentum", 0.5, 0.6),
            attribution_row(d(1), "AAA", "reversal", -0.5, 0.4),
            attribution_row(d(2), "BBB", "momentum", -0.2, 0.6),
            attribution_row(d(2), "BBB", "reversal", 0.8, 0.4),
        ];
        let summary: BTreeMap<String, f64> = factor_attribution_summary(&attribution)
            .into_iter()
            .collect();
        assert!(
            (summary["momentum"] - 0.436_363_636).abs() < 1e-6,
            "momentum 全期平均占比手算应约 43.64%: {summary:?}"
        );
        assert!(
            (summary["reversal"] - 0.563_636_364).abs() < 1e-6,
            "reversal 全期平均占比手算应约 56.36%: {summary:?}"
        );
    }

    #[test]
    fn factor_attribution_summary_skips_groups_where_all_contributions_are_zero() {
        // 某次再平衡里所有因子的加权贡献恰好都是 0（截面上完全没有区分度）：这一组不
        // 应该拉低/干扰其它组的平均——直接跳过，不计入分母。
        let attribution = vec![
            attribution_row(d(1), "AAA", "momentum", 0.5, 0.6),
            attribution_row(d(1), "AAA", "reversal", -0.5, 0.4),
            attribution_row(d(2), "BBB", "momentum", 0.0, 0.6),
            attribution_row(d(2), "BBB", "reversal", 0.0, 0.4),
        ];
        let summary: BTreeMap<String, f64> = factor_attribution_summary(&attribution)
            .into_iter()
            .collect();
        // 只有第一组是有效的：momentum=60%, reversal=40%（第二组全 0 被跳过，不平均进来）。
        assert!((summary["momentum"] - 0.6).abs() < 1e-9, "{summary:?}");
        assert!((summary["reversal"] - 0.4).abs() < 1e-9, "{summary:?}");
    }

    #[test]
    fn render_table_omits_attribution_line_when_no_attribution() {
        let report = build_report(
            &minimal_result("strategy", vec![]),
            &minimal_result("benchmark", vec![]),
        );
        let table = render_table(&report);
        assert!(
            !table.contains("因子贡献占比"),
            "没有归因数据时不应多出这一行（零回归）"
        );
    }

    #[test]
    fn render_table_includes_attribution_line_when_present() {
        let attribution = vec![
            attribution_row(d(1), "AAA", "momentum", 0.5, 0.6),
            attribution_row(d(1), "AAA", "reversal", -0.5, 0.4),
        ];
        let strategy = RunResult {
            attribution,
            ..minimal_result("strategy", vec![])
        };
        let report = build_report(&strategy, &minimal_result("benchmark", vec![]));
        let table = render_table(&report);
        assert!(table.contains("因子贡献占比"));
        assert!(table.contains("momentum=60.0%"), "{table}");
        assert!(table.contains("reversal=40.0%"), "{table}");
    }

    // --- SPEC-M5.5-打磨.md §3：Sortino / alpha·beta / 月度收益表 ---

    fn curve_from_returns(returns: &[f64], initial_cash: f64) -> Vec<(NaiveDate, f64)> {
        let mut nav = initial_cash;
        returns
            .iter()
            .enumerate()
            .map(|(i, r)| {
                nav *= 1.0 + r;
                (d(i as u32 + 1), nav)
            })
            .collect()
    }

    fn result_with_returns(name: &str, returns: &[f64], initial_cash: f64) -> RunResult {
        RunResult {
            name: name.to_string(),
            equity_curve: curve_from_returns(returns, initial_cash),
            fills: vec![],
            rejections: vec![],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash,
            ..Default::default()
        }
    }

    #[test]
    fn sortino_matches_formula_computed_independently_in_test() {
        // 日收益率 [0.02, -0.01, 0.01, -0.03]：均值=-0.0025；下行样本={-0.01,-0.03}，
        // downside_var(ddof=1) = (0.01²+0.03²)/(4-1) = 0.001/3；downside_dev=sqrt(此值)；
        // sortino = (mean/downside_dev) × sqrt(252)。在测试里独立算一遍公式比对，不是
        // 抄一个凭空敲出来的小数。
        let returns = [0.02_f64, -0.01, 0.01, -0.03];
        let result = result_with_returns("t", &returns, 100.0);
        let m = compute_metrics(&result);

        let mean = returns.iter().sum::<f64>() / returns.len() as f64;
        let downside_var: f64 = returns
            .iter()
            .filter(|r| **r < 0.0)
            .map(|r| r * r)
            .sum::<f64>()
            / (returns.len() as f64 - 1.0);
        let expected = (mean / downside_var.sqrt()) * (252.0_f64).sqrt();

        let got = m.sortino.expect("有下行日，应该有值");
        assert!((got - expected).abs() < 1e-9, "got {got}, want {expected}");
    }

    #[test]
    fn sortino_is_none_when_no_downside_days() {
        // 全部是非负收益，没有下行日 -> downside_var=0 -> None（同 Sharpe 的除零防护）。
        let returns = [0.01_f64, 0.02, 0.0, 0.03];
        let result = result_with_returns("t", &returns, 100.0);
        let m = compute_metrics(&result);
        assert_eq!(m.sortino, None);
    }

    #[test]
    fn alpha_beta_recovers_exact_linear_relationship() {
        // 策略日收益率是基准日收益率的精确线性函数：r_s = 2×r_b + 0.001。
        // OLS 应该精确恢复 beta=2.0，alpha_daily=0.001（年化=0.001×252=0.252）。
        let benchmark_returns = [0.01_f64, -0.01, 0.02, -0.02, 0.015, -0.005];
        let strategy_returns: Vec<f64> =
            benchmark_returns.iter().map(|r| 2.0 * r + 0.001).collect();

        let strategy = result_with_returns("strategy", &strategy_returns, 100.0);
        let benchmark = result_with_returns("benchmark", &benchmark_returns, 100.0);
        let report = build_report(&strategy, &benchmark);

        let beta = report.strategy_metrics.beta.expect("方差非零应该有值");
        let alpha = report.strategy_metrics.alpha.expect("方差非零应该有值");
        assert!((beta - 2.0).abs() < 1e-9, "beta got {beta}, want 2.0");
        assert!(
            (alpha - 0.001 * 252.0).abs() < 1e-9,
            "alpha got {alpha}, want {}",
            0.001 * 252.0
        );

        // 基准自己没有"相对自己"的 alpha/beta。
        assert_eq!(report.benchmark_metrics.alpha, None);
        assert_eq!(report.benchmark_metrics.beta, None);
    }

    #[test]
    fn alpha_beta_none_when_return_series_length_mismatch() {
        // 策略/基准的权益曲线长度不一致（日期轴没对齐，比如 walk-forward 窗口化场景）
        // ——"基准列不适用"，应该是 None，不是 panic 或算出误导性的数字。
        let strategy = result_with_returns("strategy", &[0.01, 0.02, -0.01], 100.0);
        let benchmark = result_with_returns("benchmark", &[0.01, 0.02], 100.0);
        let report = build_report(&strategy, &benchmark);
        assert_eq!(report.strategy_metrics.alpha, None);
        assert_eq!(report.strategy_metrics.beta, None);
    }

    #[test]
    fn alpha_beta_none_when_benchmark_variance_is_zero() {
        // 基准日收益率恒为 0（比如从不交易的纯现金基准）——方差为 0，回归无意义。
        let strategy = result_with_returns("strategy", &[0.01, 0.02, -0.01, 0.005], 100.0);
        let benchmark = result_with_returns("benchmark", &[0.0, 0.0, 0.0, 0.0], 100.0);
        let report = build_report(&strategy, &benchmark);
        assert_eq!(report.strategy_metrics.alpha, None);
        assert_eq!(report.strategy_metrics.beta, None);
    }

    #[test]
    fn monthly_returns_groups_by_calendar_month_and_chains_from_previous_month_end() {
        // Jan: initial_cash=100 -> 2024-01-15 涨到 110（Jan 收益=10%）。
        // Feb: 2024-02-10 跌到 99（相对 Jan 末 110：-10%），2024-02-20 回到 105
        //   （相对 Jan 末 110：105/110-1，不是相对 Feb 第一天）。
        let curve = vec![
            (NaiveDate::from_ymd_opt(2024, 1, 15).unwrap(), 110.0),
            (NaiveDate::from_ymd_opt(2024, 2, 10).unwrap(), 99.0),
            (NaiveDate::from_ymd_opt(2024, 2, 20).unwrap(), 105.0),
        ];
        let result = RunResult {
            name: "t".to_string(),
            equity_curve: curve,
            fills: vec![],
            rejections: vec![],
            corporate_events: vec![],
            risk_events: vec![],
            holdings_curve: vec![],
            initial_cash: 100.0,
            ..Default::default()
        };
        let m = compute_metrics(&result);
        assert_eq!(m.monthly_returns.len(), 2);
        assert_eq!(m.monthly_returns[0].year, 2024);
        assert_eq!(m.monthly_returns[0].month, 1);
        assert!((m.monthly_returns[0].return_pct - 0.10).abs() < 1e-9);
        assert_eq!(m.monthly_returns[1].month, 2);
        let expected_feb = 105.0 / 110.0 - 1.0;
        assert!((m.monthly_returns[1].return_pct - expected_feb).abs() < 1e-9);
    }

    #[test]
    fn render_table_includes_sortino_alpha_beta_rows_and_conclusion_line() {
        let strategy = result_with_returns("strategy(x)", &[0.02, 0.01, -0.01, 0.03], 100.0);
        let benchmark = result_with_returns("benchmark(y)", &[0.01, 0.005, -0.005, 0.01], 100.0);
        let report = build_report(&strategy, &benchmark);
        let table = render_table(&report);
        assert!(table.contains("Sortino"));
        assert!(table.contains("Alpha"));
        assert!(table.contains("Beta"));
        assert!(table.contains("结论"), "应该有结论提示行: {table}");
        assert!(
            table.contains("年化超额收益"),
            "结论行应该提到年化超额收益: {table}"
        );
    }

    // SPEC-M11-增量.md §1/§5：着色是纯函数式的加法特性——`render_table`（不着色）必须
    // 跟着色重构之前逐字节相同（下面这条测试就是"重构没有动既有输出"的证据），
    // `render_table_colored` 只在专门调用时才会产出 ANSI 转义序列。

    #[test]
    fn render_table_colored_contains_ansi_escape_but_render_table_does_not() {
        let strategy = result_with_returns("strategy(x)", &[0.02, 0.01, -0.01, 0.03], 100.0);
        let benchmark = result_with_returns("benchmark(y)", &[0.01, 0.005, -0.005, 0.01], 100.0);
        let report = build_report(&strategy, &benchmark);

        let plain = render_table(&report);
        assert!(
            !plain.contains('\x1b'),
            "render_table 不应该产出任何 ANSI 转义序列: {plain:?}"
        );

        let colored = render_table_colored(&report);
        assert!(
            colored.contains('\x1b'),
            "render_table_colored 应该产出 ANSI 转义序列"
        );
    }

    #[test]
    fn render_table_colored_matches_render_table_after_stripping_ansi_codes() {
        // 上色只是"包一层转义序列"，不应该改变任何可见字符/排版宽度——把 ANSI 转义码
        // 剥掉之后，着色版本必须跟不着色版本逐字节相同。这是"先排版、后上色"这条
        // 实现纪律（见 paint_sign 文档注释）的黑盒验证：如果谁不小心在 pad 之前上色，
        // 这条测试会因为宽度错位而失败。
        fn strip_ansi(s: &str) -> String {
            let mut out = String::with_capacity(s.len());
            let mut chars = s.chars();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    // 跳过 CSI 序列直到遇到结尾字母（这里只会是 anstyle 产出的
                    // `\x1b[...m`，用最简单的"跳到 'm'"就够了，不需要一个完整的
                    // ANSI 解析器）。
                    for c2 in chars.by_ref() {
                        if c2 == 'm' {
                            break;
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }

        let strategy = result_with_returns("strategy(x)", &[0.02, 0.01, -0.01, 0.03], 100.0);
        let benchmark = result_with_returns("benchmark(y)", &[0.01, 0.005, -0.005, 0.01], 100.0);
        let report = build_report(&strategy, &benchmark);

        let plain = render_table(&report);
        let colored = render_table_colored(&report);
        assert_eq!(strip_ansi(&colored), plain);
    }

    #[test]
    fn negative_total_return_is_colored_differently_from_positive() {
        // 不直接断言"红"还是"绿"具体是哪个 ANSI 码（那是把测试绑死在 anstyle 的内部
        // 渲染细节上），只断言：正收益策略和负收益策略在"总收益率"这一格上产出的
        // 转义序列不同——这才是"正负着色"这条需求真正要锁住的行为。
        let winning = result_with_returns("winner", &[0.05, 0.05], 100.0);
        let losing = result_with_returns("loser", &[-0.05, -0.05], 100.0);
        let benchmark = result_with_returns("bench", &[0.0, 0.0], 100.0);

        let report_win = build_report(&winning, &benchmark);
        let report_lose = build_report(&losing, &benchmark);

        let table_win = render_table_colored(&report_win);
        let table_lose = render_table_colored(&report_lose);

        let line_win = table_win.lines().find(|l| l.contains("总收益率")).unwrap();
        let line_lose = table_lose.lines().find(|l| l.contains("总收益率")).unwrap();
        assert_ne!(
            line_win, line_lose,
            "正收益和负收益的总收益率行应该用不同的着色"
        );
    }
}
