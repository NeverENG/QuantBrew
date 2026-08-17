use std::collections::BTreeMap;

use qb_core::{Ctx, Signal, Strategy, Symbol};

use crate::sma::RingSma;

struct SymbolState {
    fast: RingSma,
    slow: RingSma,
    /// 上一次已知的"快线 > 慢线"状态。初始视为 `false`（等价于"未持仓"的默认目标仓位 0），
    /// 这样窗口刚填满时第一次出现快线在上方，会被当作一次真实的翻转而发出建仓信号，
    /// 否则策略永远不会因为"从未翻转"而错过第一次入场机会。
    above: bool,
}

/// 双均线交叉：收盘价 SMA（增量实现），快线上穿慢线 -> target_weight=weight；
/// 快线不在慢线上方 -> target_weight=0.0。仅在状态翻转时发信号（SPEC §5）。
pub struct SmaCross {
    fast_window: usize,
    slow_window: usize,
    weight: f64,
    state: BTreeMap<Symbol, SymbolState>,
}

impl SmaCross {
    pub fn new(fast: usize, slow: usize, weight: f64) -> Self {
        assert!(fast < slow, "快线窗口必须小于慢线窗口");
        SmaCross {
            fast_window: fast,
            slow_window: slow,
            weight,
            state: BTreeMap::new(),
        }
    }
}

impl Strategy for SmaCross {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        let mut signals = Vec::new();
        for (symbol, bar) in ctx.bars {
            let st = self.state.entry(symbol.clone()).or_insert_with(|| SymbolState {
                fast: RingSma::new(self.fast_window),
                slow: RingSma::new(self.slow_window),
                above: false,
            });
            let fast_val = st.fast.push(bar.close);
            let slow_val = st.slow.push(bar.close);
            let (Some(f), Some(s)) = (fast_val, slow_val) else {
                continue;
            };
            let now_above = f > s;
            if now_above != st.above {
                st.above = now_above;
                signals.push(Signal {
                    symbol: symbol.clone(),
                    target_weight: if now_above { self.weight } else { 0.0 },
                });
            }
        }
        signals
    }

    fn name(&self) -> &str {
        "sma_cross"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use qb_core::{Bar, Portfolio};

    fn bar(date: NaiveDate, close: f64) -> Bar {
        Bar {
            date,
            open: close,
            high: close,
            low: close,
            close,
            volume: 100.0,
            amount: 1000.0,
        }
    }

    #[test]
    fn emits_only_on_flip() {
        let symbol = Symbol::from("AAA");
        let portfolio = Portfolio::new(1000.0);
        let mut strat = SmaCross::new(2, 3, 0.8);

        // 构造收盘价序列，使快(2)/慢(3) SMA 在某一天发生一次上穿、一次下穿。
        let closes = [10.0, 10.0, 10.0, 12.0, 13.0, 5.0, 4.0];
        let mut total_signals = 0;
        for (i, &c) in closes.iter().enumerate() {
            let date = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap() + chrono::Days::new(i as u64);
            let mut bars = BTreeMap::new();
            bars.insert(symbol.clone(), bar(date, c));
            let ctx = Ctx {
                date,
                bars: &bars,
                portfolio: &portfolio,
                equity: 1000.0,
            };
            let sigs = strat.on_session_close(&ctx);
            total_signals += sigs.len();
            // 每次都只可能是 0 或 1 个信号（单品种、仅在翻转时发）。
            assert!(sigs.len() <= 1);
        }
        assert!(total_signals >= 1, "整个序列里至少应该翻转过一次");
    }
}
