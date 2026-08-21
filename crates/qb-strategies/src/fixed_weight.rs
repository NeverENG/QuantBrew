use std::collections::BTreeMap;

use qb_core::{ConfigError, Ctx, Signal, Strategy, Symbol};

use crate::validate::validate_fixed_weight;

/// 固定权重再平衡（SPEC-M29-增量.md §1，"全天候候选三号"地基）：`targets`（标的→目标
/// 权重表，和 ∈ (0,1.0]，余量为现金）+ `rebalance_days`（每 N 交易日广播一次目标权重）。
///
/// 语义：策略第一次被调用那天（`day_index == 0`）恰好是再平衡日，立即建仓至目标权重；
/// 此后每隔 `rebalance_days` 个交易日重新广播同一份 `targets`——**权重本身从不随时间
/// 变化**，"回正漂移"完全是"同一个目标权重 + 引擎按当天权益重新换算目标股数"的自然
/// 结果（跟 `CsMomentum` 的 `day_index % rebalance_days == 0` 判定是同一个节奏公式，
/// 见该模块文档）。
///
/// 标的当日无 bar（停牌/未上市）：这里仍然广播它的目标权重信号——不特殊处理、不跳过
/// 广播——引擎的 `signals_to_orders` 在没有当日 bar 时会直接忽略该信号对应的下单
/// （既有停牌语义，`CsMomentum`/`EqualWeightHold` 等既有策略都是这个模式，见
/// `qb_engine::signals_to_orders` 文档），其余标的的信号不受影响，各自独立处理。
#[derive(Debug)]
pub struct FixedWeight {
    targets: BTreeMap<Symbol, f64>,
    rebalance_days: usize,
    day_index: usize,
}

impl FixedWeight {
    /// 校验失败返回结构化 [`ConfigError`]，不 panic。
    pub fn new(targets: BTreeMap<Symbol, f64>, rebalance_days: usize) -> Result<Self, ConfigError> {
        validate_fixed_weight(&targets, rebalance_days)?;
        Ok(FixedWeight {
            targets,
            rebalance_days,
            day_index: 0,
        })
    }
}

impl Strategy for FixedWeight {
    fn on_session_close(&mut self, _ctx: &Ctx) -> Vec<Signal> {
        let is_rebalance_day = self.day_index.is_multiple_of(self.rebalance_days);
        self.day_index += 1;

        if !is_rebalance_day {
            return Vec::new();
        }

        self.targets
            .iter()
            .map(|(symbol, weight)| Signal {
                symbol: symbol.clone(),
                target_weight: *weight,
            })
            .collect()
    }

    fn name(&self) -> &str {
        "fixed_weight"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use qb_core::{Bar, Portfolio};

    fn bar(close: f64) -> Bar {
        Bar {
            date: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            open: close,
            high: close,
            low: close,
            close,
            volume: 100.0,
            amount: 1000.0,
            adj_close: close,
        }
    }

    fn targets(pairs: &[(&str, f64)]) -> BTreeMap<Symbol, f64> {
        pairs.iter().map(|(s, w)| (Symbol::from(*s), *w)).collect()
    }

    fn ctx_for<'a>(
        date: NaiveDate,
        bars: &'a BTreeMap<Symbol, Bar>,
        portfolio: &'a Portfolio,
    ) -> Ctx<'a> {
        Ctx {
            date,
            bars,
            portfolio,
            equity: 1_000_000.0,
            min_tradable_shares: 0.0,
        }
    }

    #[test]
    fn new_propagates_validation_error_instead_of_panicking() {
        let err = FixedWeight::new(BTreeMap::new(), 60).unwrap_err();
        assert_eq!(err.field, "targets");
    }

    /// SPEC-M29-增量.md §1 手算黄金测试骨架（真正的"目标股数手算比对"在
    /// `crates/qb-engine/tests/fixed_weight_golden.rs`——那里跑真实 `Engine`，能把
    /// `target_weight` 换算成股数；这里只测策略本身的信号节奏与内容，不依赖引擎）：
    /// 两标的 60/40，rebalance_days=2。day_index 0,1,2,3 里应该恰好 0 和 2 两天
    /// 发出信号，且信号内容始终是同一份 60/40（策略自己不记录"漂移"，漂移回正是
    /// 引擎侧按当天权益重新换算股数的自然结果）。
    #[test]
    fn emits_same_target_weights_every_rebalance_day_and_nothing_between() {
        let mut strat = FixedWeight::new(targets(&[("AAA", 0.6), ("BBB", 0.4)]), 2).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb) = (Symbol::from("AAA"), Symbol::from("BBB"));
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut bars = BTreeMap::new();
        bars.insert(aaa.clone(), bar(10.0));
        bars.insert(bbb.clone(), bar(10.0));

        let mut lens = Vec::new();
        for i in 0..4u64 {
            let date = d0 + chrono::Days::new(i);
            let sigs = strat.on_session_close(&ctx_for(date, &bars, &portfolio));
            lens.push(sigs.len());
            if i == 0 || i == 2 {
                let by_symbol: BTreeMap<Symbol, f64> = sigs
                    .into_iter()
                    .map(|s| (s.symbol, s.target_weight))
                    .collect();
                assert_eq!(by_symbol[&aaa], 0.6, "day{i}: AAA 目标权重应恒为 0.6");
                assert_eq!(by_symbol[&bbb], 0.4, "day{i}: BBB 目标权重应恒为 0.4");
            }
        }
        // day0(=0%2)、day2(=2%2) 是再平衡日各发 2 条信号；day1、day3 不是，0 条。
        assert_eq!(lens, vec![2, 0, 2, 0]);
    }

    /// SPEC-M29-增量.md §1 停牌跳过测试："标的当日无 bar 时该标的当轮跳过（既有停牌
    /// 语义），不影响其他标的再平衡"——BBB 在再平衡日当天停牌（ctx.bars 里没有它），
    /// AAA 的目标权重不受影响，仍然是配置里写的 0.6（不会因为 BBB 缺席而被重新
    /// 归一化抬高）。策略本身依然会为 BBB 广播它的目标权重信号（跟 `CsMomentum` 同一
    /// 模式），真正的"跳过"发生在引擎的 `signals_to_orders`（没有当日 bar 时忽略该
    /// 信号对应的下单），不是这里——这条测试断言的是"广播内容不因缺席而改变"这个
    /// 策略自己该负责的部分。
    #[test]
    fn halted_symbol_missing_bar_does_not_change_other_symbols_target_weight() {
        let mut strat = FixedWeight::new(targets(&[("AAA", 0.6), ("BBB", 0.4)]), 1).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb) = (Symbol::from("AAA"), Symbol::from("BBB"));
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        // 只有 AAA 有 bar；BBB 当天停牌（未出现在 ctx.bars 里）。
        let mut bars = BTreeMap::new();
        bars.insert(aaa.clone(), bar(10.0));

        let sigs = strat.on_session_close(&ctx_for(d0, &bars, &portfolio));
        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert_eq!(
            by_symbol[&aaa], 0.6,
            "BBB 停牌不应该让 AAA 的目标权重被重新归一化抬高"
        );
        assert_eq!(
            by_symbol.get(&bbb).copied(),
            Some(0.4),
            "策略仍然广播 BBB 的目标权重（真正的跳过发生在引擎侧，无当日 bar 时忽略下单）"
        );
    }

    #[test]
    fn first_call_is_always_a_rebalance_day_regardless_of_rebalance_days_value() {
        let mut strat = FixedWeight::new(targets(&[("AAA", 1.0)]), 60).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let aaa = Symbol::from("AAA");
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
        let mut bars = BTreeMap::new();
        bars.insert(aaa.clone(), bar(10.0));

        let sigs = strat.on_session_close(&ctx_for(d0, &bars, &portfolio));
        assert_eq!(
            sigs.len(),
            1,
            "第一次调用（day_index=0）必须立即建仓至目标权重"
        );
        assert_eq!(sigs[0].target_weight, 1.0);
    }
}
