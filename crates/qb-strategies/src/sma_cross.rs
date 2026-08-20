use std::collections::BTreeMap;

use qb_core::{ConfigError, Ctx, Signal, Strategy, Symbol};

use crate::sma::RingSma;
use crate::validate::{validate_sma_windows, validate_weight};

#[derive(Debug)]
struct SymbolState {
    fast: RingSma,
    slow: RingSma,
    /// 上一次已知的"快线 > 慢线"状态。初始视为 `false`（等价于"未持仓"的默认目标仓位 0），
    /// 这样窗口刚填满时第一次出现快线在上方，会被当作一次真实的翻转而发出建仓信号，
    /// 否则策略永远不会因为"从未翻转"而错过第一次入场机会。
    above: bool,
}

/// 双均线交叉：**复权**收盘价 SMA（增量实现，SPEC-M2 §4：喂 `ctx.adj_close()` 而不是
/// 原始收盘价，消除除权除息造成的价格跳空产生的假交叉信号），快线上穿慢线 ->
/// target_weight=weight；快线不在慢线上方 -> target_weight=0.0。仅在状态翻转时发信号。
#[derive(Debug)]
pub struct SmaCross {
    fast_window: usize,
    slow_window: usize,
    weight: f64,
    state: BTreeMap<Symbol, SymbolState>,
}

impl SmaCross {
    /// 校验失败返回结构化 [`ConfigError`]（字段名/非法值/合法范围），不再 panic
    /// （SPEC-M3-增量.md §3.5-B：清除 assert! 路径，Agent 生成的非法配置不能让进程崩溃）。
    pub fn new(fast: usize, slow: usize, weight: f64) -> Result<Self, ConfigError> {
        validate_sma_windows(fast, slow)?;
        validate_weight(weight)?;
        Ok(SmaCross {
            fast_window: fast,
            slow_window: slow,
            weight,
            state: BTreeMap::new(),
        })
    }
}

impl Strategy for SmaCross {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        let mut signals = Vec::new();
        for symbol in ctx.bars.keys() {
            // ctx.bars 里存在这个 symbol，adj_close 必然是 Some；用 unwrap_or 只是防御性写法。
            let adj_close = ctx.adj_close(symbol).unwrap_or(0.0);
            let st = self
                .state
                .entry(symbol.clone())
                .or_insert_with(|| SymbolState {
                    fast: RingSma::new(self.fast_window),
                    slow: RingSma::new(self.slow_window),
                    above: false,
                });
            let fast_val = st.fast.push(adj_close);
            let slow_val = st.slow.push(adj_close);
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
        bar_adj(date, close, close)
    }

    fn bar_adj(date: NaiveDate, close: f64, adj_close: f64) -> Bar {
        Bar {
            date,
            open: close,
            high: close,
            low: close,
            close,
            volume: 100.0,
            amount: 1000.0,
            adj_close,
        }
    }

    #[test]
    fn emits_only_on_flip() {
        let symbol = Symbol::from("AAA");
        let portfolio = Portfolio::new(1000.0);
        let mut strat = SmaCross::new(2, 3, 0.8).unwrap();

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
                min_tradable_shares: 0.0,
            };
            let sigs = strat.on_session_close(&ctx);
            total_signals += sigs.len();
            // 每次都只可能是 0 或 1 个信号（单品种、仅在翻转时发）。
            assert!(sigs.len() <= 1);
        }
        assert!(total_signals >= 1, "整个序列里至少应该翻转过一次");
    }

    /// SPEC-M2-增量.md v2 §4：SmaCross 必须喂 `ctx.adj_close()`（v2 是直存字段，不再是
    /// 原始价乘因子），不是原始收盘价。构造一组"原始价下跌但复权价上涨"的数据
    /// （除权除息典型形态）：若代码曾经手滑喂了原始价，这个用例会因为方向完全相反而
    /// 失败——比"看代码里写的是 adj_close"更硬的证据。
    ///
    /// fast=1（窗口填满即等于最新值），slow=2。
    /// d1: raw=10.0, adj_close=10.0（无公司行为时两者相等）。slow 尚未填满(需要2点)，无信号。
    /// d2: raw=8.0,  adj_close=10.4（构造一次分红/送转造成的复权价与原始价背离）。
    ///   fast(d2) = adj_close(d2) = 10.4。
    ///   slow(d2) = mean(adj_close(d1), adj_close(d2)) = mean(10.0, 10.4) = 10.2。
    ///   fast(10.4) > slow(10.2) -> now_above=true，与初始 above=false 不同 -> 应该发出
    ///   target_weight=weight 的信号（建仓）。
    ///   如果错误地喂了原始价：fast(raw d2)=8.0，slow(raw)=mean(10.0,8.0)=9.0，
    ///   8.0 < 9.0 -> now_above=false，不会翻转，不会发信号——两种实现在这组数据上
    ///   产生完全相反的可观察结果，足以证明代码确实在用复权价。
    #[test]
    fn uses_adj_close_not_raw_close() {
        let symbol = Symbol::from("AAA");
        let portfolio = Portfolio::new(1000.0);
        let mut strat = SmaCross::new(1, 2, 0.5).unwrap();

        let d1 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
        let d2 = d1 + chrono::Days::new(1);

        let mut bars1 = BTreeMap::new();
        bars1.insert(symbol.clone(), bar_adj(d1, 10.0, 10.0));
        let ctx1 = Ctx {
            date: d1,
            bars: &bars1,
            portfolio: &portfolio,
            equity: 1000.0,
            min_tradable_shares: 0.0,
        };
        let sigs1 = strat.on_session_close(&ctx1);
        assert!(sigs1.is_empty(), "slow 窗口未填满，不应发信号");

        let mut bars2 = BTreeMap::new();
        bars2.insert(symbol.clone(), bar_adj(d2, 8.0, 10.4));
        let ctx2 = Ctx {
            date: d2,
            bars: &bars2,
            portfolio: &portfolio,
            equity: 1000.0,
            min_tradable_shares: 0.0,
        };
        let sigs2 = strat.on_session_close(&ctx2);
        assert_eq!(sigs2.len(), 1, "复权价应触发一次上穿信号");
        assert_eq!(sigs2[0].symbol, symbol);
        assert!((sigs2[0].target_weight - 0.5).abs() < 1e-9);
    }

    /// 确认 `SmaCross::new` 真的把 `validate.rs` 的校验结果传播出来了，而不是只在
    /// `validate.rs` 自己的单测里过了但构造函数忘了调用（连线测试，不是重复测规则）。
    #[test]
    fn new_propagates_validation_error_instead_of_panicking() {
        let err = SmaCross::new(30, 10, 0.5).unwrap_err();
        assert_eq!(err.field, "slow");
    }
}
