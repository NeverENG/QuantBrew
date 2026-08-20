use std::collections::BTreeMap;

use qb_core::{ConfigError, Ctx, Signal, Strategy, Symbol};

use crate::factors::{FactorKind, FactorState};
use crate::validate::validate_mean_reversion;

/// 单个标的的独立状态机：z 分引擎（复用 `factors::FactorState`，见模块文档）+
/// "当前是否持仓"。
#[derive(Debug)]
struct SymbolState {
    z: FactorState,
    holding: bool,
}

/// 均值回归择时（SPEC-M8-增量.md §2）：持仓管理定位是"每票独立状态机"，**每个交易日
/// 收盘评估**（不是像 `CsMomentum` 那样每 `rebalance_days` 天才评估一次——择时策略的
/// 换手由 `entry_z`/`exit_z` 之间的迟滞带天然限制，不需要额外的调仓频率参数）：
///
/// - 空仓 & z <= `entry_z`（超卖）-> 建仓，`target_weight = weight/N`；
/// - 持仓 & z >= `exit_z`（回归/超买）-> 清仓，`target_weight = 0`；
/// - 其余交易日不为该票发信号（仅状态翻转时发，同 `SmaCross` 惯例——"没有新指令"
///   不代表"清仓"，引擎侧维持原有仓位）。
///
/// `N`（`n` 字段）是运行期常量（配置里 `data.files` 的标的数），构造时固定传入，跟
/// `EqualWeightHold` 的 `n` 同一套惯例（不从"今天有几个标的有 bar"动态推导，否则
/// 停牌会让其余标的的权重偷偷变大）。
///
/// z 分计算直接复用 `factors::FactorState`/`FactorKind::Zscore`——SPEC §1 明确写的
/// "注册表架构红利"：`MeanReversion` 不重新实现一遍 SMA/样本标准差，用的是
/// `FactorCombo` 也在用的同一份被黄金测试/一致性测试审计过的算子。
#[derive(Debug)]
pub struct MeanReversion {
    lookback: usize,
    entry_z: f64,
    exit_z: f64,
    weight: f64,
    n: usize,
    state: BTreeMap<Symbol, SymbolState>,
}

impl MeanReversion {
    /// 校验失败返回结构化 [`ConfigError`]，不 panic（同项目其余策略的惯例）。
    pub fn new(
        lookback: usize,
        entry_z: f64,
        exit_z: f64,
        weight: f64,
        n: usize,
    ) -> Result<Self, ConfigError> {
        validate_mean_reversion(lookback, entry_z, exit_z, weight, n)?;
        Ok(MeanReversion {
            lookback,
            entry_z,
            exit_z,
            weight,
            n,
            state: BTreeMap::new(),
        })
    }
}

impl Strategy for MeanReversion {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        let mut signals = Vec::new();
        let per_symbol_weight = self.weight / self.n as f64;
        for symbol in ctx.bars.keys() {
            // ctx.bars 里存在这个 symbol，adj_close 必然是 Some；unwrap_or 是防御性写法
            // （同 SmaCross 惯例）。
            let adj_close = ctx.adj_close(symbol).unwrap_or(0.0);
            let amount = ctx.amount(symbol).unwrap_or(0.0);
            let st = self
                .state
                .entry(symbol.clone())
                .or_insert_with(|| SymbolState {
                    z: FactorState::new(self.lookback),
                    holding: false,
                });
            st.z.push(adj_close, amount);
            let Some(z) = st.z.score(FactorKind::Zscore) else {
                continue;
            };
            if !st.holding && z <= self.entry_z {
                st.holding = true;
                signals.push(Signal {
                    symbol: symbol.clone(),
                    target_weight: per_symbol_weight,
                });
            } else if st.holding && z >= self.exit_z {
                st.holding = false;
                signals.push(Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.0,
                });
            }
        }
        signals
    }

    fn name(&self) -> &str {
        "mean_reversion"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use qb_core::{Bar, Portfolio};

    fn bar(date: NaiveDate, adj_close: f64) -> Bar {
        Bar {
            date,
            open: adj_close,
            high: adj_close,
            low: adj_close,
            close: adj_close,
            volume: 100.0,
            amount: 1000.0,
            adj_close,
        }
    }

    fn run_series(strat: &mut MeanReversion, symbol: &Symbol, prices: &[f64]) -> Vec<Vec<Signal>> {
        let portfolio = Portfolio::new(1_000_000.0);
        let mut out = Vec::with_capacity(prices.len());
        for (i, &p) in prices.iter().enumerate() {
            let date = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap() + chrono::Days::new(i as u64);
            let mut bars = BTreeMap::new();
            bars.insert(symbol.clone(), bar(date, p));
            let ctx = Ctx {
                date,
                bars: &bars,
                portfolio: &portfolio,
                equity: 1_000_000.0,
                min_tradable_shares: 0.0,
            };
            out.push(strat.on_session_close(&ctx));
        }
        out
    }

    /// 黄金测试（SPEC-M8-增量.md §3 第 1 条）：手算一段"跌破入场 -> 回归离场"完整回合。
    ///
    /// lookback=5，entry_z=-1.0，exit_z=0.0，weight=1.0，n=1。
    /// 构造价格序列（第 6 天起才有 5 个价格点的窗口，z 才有定义）：
    ///   d0..d4: 10,10,10,10,10（窗口填满前，5 个价格点恒为 10，均值=10，标准差=0
    ///   -> std<=0 时 score 返回 None，不评估）。
    ///   d5: 8.0 —— 窗口变成 [10,10,10,10,8]，mean=9.6，样本方差(ddof=1)=
    ///     Σ(x-9.6)^2/4 = (0.16*4 + 2.56)/4 = (0.64+2.56)/4=0.8 -> std=√0.8≈0.8944。
    ///     z=(8.0-9.6)/0.8944≈-1.7889 <= entry_z(-1.0) -> 建仓（空仓->持仓）。
    ///   d6: 9.0 —— 窗口 [10,10,10,8,9]，mean=9.4，Σ(x-9.4)^2=0.36*3+1.96+0.16=3.2，
    ///     方差=3.2/4=0.8 -> std≈0.8944。z=(9.0-9.4)/0.8944≈-0.4472，介于 entry_z 与
    ///     exit_z 之间（迟滞带内）：已持仓且 z<exit_z(0.0) -> 不发信号（继续持有）。
    ///   d7: 11.0 —— 窗口 [10,10,8,9,11]，mean=9.6，Σ(x-9.6)^2=0.16*2+2.56+0.36+1.96
    ///     =0.32+2.56+0.36+1.96=5.2，方差=5.2/4=1.3 -> std≈1.1402。
    ///     z=(11.0-9.6)/1.1402≈1.228 >= exit_z(0.0) -> 清仓（持仓->空仓）。
    #[test]
    fn golden_full_round_trip_entry_then_exit() {
        let symbol = Symbol::from("AAA");
        let mut strat = MeanReversion::new(5, -1.0, 0.0, 1.0, 1).unwrap();
        let prices = [10.0, 10.0, 10.0, 10.0, 10.0, 8.0, 9.0, 11.0];
        let signals = run_series(&mut strat, &symbol, &prices);

        for (i, sigs) in signals.iter().enumerate().take(5) {
            assert!(
                sigs.is_empty(),
                "d{i}: 窗口未填满或方差为 0，不应发信号: {sigs:?}"
            );
        }

        assert_eq!(signals[5].len(), 1, "d5: 应该恰好一次建仓信号");
        assert_eq!(signals[5][0].symbol, symbol);
        assert!(
            (signals[5][0].target_weight - 1.0).abs() < 1e-9,
            "n=1, weight=1.0 -> 满仓建仓"
        );

        assert!(
            signals[6].is_empty(),
            "d6: z 落在迟滞带内，已持仓不应重复发信号"
        );

        assert_eq!(signals[7].len(), 1, "d7: 应该恰好一次清仓信号");
        assert_eq!(signals[7][0].symbol, symbol);
        assert!(
            (signals[7][0].target_weight - 0.0).abs() < 1e-9,
            "回归后应清仓"
        );
    }

    #[test]
    fn splits_weight_by_configured_n() {
        let symbol = Symbol::from("AAA");
        let mut strat = MeanReversion::new(5, -1.0, 0.0, 0.9, 3).unwrap();
        let prices = [10.0, 10.0, 10.0, 10.0, 10.0, 5.0];
        let signals = run_series(&mut strat, &symbol, &prices);
        assert_eq!(signals[5].len(), 1);
        assert!(
            (signals[5][0].target_weight - 0.3).abs() < 1e-9,
            "应为 weight/n = 0.9/3 = 0.3，got {}",
            signals[5][0].target_weight
        );
    }

    #[test]
    fn does_not_reenter_while_already_holding() {
        // 已经持仓时，即使 z 继续低于 entry_z，也不应该重复发建仓信号（状态机只在
        // "空仓->持仓"翻转时发一次）。
        let symbol = Symbol::from("AAA");
        let mut strat = MeanReversion::new(5, -1.0, 0.0, 1.0, 1).unwrap();
        let prices = [10.0, 10.0, 10.0, 10.0, 10.0, 8.0, 6.0];
        let signals = run_series(&mut strat, &symbol, &prices);
        assert_eq!(signals[5].len(), 1, "d5 应该建仓");
        assert!(
            signals[6].is_empty(),
            "d6 已经持仓，z 更低也不应该重复发信号"
        );
    }

    #[test]
    fn new_propagates_validation_error_instead_of_panicking() {
        let err = MeanReversion::new(2, -2.0, 0.0, 0.95, 10).unwrap_err();
        assert_eq!(err.field, "lookback");
    }
}
