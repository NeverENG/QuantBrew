use qb_core::{Bar, EPS, Order, Position, RejectReason, Side, Symbol, TradingRules, Validated};

/// 板块（决定涨跌停阈值档位，2020 注册制改革后的现行规则）：主板/场内基金 ±10%，
/// 创业板/科创板 ±20%，本引擎按"留量避免浮点边界"的既有设计思路各打九九折，判定线
/// 分别是 9.9%/19.8%（跟现行 `AShareRules::default().limit_pct = 0.099` 的留量比例
/// 一致，只是新增了创业板/科创板这一档更宽的限制）。
///
/// 判定只看代码前缀，跟 `qb-cli::add_symbol::normalize_code` 用的是同一份 A股代码
/// 前缀事实（30 开头→创业板，68 开头→科创板），但两处各自内聚、不互相 `import`——
/// 一个负责推断 sh/sz 交易所前缀（给外部数据接口用），一个负责判定涨跌停档位（给
/// 撮合规则用），语义不同、面向的消费者不同，共享的只是"哪个前缀属于哪个板块"这条
/// 客观事实，不是同一段可复用逻辑。
///
/// 已知限制（本任务不做，见任务契约）：
/// 1. ST 股 ±5%——判定 ST 需要名称/状态数据，`Bar`/`Symbol` 里都没有，属数据契约
///    缺口，不是本次改动能力范围；池子筛掉了 ST，实际暴露有限。
/// 2. 北交所（8 开头等）30%——不支持，跟 `add_symbol.rs` 现有"未知前缀拒绝接入"的
///    边界一致，不会有北交所代码进到这条判定逻辑里。
/// 3. 2020-08-24 前创业板也是 ±10%——历史分段需要生效日期表，过度设计，本任务统一
///    用现行规则：2020 年前的创业板回测会漏拒一些当时该拒的单（诚实声明，不假装
///    精确）。
/// 4. 场内基金按"跟踪标的市场"定档未做前缀区分——任务书原文"宽基股票 ETF ±10%"，
///    但真实存在跟踪创业板/科创板指数、判定线应是 ±20% 的窄基 ETF（如 588 开头的
///    科创板 ETF、159915 一类创业板 ETF），本实现按代码前缀分组，51/15/16/56/58
///    统统落进 `MainOrFund`（9.9%），没有单独识别这些窄基品种。现有 109 池/仓库
///    数据里没有这类代码（已核实：搜索 configs/ 与 data/ashare/ 均无 588/159 开头
///    的标的），实际暴露为零，但如果未来接入这类标的，这里会误判。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Board {
    /// 主板（60/00 前缀）、场内基金（51/15/16/56/58 等 ETF 段）：±10%。
    MainOrFund,
    /// 创业板（30 前缀）：±20%。
    ChiNext,
    /// 科创板（68 前缀）：±20%。
    StarMarket,
}

impl Board {
    fn label(&self) -> &'static str {
        match self {
            Board::MainOrFund => "主板/场内基金",
            Board::ChiNext => "创业板",
            Board::StarMarket => "科创板",
        }
    }

    /// `code` 是不带 sh/sz 交易所前缀的纯代码（本仓库配置里的 `Symbol` 一贯这么存，
    /// 见 `configs/*.toml` 的 `[data.files]` 与 `add_symbol.rs` 里的 `NormalizedCode.code`）。
    fn from_symbol(symbol: &Symbol) -> Board {
        let code = symbol.0.as_str();
        if code.starts_with("30") {
            Board::ChiNext
        } else if code.starts_with("68") {
            Board::StarMarket
        } else {
            Board::MainOrFund
        }
    }
}

/// A股规则：整手（默认 100 股）、涨跌停（板块相关，见 `Board`）、T+1 可卖检查。
///
/// 现金是否充足**不**在本实现的职责内——`TradingRules::validate` 的签名里没有账户现金，
/// trait 文档只列了"手数取整、T+1可卖检查、涨跌停检查"三项。现金不足的缩量/拒绝逻辑
/// 由 qb-engine 的撮合循环在调用本 trait 之后单独处理（见 `crate::run` 中的
/// `shrink_to_affordable`）。
pub struct AShareRules {
    pub lot_size: f64,
    /// 主板/场内基金判定线（默认 0.099，即 ±9.9%）。
    pub limit_pct: f64,
    /// 创业板/科创板判定线（默认 0.198，即 ±19.8%）——新增字段，`Default` 提供，
    /// 现有全部构造点用的都是 `AShareRules::default()`（未见任何手写结构体字面量），
    /// 加这个字段不破坏既有调用点。
    pub growth_limit_pct: f64,
}

impl Default for AShareRules {
    fn default() -> Self {
        AShareRules {
            lot_size: 100.0,
            limit_pct: 0.099,
            growth_limit_pct: 0.198,
        }
    }
}

impl AShareRules {
    /// 给定标的返回它适用的（判定线, 板块标签）。
    fn limit_for(&self, symbol: &Symbol) -> (f64, &'static str) {
        let board = Board::from_symbol(symbol);
        let pct = match board {
            Board::MainOrFund => self.limit_pct,
            Board::ChiNext | Board::StarMarket => self.growth_limit_pct,
        };
        (pct, board.label())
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
        // 涨跌停判断用成交日（今日）开盘价 vs 昨收（SPEC §4），阈值按标的板块区分
        // （见 `Board`：主板/场内基金 9.9%，创业板/科创板 19.8%）。
        if prev_close > 0.0 {
            let (limit_pct, board_label) = self.limit_for(&order.symbol);
            let pct = (today_bar.open - prev_close) / prev_close;
            if order.side == Side::Buy && pct >= limit_pct {
                return Validated::Reject(
                    RejectReason::PriceLimit,
                    format!(
                        "涨停拒单：开盘价 {:.4} 较昨收 {:.4} 涨幅 {:.2}% >= {:.2}%（{board_label}判定线）",
                        today_bar.open,
                        prev_close,
                        pct * 100.0,
                        limit_pct * 100.0
                    ),
                );
            }
            if order.side == Side::Sell && pct <= -limit_pct {
                return Validated::Reject(
                    RejectReason::PriceLimit,
                    format!(
                        "跌停拒单：开盘价 {:.4} 较昨收 {:.4} 跌幅 {:.2}% <= -{:.2}%（{board_label}判定线）",
                        today_bar.open,
                        prev_close,
                        pct * 100.0,
                        limit_pct * 100.0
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

    // --- P0 板块感知涨跌停：主板/ETF 9.9% 判定线，创业板/科创板 19.8% 判定线
    // （见 `Board`）。每个板块各钉一对"刚好放行/刚好拒绝"的边界用例，创业板/科创板
    // 额外覆盖"旧的统一 9.9% 规则会误拒、新规则应该放行"的真实回归案例（涨 15%）。

    fn buy_order_for(symbol: &str, shares: f64) -> Order {
        Order {
            symbol: Symbol::from(symbol),
            side: Side::Buy,
            shares,
            signal_date: d(2020, 1, 1),
        }
    }

    fn sell_order_for(symbol: &str, shares: f64) -> Order {
        Order {
            symbol: Symbol::from(symbol),
            side: Side::Sell,
            shares,
            signal_date: d(2020, 1, 1),
        }
    }

    #[test]
    fn main_board_rise_9_8_pct_is_allowed() {
        let rules = AShareRules::default();
        // 主板（600519），昨收 10.00，今开 10.98：涨幅 9.8% < 9.9% 判定线，放行。
        let v = rules.validate(
            &buy_order_for("600519", 100.0),
            None,
            10.00,
            &bar(10.98, 10.98),
        );
        assert!(
            matches!(v, Validated::Pass(_) | Validated::Adjusted(_, _)),
            "主板涨幅 9.8% 应放行，实际: {v:?}"
        );
    }

    #[test]
    fn main_board_rise_10_5_pct_is_rejected() {
        let rules = AShareRules::default();
        // 主板（600519），昨收 10.00，今开 11.05：涨幅 10.5% >= 9.9% 判定线，拒单。
        let v = rules.validate(
            &buy_order_for("600519", 100.0),
            None,
            10.00,
            &bar(11.05, 11.05),
        );
        match v {
            Validated::Reject(kind, reason) => {
                assert_eq!(kind, RejectReason::PriceLimit);
                assert!(reason.contains("主板/场内基金"), "{reason}");
            }
            other => panic!("主板涨幅 10.5% 应拒单，实际: {other:?}"),
        }
    }

    #[test]
    fn chinext_rise_15_pct_is_allowed() {
        let rules = AShareRules::default();
        // 创业板（300750），昨收 10.00，今开 11.50：涨幅 15%——旧的统一 9.9% 规则
        // 会误拒这单，新规则（19.8% 判定线）应该放行。
        let v = rules.validate(
            &buy_order_for("300750", 100.0),
            None,
            10.00,
            &bar(11.50, 11.50),
        );
        assert!(
            matches!(v, Validated::Pass(_) | Validated::Adjusted(_, _)),
            "创业板涨幅 15% 应放行（真实规则±20%），实际: {v:?}"
        );
    }

    #[test]
    fn chinext_rise_20_5_pct_is_rejected() {
        let rules = AShareRules::default();
        // 创业板（300750），昨收 10.00，今开 12.05：涨幅 20.5% >= 19.8% 判定线，拒单。
        let v = rules.validate(
            &buy_order_for("300750", 100.0),
            None,
            10.00,
            &bar(12.05, 12.05),
        );
        match v {
            Validated::Reject(kind, reason) => {
                assert_eq!(kind, RejectReason::PriceLimit);
                assert!(reason.contains("创业板"), "{reason}");
            }
            other => panic!("创业板涨幅 20.5% 应拒单，实际: {other:?}"),
        }
    }

    #[test]
    fn star_market_rise_15_pct_is_allowed() {
        let rules = AShareRules::default();
        // 科创板（688111），同创业板判定线（19.8%），涨幅 15% 应放行。
        let v = rules.validate(
            &buy_order_for("688111", 100.0),
            None,
            10.00,
            &bar(11.50, 11.50),
        );
        assert!(
            matches!(v, Validated::Pass(_) | Validated::Adjusted(_, _)),
            "科创板涨幅 15% 应放行（真实规则±20%），实际: {v:?}"
        );
    }

    #[test]
    fn star_market_rise_20_5_pct_is_rejected() {
        let rules = AShareRules::default();
        let v = rules.validate(
            &buy_order_for("688111", 100.0),
            None,
            10.00,
            &bar(12.05, 12.05),
        );
        match v {
            Validated::Reject(kind, reason) => {
                assert_eq!(kind, RejectReason::PriceLimit);
                assert!(reason.contains("科创板"), "{reason}");
            }
            other => panic!("科创板涨幅 20.5% 应拒单，实际: {other:?}"),
        }
    }

    #[test]
    fn chinext_fall_15_pct_sell_is_allowed() {
        let rules = AShareRules::default();
        let pos = Position {
            shares: 500.0,
            avg_cost: 10.0,
            sellable: 500.0,
        };
        // 创业板（300750），昨收 10.00，今开 8.50：跌幅 15%——旧的统一 9.9% 规则
        // 会误拒这单卖出，新规则（19.8% 判定线）应该放行，`Side::Sell` 分支同样
        // 走 `limit_for` 算出的板块判定线。
        let v = rules.validate(
            &sell_order_for("300750", 500.0),
            Some(&pos),
            10.00,
            &bar(8.50, 8.50),
        );
        assert!(
            matches!(v, Validated::Pass(_) | Validated::Adjusted(_, _)),
            "创业板跌幅 15% 卖出应放行（真实规则±20%），实际: {v:?}"
        );
    }

    #[test]
    fn fund_etf_rise_15_pct_is_rejected_at_main_board_threshold() {
        let rules = AShareRules::default();
        // 场内基金（510300，跟踪宽基股票指数的 ETF）跟主板同档 9.9%，不是创业板/
        // 科创板那档更宽的 19.8%——涨幅 15% 仍应拒单。
        let v = rules.validate(
            &buy_order_for("510300", 100.0),
            None,
            10.00,
            &bar(11.50, 11.50),
        );
        match v {
            Validated::Reject(kind, reason) => {
                assert_eq!(kind, RejectReason::PriceLimit);
                assert!(reason.contains("主板/场内基金"), "{reason}");
            }
            other => panic!("场内基金涨幅 15% 应按 9.9% 判定线拒单，实际: {other:?}"),
        }
    }
}
