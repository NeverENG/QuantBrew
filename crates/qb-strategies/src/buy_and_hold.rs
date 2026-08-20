use qb_core::{ConfigError, Ctx, Signal, Strategy};

use crate::validate::validate_weight;

/// 买入持有：首个交易日对当日出现的每个品种发出 `target_weight=weight` 的信号，
/// 此后不再发信号（SPEC §5）。
///
/// 多品种语义（裁量决定，见项目说明第 7 条）：ctx.bars 里每个品种都各自按 `weight`
/// 发一次信号，不做权重平均分摊；M1 验收配置为单品种，不受此影响。
#[derive(Debug)]
pub struct BuyAndHold {
    weight: f64,
    emitted: bool,
}

impl BuyAndHold {
    /// 校验失败返回结构化 [`ConfigError`]（SPEC-M3-增量.md §3.5-B），不 panic。
    pub fn new(weight: f64) -> Result<Self, ConfigError> {
        validate_weight(weight)?;
        Ok(BuyAndHold {
            weight,
            emitted: false,
        })
    }
}

impl Strategy for BuyAndHold {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        if self.emitted {
            return Vec::new();
        }
        self.emitted = true;
        ctx.bars
            .keys()
            .map(|symbol| Signal {
                symbol: symbol.clone(),
                target_weight: self.weight,
            })
            .collect()
    }

    fn name(&self) -> &str {
        "buy_and_hold"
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
    fn emits_once_then_never_again() {
        let mut bars = BTreeMap::new();
        bars.insert(Symbol::from("AAA"), bar());
        let portfolio = Portfolio::new(1000.0);
        let mut strat = BuyAndHold::new(0.9).unwrap();

        let ctx1 = Ctx {
            date: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            bars: &bars,
            portfolio: &portfolio,
            equity: 1000.0,
            min_tradable_shares: 0.0,
        };
        let sigs1 = strat.on_session_close(&ctx1);
        assert_eq!(sigs1.len(), 1);
        assert_eq!(sigs1[0].target_weight, 0.9);

        let ctx2 = Ctx {
            date: NaiveDate::from_ymd_opt(2020, 1, 2).unwrap(),
            bars: &bars,
            portfolio: &portfolio,
            equity: 1000.0,
            min_tradable_shares: 0.0,
        };
        let sigs2 = strat.on_session_close(&ctx2);
        assert!(sigs2.is_empty());
    }

    #[test]
    fn new_propagates_validation_error_instead_of_panicking() {
        let err = BuyAndHold::new(0.0).unwrap_err();
        assert_eq!(err.field, "weight");
    }
}
