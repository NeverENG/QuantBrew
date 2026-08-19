//! 对账（SPEC-M6-增量.md §2："对账规则（step 的核心逻辑）"）：重跑后引擎在台账已有
//! 日期段的状态必须与台账逐日一致（数据指纹相同前提下）；不一致 = 数据被修改过，
//! 显式报错并列出**首个**分歧日——"静默漂移是模拟盘的头号敌人"。
//!
//! 字段选择（裁量决定，见回报里的裁量决定清单）：逐日比较 `equity`/`cash`/
//! `fills_today`/`corporate_events_today`/`risk_events_today`/`data_fingerprint`，
//! **不**逐日比较 `positions`（详见 `positions` 字段为什么不参与常规对账的说明）；
//! `planned_orders` 用"昨日计划是否如期成交/被拒"这条**弱于字段相等**的检查
//! （SPEC §0 步骤 3 原文点名的检查："昨日计划订单是否如期成交"），只有台账里
//! 记录为"当天恰好是 as_of"的那一条（重跑同样在这天截止）才用字段相等去比
//! `planned_orders` 本身。
//!
//! 为什么 `positions` 不逐日比较：一次 `step` 只做一次重跑（到 `as_of` 为止），只有
//! `as_of` 当天是这次重跑的"期末"，能拿到精确的 `final_portfolio`；更早的历史日期
//! 没有对应的期末快照（除非再多跑 N 次全量重跑，那是 `--rebase` 才会做的、更贵的操作，
//! 见 `paper/mod.rs` 的 `rebase_ledger`）。`equity`/`cash`/`fills_today` 已经把账户
//! 状态約束得很紧——`avg_cost` 是唯一不体现在 equity/cash 里的持仓明细，而它由确定性
//! 引擎代码从同一段 fills 历史算出来，如果 fills 历史逐日相同，`avg_cost` 不可能单独
//! 漂移；就算真的因为引擎 bug 漂移了，也会在后续某一天让 equity/cash 对不上，
//! 不会永远沉默。
//!
//! M19 D18 改进新增的 `LedgerEntry.provisional_symbols` 同样**不**参与这里的逐日比较，
//! 跟 `positions` 是同一条理由的延伸：这个字段是"当天数据完整性"的观测量，不是账务
//! 状态本身——数据迟到的标的一旦真正影响账务（equity/cash/fills_today 因为补数据后
//! 重跑结果不同而改变），既有的那几项比较早就会先报出分歧、指向 `--rebase`
//! （D18 真实事故走的正是这条路径：`provisional_symbols` 从非空变空发生在
//! equity 本身也变化的那一天，`equity` 字段的比较已经把它拦下来了）。如果某天
//! 补数据恰好不影响 equity/cash（比如那天该标的没有持仓），`provisional_symbols`
//! 单独变化不会被判定为分歧——这是刻意的：它不改变任何账务结论，只是"当时判断
//! 完整性的快照"变得不再是最新状态，跟"账本被改错了"是两件事，不需要用同一套
//! 严格性去拦截。

use std::collections::BTreeSet;

use chrono::NaiveDate;
use qb_core::{EPS, Order, Symbol};
use qb_data::MarketData;
use qb_report::RunResult;

use super::fingerprint::compute_fingerprint;
use super::ledger::LedgerEntry;

/// 在 `curve`（`(date, value)` 升序）里精确查找某一天的值。
fn lookup(curve: &[(NaiveDate, f64)], date: NaiveDate) -> Option<f64> {
    curve.iter().find(|(d, _)| *d == date).map(|(_, v)| *v)
}

/// `dates`（升序）里严格晚于 `after` 的最小日期——用来找"计划订单理应在哪天成交"。
fn next_date(dates: &[NaiveDate], after: NaiveDate) -> Option<NaiveDate> {
    dates.iter().copied().find(|d| *d > after)
}

/// 台账里记录的某个计划订单，在重跑结果里能否被"如期成交"或"被拒单"两者之一解释。
/// 允许 `fill.shares <= planned.shares + EPS`（不要求相等）：手数取整/现金不足缩量都
/// 会让实际成交股数 <= 原计划股数，这是正常撮合行为，不是漂移。
fn planned_order_is_accounted_for(
    planned: &Order,
    next: NaiveDate,
    signal_date: NaiveDate,
    result: &RunResult,
) -> bool {
    let matched_fill = result.fills.iter().any(|f| {
        f.date == next
            && f.symbol == planned.symbol
            && f.side == planned.side
            && f.shares <= planned.shares + EPS
    });
    if matched_fill {
        return true;
    }
    result.rejections.iter().any(|r| {
        r.date == next && r.order.symbol == planned.symbol && r.order.signal_date == signal_date
    })
}

/// 单个字段的分歧描述，用于拼错误信息。
pub struct Divergence {
    pub date: NaiveDate,
    pub field: String,
    pub ledger_value: String,
    pub recomputed_value: String,
    pub fingerprint_changed: bool,
}

/// 核对台账里已有的每一条记录（`existing`，应为日期升序）跟这次重跑结果是否一致。
/// `dates` 是本次重跑覆盖的完整交易日轴（升序），供 `next_date` 查找用。
/// 一旦发现分歧，立即返回——只报**首个**分歧日，不继续往后比。
///
/// 调用方前置条件：`existing` 里不应该有任何一条的 `date > as_of`（"--as-of 比台账还早"
/// 是用户输入错误，不是数据分歧，调用方——`paper/mod.rs::step_cmd`——在调用本函数之前
/// 就应该已经用专门的、不含"可能是引擎 bug"这类误导性建议的错误信息挡掉了）。
pub fn reconcile_existing(
    existing: &[LedgerEntry],
    dates: &[NaiveDate],
    as_of: NaiveDate,
    market_data: &MarketData,
    symbols: &BTreeSet<Symbol>,
    strategy_result: &RunResult,
) -> Result<(), Divergence> {
    for e in existing {
        let Some(equity) = lookup(&strategy_result.equity_curve, e.date) else {
            return Err(Divergence {
                date: e.date,
                field: "date".to_string(),
                ledger_value: format!("{}", e.date),
                recomputed_value: "重跑结果的权益曲线里找不到这一天（起点日期是否被改动过？）"
                    .to_string(),
                fingerprint_changed: false,
            });
        };
        // 跟 equity 同样对待：`cash_curve` 里找不到这一天本身就是"重跑结果跟台账日期
        // 对不上"的分歧，必须显式报错——不能 `unwrap_or(f64::NAN)`，因为
        // `NaN != e.cash` 的比较恒为 `false`（IEEE 754：NaN 参与的比较全部为
        // false），会让"找不到这一天的现金"被悄悄当成"现金一致"放过，这正是
        // "静默漂移"这条红线要防的那类 bug。
        let Some(cash) = lookup(&strategy_result.cash_curve, e.date) else {
            return Err(Divergence {
                date: e.date,
                field: "date(cash_curve)".to_string(),
                ledger_value: format!("{}", e.date),
                recomputed_value: "重跑结果的现金曲线里找不到这一天".to_string(),
                fingerprint_changed: false,
            });
        };
        let fp = compute_fingerprint(market_data, symbols, e.date);
        let fp_changed = fp != e.data_fingerprint;

        if (equity - e.equity).abs() > EPS {
            return Err(Divergence {
                date: e.date,
                field: "equity".to_string(),
                ledger_value: e.equity.to_string(),
                recomputed_value: equity.to_string(),
                fingerprint_changed: fp_changed,
            });
        }
        if (cash - e.cash).abs() > EPS {
            return Err(Divergence {
                date: e.date,
                field: "cash".to_string(),
                ledger_value: e.cash.to_string(),
                recomputed_value: cash.to_string(),
                fingerprint_changed: fp_changed,
            });
        }

        let fills_today: Vec<_> = strategy_result
            .fills
            .iter()
            .filter(|f| f.date == e.date)
            .cloned()
            .collect();
        if fills_today != e.fills_today {
            return Err(Divergence {
                date: e.date,
                field: "fills_today".to_string(),
                ledger_value: format!("{:?}", e.fills_today),
                recomputed_value: format!("{fills_today:?}"),
                fingerprint_changed: fp_changed,
            });
        }

        let corp_today: Vec<_> = strategy_result
            .corporate_events
            .iter()
            .filter(|c| c.date == e.date)
            .cloned()
            .collect();
        if corp_today != e.corporate_events_today {
            return Err(Divergence {
                date: e.date,
                field: "corporate_events_today".to_string(),
                ledger_value: format!("{:?}", e.corporate_events_today),
                recomputed_value: format!("{corp_today:?}"),
                fingerprint_changed: fp_changed,
            });
        }

        let risk_today: Vec<_> = strategy_result
            .risk_events
            .iter()
            .filter(|r| r.date == e.date)
            .cloned()
            .collect();
        if risk_today != e.risk_events_today {
            return Err(Divergence {
                date: e.date,
                field: "risk_events_today".to_string(),
                ledger_value: format!("{:?}", e.risk_events_today),
                recomputed_value: format!("{risk_today:?}"),
                fingerprint_changed: fp_changed,
            });
        }

        if fp_changed {
            return Err(Divergence {
                date: e.date,
                field: "data_fingerprint".to_string(),
                ledger_value: e.data_fingerprint.clone(),
                recomputed_value: fp,
                fingerprint_changed: true,
            });
        }

        // `planned_orders`：如果 e.date 恰好也是本次重跑的终点（同一天重复 step），
        // 两次重跑都在这天截止，"计划订单"字段本身应该逐字节相同；否则用"昨日计划是否
        // 如期成交/被拒"这条弱检查（SPEC §0 步骤 3 原文点名的那一项）。
        if e.date == as_of {
            if strategy_result.pending_orders != e.planned_orders {
                return Err(Divergence {
                    date: e.date,
                    field: "planned_orders".to_string(),
                    ledger_value: format!("{:?}", e.planned_orders),
                    recomputed_value: format!("{:?}", strategy_result.pending_orders),
                    fingerprint_changed: false,
                });
            }
        } else if let Some(next) = next_date(dates, e.date) {
            for planned in &e.planned_orders {
                if !planned_order_is_accounted_for(planned, next, e.date, strategy_result) {
                    return Err(Divergence {
                        date: e.date,
                        field: "planned_orders(次日应成交/应被拒但都没有)".to_string(),
                        ledger_value: format!("{planned:?}"),
                        recomputed_value: format!("重跑结果里 {next} 没有对应的成交或拒单记录"),
                        fingerprint_changed: false,
                    });
                }
            }
        }
    }
    Ok(())
}

pub fn divergence_message(d: &Divergence, ledger_path: &std::path::Path) -> String {
    format!(
        "台账对账失败：首个分歧日 {date}。字段 `{field}`：台账记录={old} / 重跑得到={new}。\n\
        静默漂移是模拟盘的头号敌人，这里选择显式报错而不是悄悄覆盖。\n\
        下一步：{suggestion}",
        date = d.date,
        field = d.field,
        old = d.ledger_value,
        new = d.recomputed_value,
        suggestion = if d.fingerprint_changed {
            format!(
                "数据指纹已变化，说明 {} 或更早的历史数据被上游改动过（比如复权修正）——\
                如果这是预期的数据订正，用 `--rebase` 显式重建台账（旧台账会保留为 {}.bak）",
                d.date,
                ledger_path.display()
            )
        } else {
            "数据指纹未变但状态不一致，这不是数据变化能解释的，可能是引擎确定性 bug——\
            不要用 --rebase（会掩盖真正的问题），请先排查引擎改动"
                .to_string()
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use qb_core::Side;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn planned_order_accounted_for_by_matching_fill() {
        let planned = Order {
            symbol: Symbol::from("A"),
            side: Side::Buy,
            shares: 100.0,
            signal_date: d(2024, 1, 1),
        };
        let result = RunResult {
            fills: vec![qb_core::Fill {
                symbol: Symbol::from("A"),
                side: Side::Buy,
                shares: 100.0,
                price: 10.0,
                fee: 1.0,
                date: d(2024, 1, 2),
            }],
            ..Default::default()
        };
        assert!(planned_order_is_accounted_for(
            &planned,
            d(2024, 1, 2),
            d(2024, 1, 1),
            &result
        ));
    }

    #[test]
    fn planned_order_accounted_for_when_shrunk_by_lot_rounding() {
        // 计划 105 股，实际因整手规则只成交了 100 股——仍然算"如期成交"，不是分歧。
        let planned = Order {
            symbol: Symbol::from("A"),
            side: Side::Buy,
            shares: 105.0,
            signal_date: d(2024, 1, 1),
        };
        let result = RunResult {
            fills: vec![qb_core::Fill {
                symbol: Symbol::from("A"),
                side: Side::Buy,
                shares: 100.0,
                price: 10.0,
                fee: 1.0,
                date: d(2024, 1, 2),
            }],
            ..Default::default()
        };
        assert!(planned_order_is_accounted_for(
            &planned,
            d(2024, 1, 2),
            d(2024, 1, 1),
            &result
        ));
    }

    #[test]
    fn planned_order_accounted_for_by_matching_rejection() {
        let planned = Order {
            symbol: Symbol::from("A"),
            side: Side::Buy,
            shares: 100.0,
            signal_date: d(2024, 1, 1),
        };
        let result = RunResult {
            rejections: vec![qb_core::Rejection {
                order: Order {
                    symbol: Symbol::from("A"),
                    side: Side::Buy,
                    shares: 100.0,
                    signal_date: d(2024, 1, 1),
                },
                reason: "停牌".to_string(),
                reason_kind: qb_core::RejectReason::Halt,
                date: d(2024, 1, 2),
            }],
            ..Default::default()
        };
        assert!(planned_order_is_accounted_for(
            &planned,
            d(2024, 1, 2),
            d(2024, 1, 1),
            &result
        ));
    }

    #[test]
    fn planned_order_not_accounted_for_when_nothing_matches() {
        let planned = Order {
            symbol: Symbol::from("A"),
            side: Side::Buy,
            shares: 100.0,
            signal_date: d(2024, 1, 1),
        };
        let result = RunResult::default();
        assert!(!planned_order_is_accounted_for(
            &planned,
            d(2024, 1, 2),
            d(2024, 1, 1),
            &result
        ));
    }
}
