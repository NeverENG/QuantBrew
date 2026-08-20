use qb_core::{ConfigError, Ctx, Signal, Strategy};

use crate::validate::validate_equal_weight_hold;

/// 等权买入持有：首个交易日对当日出现的每个品种发出 `target_weight = weight/N` 的信号，
/// 此后不再发信号（SPEC-M3-增量.md §3.3）。用作 `CsMomentum` 的组合基准——"什么都不选、
/// 池内标的等权买入并持有到底"。
///
/// `N` 是运行期常量（协调者澄清：等于配置文件里 `data.files` 的标的数），在构造时
/// 传入、固定下来，**不是**从某一天 `ctx.bars.len()` 动态推导——否则如果首个交易日
/// 恰好有标的停牌，N 会被错误地缩小，导致其余标的分到的权重偷偷变大。
#[derive(Debug)]
pub struct EqualWeightHold {
    weight: f64,
    n: usize,
    emitted: bool,
}

impl EqualWeightHold {
    /// 校验失败返回结构化 [`ConfigError`]，不 panic。
    pub fn new(weight: f64, n: usize) -> Result<Self, ConfigError> {
        validate_equal_weight_hold(weight, n)?;
        Ok(EqualWeightHold {
            weight,
            n,
            emitted: false,
        })
    }
}

impl Strategy for EqualWeightHold {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        if self.emitted {
            return Vec::new();
        }
        self.emitted = true;
        let per_symbol_weight = self.weight / self.n as f64;
        ctx.bars
            .keys()
            .map(|symbol| Signal {
                symbol: symbol.clone(),
                target_weight: per_symbol_weight,
            })
            .collect()
    }

    fn name(&self) -> &str {
        "equal_weight_hold"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use qb_core::{Bar, Portfolio, Symbol};
    use std::collections::BTreeMap;

    fn bar() -> Bar {
        Bar {
            date: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            open: 10.0,
            high: 10.0,
            low: 10.0,
            close: 10.0,
            volume: 100.0,
            amount: 1000.0,
            adj_close: 10.0,
        }
    }

    #[test]
    fn splits_weight_evenly_by_configured_n_not_by_bars_present_today() {
        // N=10（配置里声明了 10 个标的），但今天只有 3 个标的有 bar（其余 7 个停牌/尚未
        // 上市）。每个出现的标的应该拿到 weight/10，而不是 weight/3——否则少数几个
        // 提前交易的标的会被错误地过度加仓。
        let mut bars = BTreeMap::new();
        for s in ["AAA", "BBB", "CCC"] {
            bars.insert(Symbol::from(s), bar());
        }
        let portfolio = Portfolio::new(1_000_000.0);
        let mut strat = EqualWeightHold::new(1.0, 10).unwrap();

        let ctx = Ctx {
            date: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            bars: &bars,
            portfolio: &portfolio,
            equity: 1_000_000.0,
            min_tradable_shares: 0.0,
        };
        let sigs = strat.on_session_close(&ctx);
        assert_eq!(sigs.len(), 3);
        for sig in &sigs {
            assert!(
                (sig.target_weight - 0.1).abs() < 1e-9,
                "应为 weight/N=1.0/10=0.1，got {}",
                sig.target_weight
            );
        }
    }

    #[test]
    fn emits_once_then_never_again() {
        let mut bars = BTreeMap::new();
        bars.insert(Symbol::from("AAA"), bar());
        let portfolio = Portfolio::new(1000.0);
        let mut strat = EqualWeightHold::new(1.0, 1).unwrap();

        let ctx1 = Ctx {
            date: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            bars: &bars,
            portfolio: &portfolio,
            equity: 1000.0,
            min_tradable_shares: 0.0,
        };
        assert_eq!(strat.on_session_close(&ctx1).len(), 1);

        let ctx2 = Ctx {
            date: NaiveDate::from_ymd_opt(2020, 1, 2).unwrap(),
            bars: &bars,
            portfolio: &portfolio,
            equity: 1000.0,
            min_tradable_shares: 0.0,
        };
        assert!(strat.on_session_close(&ctx2).is_empty());
    }

    #[test]
    fn new_propagates_validation_error_instead_of_panicking() {
        let err = EqualWeightHold::new(1.0, 0).unwrap_err();
        assert_eq!(err.field, "n");
    }
}
