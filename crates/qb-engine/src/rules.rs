use qb_core::{Bar, EPS, Order, Position, RejectReason, Side, TradingRules, Validated};

/// A股规则：整手（默认 100 股）、涨跌停（默认 ±9.9%）、T+1 可卖检查。
///
/// 现金是否充足**不**在本实现的职责内——`TradingRules::validate` 的签名里没有账户现金，
/// trait 文档只列了"手数取整、T+1可卖检查、涨跌停检查"三项。现金不足的缩量/拒绝逻辑
/// 由 qb-engine 的撮合循环在调用本 trait 之后单独处理（见 `crate::run` 中的
/// `shrink_to_affordable`）。
pub struct AShareRules {
    pub lot_size: f64,
    pub limit_pct: f64,
}

impl Default for AShareRules {
    fn default() -> Self {
        AShareRules {
            lot_size: 100.0,
            limit_pct: 0.099,
        }
    }
}

impl TradingRules for AShareRules {
    /// SPEC-M21-增量.md §2.1：一手 = `lot_size` 股，覆写默认的 0.0。
    fn min_tradable_shares(&self) -> f64 {
        self.lot_size
    }

    fn validate(
        &self,
        order: &Order,
        position: Option<&Position>,
        prev_close: f64,
        today_bar: &Bar,
    ) -> Validated {
        // 涨跌停判断用成交日（今日）开盘价 vs 昨收（SPEC §4）。
        if prev_close > 0.0 {
            let pct = (today_bar.open - prev_close) / prev_close;
            if order.side == Side::Buy && pct >= self.limit_pct {
                return Validated::Reject(
                    RejectReason::PriceLimit,
                    format!(
                        "涨停拒单：开盘价 {:.4} 较昨收 {:.4} 涨幅 {:.2}% >= {:.2}%",
                        today_bar.open,
                        prev_close,
                        pct * 100.0,
                        self.limit_pct * 100.0
                    ),
                );
            }
            if order.side == Side::Sell && pct <= -self.limit_pct {
                return Validated::Reject(
                    RejectReason::PriceLimit,
                    format!(
                        "跌停拒单：开盘价 {:.4} 较昨收 {:.4} 跌幅 {:.2}% <= -{:.2}%",
                        today_bar.open,
                        prev_close,
                        pct * 100.0,
                        self.limit_pct * 100.0
                    ),
                );
            }
        }

        match order.side {
            Side::Buy => {
                if order.shares <= EPS {
                    return Validated::Reject(
                        RejectReason::NonPositiveShares,
                        "买入数量非正".to_string(),
                    );
                }
                let lots = (order.shares / self.lot_size).floor();
                let rounded = lots * self.lot_size;
                if rounded <= EPS {
                    return Validated::Reject(
                        RejectReason::BelowOneLot,
                        format!(
                            "买入数量 {:.4} 股不足一手（{} 股/手），拒单",
                            order.shares, self.lot_size
                        ),
                    );
                }
                if (rounded - order.shares).abs() > EPS {
                    let mut adjusted = order.clone();
                    adjusted.shares = rounded;
                    Validated::Adjusted(
                        adjusted,
                        format!(
                            "买入数量按手数向下取整：{:.4} -> {:.4} 股",
                            order.shares, rounded
                        ),
                    )
                } else {
                    Validated::Pass(order.clone())
                }
            }
            Side::Sell => {
                let Some(pos) = position else {
                    return Validated::Reject(
                        RejectReason::NoPosition,
                        "卖出被拒：当前无持仓".to_string(),
                    );
                };
                if order.shares <= EPS {
                    return Validated::Reject(
                        RejectReason::NonPositiveShares,
                        "卖出数量非正".to_string(),
                    );
                }
                if order.shares > pos.sellable + EPS {
                    return Validated::Reject(
                        RejectReason::InsufficientSellable,
                        format!(
                            "T+1 可卖检查未通过：请求卖出 {:.4} 股，今日可卖仅 {:.4} 股",
                            order.shares, pos.sellable
                        ),
                    );
                }
                // 清仓（卖出数量等于全部持仓）允许零股；否则向下取整到手数
                // （SPEC 原文仅明确"清仓时允许零股"，这里反推非清仓卖出仍需取整；
                // 两个内置策略只做 0/满仓切换，卖出恒为清仓，这条分支是防御性实现，
                // 未单独针对性覆盖测试——见项目说明第 3 条）。
                let is_full_clear = order.shares >= pos.shares - EPS;
                if is_full_clear {
                    Validated::Pass(order.clone())
                } else {
                    let lots = (order.shares / self.lot_size).floor();
                    let rounded = lots * self.lot_size;
                    if rounded <= EPS {
                        return Validated::Reject(
                            RejectReason::BelowOneLot,
                            format!("卖出数量 {:.4} 股不足一手且非清仓，拒单", order.shares),
                        );
                    }
                    if (rounded - order.shares).abs() > EPS {
                        let mut adjusted = order.clone();
                        adjusted.shares = rounded;
                        Validated::Adjusted(
                            adjusted,
                            format!(
                                "卖出数量按手数向下取整：{:.4} -> {:.4} 股",
                                order.shares, rounded
                            ),
                        )
                    } else {
                        Validated::Pass(order.clone())
                    }
                }
            }
        }
    }
}

/// 加密规则：全部放行，不取整、无涨跌停、无 T+1（SPEC §4："CryptoRules：全部 Pass"）。
/// 卖出仍需检查 T+1/持仓充足性吗？加密无 T+1，但"卖出不能超过持仓"是任何市场的账务底线，
/// 不属于"市场规则"范畴而是账务不变量；不过 SPEC 明确写"全部 Pass"，因此这里严格照做，
/// 卖出数量是否超过 sellable 的越界保护交给 qb-engine 在结算时用 `min` 兜底（见项目说明）。
#[derive(Default)]
pub struct CryptoRules;

impl TradingRules for CryptoRules {
    fn validate(
        &self,
        order: &Order,
        _position: Option<&Position>,
        _prev_close: f64,
        _today_bar: &Bar,
    ) -> Validated {
        Validated::Pass(order.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use qb_core::Symbol;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn bar(open: f64, close: f64) -> Bar {
        Bar {
            date: d(2020, 1, 2),
            open,
            high: open.max(close) * 1.01,
            low: open.min(close) * 0.99,
            close,
            volume: 100.0,
            amount: 1000.0,
            adj_close: close,
        }
    }

    fn buy_order(shares: f64) -> Order {
        Order {
            symbol: Symbol::from("AAA"),
            side: Side::Buy,
            shares,
            signal_date: d(2020, 1, 1),
        }
    }

    fn sell_order(shares: f64) -> Order {
        Order {
            symbol: Symbol::from("AAA"),
            side: Side::Sell,
            shares,
            signal_date: d(2020, 1, 1),
        }
    }

    #[test]
    fn buy_rejected_on_limit_up() {
        let rules = AShareRules::default();
        // 昨收 10.00，今开 11.10：涨幅 11% >= 9.9%
        let v = rules.validate(&buy_order(100.0), None, 10.00, &bar(11.10, 11.00));
        match v {
            Validated::Reject(kind, _) => assert_eq!(kind, RejectReason::PriceLimit),
            other => panic!("应被涨停拒单: {other:?}"),
        }
    }

    #[test]
    fn sell_rejected_on_limit_down() {
        let rules = AShareRules::default();
        let pos = Position {
            shares: 500.0,
            avg_cost: 10.0,
            sellable: 500.0,
        };
        // 昨收 10.00，今开 8.90：跌幅 11% <= -9.9%
        let v = rules.validate(&sell_order(500.0), Some(&pos), 10.00, &bar(8.90, 9.00));
        match v {
            Validated::Reject(kind, _) => assert_eq!(kind, RejectReason::PriceLimit),
            other => panic!("应被跌停拒单: {other:?}"),
        }
    }

    #[test]
    fn buy_lot_rounds_down() {
        let rules = AShareRules::default();
        let v = rules.validate(&buy_order(506.0), None, 10.00, &bar(10.00, 10.00));
        match v {
            Validated::Adjusted(o, _) => assert!((o.shares - 500.0).abs() < EPS),
            other => panic!("expected Adjusted, got {other:?}"),
        }
    }

    #[test]
    fn buy_below_one_lot_is_rejected() {
        let rules = AShareRules::default();
        let v = rules.validate(&buy_order(50.0), None, 10.00, &bar(10.00, 10.00));
        match v {
            Validated::Reject(kind, _) => assert_eq!(kind, RejectReason::BelowOneLot),
            other => panic!("expected Reject, got {other:?}"),
        }
    }

    #[test]
    fn sell_rejected_when_exceeds_sellable_t_plus_1() {
        let rules = AShareRules::default();
        // 刚买入、尚未隔夜解锁：sellable=0
        let pos = Position {
            shares: 500.0,
            avg_cost: 10.0,
            sellable: 0.0,
        };
        let v = rules.validate(&sell_order(100.0), Some(&pos), 10.00, &bar(10.00, 10.00));
        match v {
            Validated::Reject(kind, reason) => {
                assert_eq!(kind, RejectReason::InsufficientSellable);
                assert!(reason.contains("T+1"));
            }
            other => panic!("expected Reject, got {other:?}"),
        }
    }

    #[test]
    fn sell_rejected_when_no_position() {
        let rules = AShareRules::default();
        let v = rules.validate(&sell_order(100.0), None, 10.00, &bar(10.00, 10.00));
        match v {
            Validated::Reject(kind, _) => assert_eq!(kind, RejectReason::NoPosition),
            other => panic!("expected Reject, got {other:?}"),
        }
    }

    #[test]
    fn full_clear_sell_allows_odd_lot() {
        let rules = AShareRules::default();
        let pos = Position {
            shares: 550.0,
            avg_cost: 10.0,
            sellable: 550.0,
        };
        let v = rules.validate(&sell_order(550.0), Some(&pos), 10.00, &bar(10.00, 10.00));
        assert!(matches!(v, Validated::Pass(_)));
    }

    // --- M7.5 架构巡检：补齐 RejectReason 每个变体各自的构造测试（原来只是隐式覆盖，
    // 靠字符串断言；现在结构化原因是"统计一律走枚举"的唯一依据，每个分支都要有测试
    // 钉住它产出的枚举值，防止未来改代码时悄悄错配）。

    #[test]
    fn buy_zero_shares_is_rejected_as_non_positive() {
        let rules = AShareRules::default();
        let v = rules.validate(&buy_order(0.0), None, 10.00, &bar(10.00, 10.00));
        match v {
            Validated::Reject(kind, _) => assert_eq!(kind, RejectReason::NonPositiveShares),
            other => panic!("expected Reject, got {other:?}"),
        }
    }

    #[test]
    fn sell_zero_shares_is_rejected_as_non_positive() {
        let rules = AShareRules::default();
        let pos = Position {
            shares: 500.0,
            avg_cost: 10.0,
            sellable: 500.0,
        };
        let v = rules.validate(&sell_order(0.0), Some(&pos), 10.00, &bar(10.00, 10.00));
        match v {
            Validated::Reject(kind, _) => assert_eq!(kind, RejectReason::NonPositiveShares),
            other => panic!("expected Reject, got {other:?}"),
        }
    }

    #[test]
    fn partial_sell_below_one_lot_is_rejected() {
        let rules = AShareRules::default();
        // 持仓 550 股，卖出 60 股（非清仓、且不足一手）：应走 BelowOneLot，不是
        // `full_clear_sell_allows_odd_lot` 那条"清仓允许零股"的路径。
        let pos = Position {
            shares: 550.0,
            avg_cost: 10.0,
            sellable: 550.0,
        };
        let v = rules.validate(&sell_order(60.0), Some(&pos), 10.00, &bar(10.00, 10.00));
        match v {
            Validated::Reject(kind, _) => assert_eq!(kind, RejectReason::BelowOneLot),
            other => panic!("expected Reject, got {other:?}"),
        }
    }

    #[test]
    fn crypto_rules_always_pass() {
        let rules = CryptoRules;
        let v = rules.validate(&buy_order(1.23456), None, 10.00, &bar(11.5, 11.5));
        match v {
            Validated::Pass(o) => assert!((o.shares - 1.23456).abs() < EPS),
            other => panic!("expected Pass, got {other:?}"),
        }
    }
}
