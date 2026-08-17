use std::collections::{BTreeMap, BTreeSet, VecDeque};

use qb_core::{ConfigError, Ctx, Signal, Strategy, Symbol};

use crate::validate::validate_cs_momentum;

/// 每个标的的复权收盘价滚动历史（容量固定为 `lookback+1`，环形缓冲）。
#[derive(Debug)]
struct History {
    buf: VecDeque<f64>,
}

impl History {
    fn new() -> Self {
        History { buf: VecDeque::new() }
    }

    fn push(&mut self, capacity: usize, value: f64) {
        self.buf.push_back(value);
        if self.buf.len() > capacity {
            self.buf.pop_front();
        }
    }

    /// 动量分 = 最新值/最旧值 − 1，仅当缓冲区恰好填满 `capacity`（= lookback+1 个点，
    /// 即 t 和 t−lookback 都有数据）时才有定义。
    fn momentum(&self, capacity: usize) -> Option<f64> {
        if self.buf.len() < capacity {
            return None;
        }
        let oldest = *self.buf.front()?;
        let latest = *self.buf.back()?;
        if oldest > 0.0 {
            Some(latest / oldest - 1.0)
        } else {
            None
        }
    }
}

/// 截面动量（SPEC-M3-增量.md §3.1）：每 `rebalance_days` 个交易日的收盘触发一次再平衡，
/// 按 `adj_close` 的 `lookback` 日收益率排序，等权持有前 `top_k` 名，其余清仓。
///
/// 计数轴是"策略被调用的次数"（等价于全局交易日轴，因为引擎每个交易日恰好调用一次
/// `on_session_close`，不管当天池内有多少标的缺 bar），不是任何单个标的自己的天数。
#[derive(Debug)]
pub struct CsMomentum {
    lookback: usize,
    top_k: usize,
    rebalance_days: usize,
    weight: f64,
    /// 从 0 开始的调用计数；`day_index % rebalance_days == 0` 时触发再平衡
    /// （第 0 天，也就是策略第一次被调用那天，必定触发——立即建立初始组合）。
    day_index: usize,
    history: BTreeMap<Symbol, History>,
}

impl CsMomentum {
    /// 校验失败返回结构化 [`ConfigError`]（SPEC-M3-增量.md §3.1/§3.5-B），不 panic：
    /// `lookback >= 2`、`top_k >= 1`、`rebalance_days >= 1`、`weight ∈ (0,1]`。
    pub fn new(lookback: usize, top_k: usize, rebalance_days: usize, weight: f64) -> Result<Self, ConfigError> {
        validate_cs_momentum(lookback, top_k, rebalance_days, weight)?;
        Ok(CsMomentum {
            lookback,
            top_k,
            rebalance_days,
            weight,
            day_index: 0,
            history: BTreeMap::new(),
        })
    }

    fn history_capacity(&self) -> usize {
        self.lookback + 1
    }
}

impl Strategy for CsMomentum {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        let capacity = self.history_capacity();

        // 1. 更新历史：只对"当日有 bar"的标的推入新的复权收盘价（SPEC §3.2："某标的
        //    当日无 bar：算子不更新"）——停牌日这个标的的历史原地不动，不会被错误地
        //    用停牌前最后一天的价格重复计入，也不会被清空。
        for symbol in ctx.bars.keys() {
            let adj_close = ctx.adj_close(symbol).unwrap_or(0.0);
            self.history
                .entry(symbol.clone())
                .or_insert_with(History::new)
                .push(capacity, adj_close);
        }

        let is_rebalance_day = self.day_index.is_multiple_of(self.rebalance_days);
        self.day_index += 1;

        if !is_rebalance_day {
            return Vec::new();
        }

        // 2. 动量打分：仅对"当日有 bar 且历史已填满 lookback+1 个点"的标的计算
        //    （SPEC §3.1："停牌/上市不足的标的不参与本轮排名"）。
        let mut scored: Vec<(Symbol, f64)> = ctx
            .bars
            .keys()
            .filter_map(|symbol| {
                let score = self.history.get(symbol)?.momentum(capacity)?;
                Some((symbol.clone(), score))
            })
            .collect();

        // 3. 排序：分数降序；并列（含浮点完全相等）时用 Symbol 字典序打破，保证
        //    "同一份输入永远选出同一组标的"这一确定性要求（SPEC-M3-增量.md §3.1 第 2 条）。
        //    `partial_cmp` 理论上对 NaN 会返回 None，但 momentum() 的输入是价格比值，
        //    只要 oldest>0（已检查）就不会产生 NaN；这里的 unwrap_or 只是防御性兜底，
        //    绝不应该真正触发。
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });

        let winners: BTreeSet<Symbol> = scored.into_iter().take(self.top_k).map(|(s, _)| s).collect();

        // 4. 全池广播：池内每个"曾经出现过 bar"的标的都发一条信号——top_k 内的拿
        //    weight/top_k，其余一律清零（SPEC §3.1："池内其余标的 target_weight = 0"）。
        //    池 = `self.history` 里累计出现过的标的集合（裁量决定，见回报里的裁量决定
        //    清单：CsMomentum 没有显式的"标的池"构造参数，池由数据侧自然发现）。
        //    某标的今天恰好停牌也照样发 target_weight=0 的信号——引擎在没有当日 bar 时
        //    会跳过该信号对应的下单（见 qb-engine::signals_to_orders），效果等价于
        //    "停牌期间无法清仓"，与 SPEC §3.2 的"不可卖出"语义天然一致，不需要额外代码。
        let per_winner_weight = self.weight / self.top_k as f64;
        self.history
            .keys()
            .map(|symbol| {
                let target_weight = if winners.contains(symbol) { per_winner_weight } else { 0.0 };
                Signal {
                    symbol: symbol.clone(),
                    target_weight,
                }
            })
            .collect()
    }

    fn name(&self) -> &str {
        "cs_momentum"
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

    fn ctx_for<'a>(date: NaiveDate, bars: &'a BTreeMap<Symbol, Bar>, portfolio: &'a Portfolio) -> Ctx<'a> {
        Ctx {
            date,
            bars,
            portfolio,
            equity: 1_000_000.0,
        }
    }

    #[test]
    fn new_propagates_validation_error_instead_of_panicking() {
        let err = CsMomentum::new(1, 3, 20, 0.95).unwrap_err();
        assert_eq!(err.field, "lookback");
    }

    #[test]
    fn no_signal_before_history_is_full() {
        // lookback=2 需要 3 个点(t, t-1, t-2)才有动量分；rebalance_days=1 让每天都是
        // 再平衡日，专门用来测试"历史不够就不参与排名"这条规则本身，与再平衡节奏无关。
        let mut strat = CsMomentum::new(2, 1, 1, 1.0).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let symbol = Symbol::from("AAA");

        for (i, close) in [10.0, 11.0].into_iter().enumerate() {
            let mut bars = BTreeMap::new();
            bars.insert(symbol.clone(), bar(close));
            let date = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap() + chrono::Days::new(i as u64);
            let ctx = ctx_for(date, &bars, &portfolio);
            let sigs = strat.on_session_close(&ctx);
            // 历史只有 1、2 个点，还不足 3 个，AAA 不参与排名 -> winners 为空 -> AAA 自己
            // 也不在 winners 里，会收到 target_weight=0 的信号（"全池广播"，见实现注释），
            // 不是"完全没有信号"。
            assert_eq!(sigs.len(), 1);
            assert_eq!(sigs[0].target_weight, 0.0);
        }
    }

    #[test]
    fn ranks_by_momentum_and_picks_top_k() {
        // lookback=2（MIN_LOOKBACK；3 个点才能打分：t、t-1、t-2），top_k=1，
        // rebalance_days=1（每天都再平衡，专注测试排名本身）。三个标的走三条不同的
        // 路径：AAA 涨、BBB 跌、CCC 持平，d0/d1 铺垫历史，d2 才是分数分出高下的一天。
        let mut strat = CsMomentum::new(2, 1, 1, 0.9).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb, ccc) = (Symbol::from("AAA"), Symbol::from("BBB"), Symbol::from("CCC"));
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut bars0 = BTreeMap::new();
        for s in [&aaa, &bbb, &ccc] {
            bars0.insert(s.clone(), bar(10.0));
        }
        strat.on_session_close(&ctx_for(d0, &bars0, &portfolio)); // 历史只有 1 个点。

        let d1 = d0 + chrono::Days::new(1);
        let mut bars1 = BTreeMap::new();
        for s in [&aaa, &bbb, &ccc] {
            bars1.insert(s.clone(), bar(10.0));
        }
        strat.on_session_close(&ctx_for(d1, &bars1, &portfolio)); // 历史 2 个点，还不够。

        let d2 = d1 + chrono::Days::new(1);
        let mut bars2 = BTreeMap::new();
        bars2.insert(aaa.clone(), bar(12.0)); // +20%
        bars2.insert(bbb.clone(), bar(9.0)); // -10%
        bars2.insert(ccc.clone(), bar(10.0)); // 0%
        let sigs = strat.on_session_close(&ctx_for(d2, &bars2, &portfolio));

        assert_eq!(sigs.len(), 3);
        let by_symbol: BTreeMap<Symbol, f64> = sigs.into_iter().map(|s| (s.symbol, s.target_weight)).collect();
        assert!((by_symbol[&aaa] - 0.9).abs() < 1e-9, "AAA 动量最高应该入选 top_k=1");
        assert_eq!(by_symbol[&bbb], 0.0);
        assert_eq!(by_symbol[&ccc], 0.0);
    }

    #[test]
    fn ties_are_broken_by_symbol_lexicographic_order() {
        // BBB 和 AAA 涨幅完全相同（都是 +10%），top_k=1：按 Symbol 字典序，AAA < BBB，
        // 应该选 AAA（确定性要求，SPEC-M3-增量.md §3.1 第 2 条）。
        let mut strat = CsMomentum::new(2, 1, 1, 1.0).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb) = (Symbol::from("AAA"), Symbol::from("BBB"));
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut bars0 = BTreeMap::new();
        bars0.insert(aaa.clone(), bar(10.0));
        bars0.insert(bbb.clone(), bar(10.0));
        strat.on_session_close(&ctx_for(d0, &bars0, &portfolio));

        let d1 = d0 + chrono::Days::new(1);
        let mut bars1 = BTreeMap::new();
        bars1.insert(aaa.clone(), bar(10.0));
        bars1.insert(bbb.clone(), bar(10.0));
        strat.on_session_close(&ctx_for(d1, &bars1, &portfolio));

        let d2 = d1 + chrono::Days::new(1);
        let mut bars2 = BTreeMap::new();
        bars2.insert(aaa.clone(), bar(11.0));
        bars2.insert(bbb.clone(), bar(11.0));
        let sigs = strat.on_session_close(&ctx_for(d2, &bars2, &portfolio));

        let by_symbol: BTreeMap<Symbol, f64> = sigs.into_iter().map(|s| (s.symbol, s.target_weight)).collect();
        assert_eq!(by_symbol[&aaa], 1.0, "并列时应该选字典序更小的 AAA");
        assert_eq!(by_symbol[&bbb], 0.0);
    }

    #[test]
    fn no_signal_on_non_rebalance_day() {
        let mut strat = CsMomentum::new(2, 1, 3, 1.0).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let symbol = Symbol::from("AAA");

        let mut total = 0;
        for (i, close) in [10.0, 11.0, 12.0, 13.0].into_iter().enumerate() {
            let mut bars = BTreeMap::new();
            bars.insert(symbol.clone(), bar(close));
            let date = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap() + chrono::Days::new(i as u64);
            let sigs = strat.on_session_close(&ctx_for(date, &bars, &portfolio));
            total += sigs.len();
        }
        // rebalance_days=3：第 0、3 天再平衡（day_index 0-based），第 1、2 天不发信号。
        // 4 天里有 2 次再平衡日（day_index=0 和 3），每次 1 个标的 -> 应有 2 条信号
        // （不管当时历史是否已经填满 lookback+1 个点——广播覆盖 self.history 里的所有
        // 标的，只是没填满时 target_weight 恒为 0）。
        assert_eq!(total, 2);
    }

    #[test]
    fn halted_symbol_history_does_not_update_but_is_not_dropped() {
        // AAA 连续四天都有行情；BBB 在 d2 停牌（当日无 bar），d3 复牌。BBB 的历史应该
        // 在停牌日原地不动（既不清空也不重复计入停牌前最后一天的价格），复牌后从
        // 停牌前最后一个值继续累积。lookback=2，capacity=3。
        let mut strat = CsMomentum::new(2, 2, 1, 1.0).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb) = (Symbol::from("AAA"), Symbol::from("BBB"));
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut bars0 = BTreeMap::new();
        bars0.insert(aaa.clone(), bar(10.0));
        bars0.insert(bbb.clone(), bar(20.0));
        strat.on_session_close(&ctx_for(d0, &bars0, &portfolio));

        let d1 = d0 + chrono::Days::new(1);
        let mut bars1 = BTreeMap::new();
        bars1.insert(aaa.clone(), bar(11.0));
        bars1.insert(bbb.clone(), bar(21.0));
        strat.on_session_close(&ctx_for(d1, &bars1, &portfolio));
        // 此时 AAA 历史=[10,11]，BBB 历史=[20,21]，都还差一个点才满(capacity=3)。

        // d2：BBB 停牌（不在 bars 里）。AAA 历史因此先填满到 3 个点、可以打分了；
        // BBB 的历史停在 [20,21]，不前进。
        let d2 = d1 + chrono::Days::new(1);
        let mut bars2 = BTreeMap::new();
        bars2.insert(aaa.clone(), bar(12.0));
        let sigs2 = strat.on_session_close(&ctx_for(d2, &bars2, &portfolio));
        // BBB 今天没有 bar，不参与打分（不在 ctx.bars.keys() 里），但仍在
        // self.history 的 key 集合里，所以仍会被广播到，只是不可能是 winner -> 0。
        assert!(sigs2.iter().any(|s| s.symbol == bbb && s.target_weight == 0.0));
        assert!(
            !sigs2.iter().any(|s| s.symbol == aaa && s.target_weight == 0.0),
            "AAA 历史已满、且是唯一候选，top_k=2 应该让它入选拿到非零权重"
        );

        // d3：BBB 复牌，价格从停牌前最后一次的值(21.0)继续变动到 23.0——如果历史被
        // 错误地清空或在停牌日插入了空洞值，这里的 momentum 计算会出现错误的跳变，
        // 但本测试只断言"两者都入选"，不依赖 momentum 具体数值，重点是 BBB 的历史
        // 确实在停牌日之后正常续上、变得可打分，而不是从头开始。
        let d3 = d2 + chrono::Days::new(1);
        let mut bars3 = BTreeMap::new();
        bars3.insert(aaa.clone(), bar(13.0));
        bars3.insert(bbb.clone(), bar(23.0));
        let sigs3 = strat.on_session_close(&ctx_for(d3, &bars3, &portfolio));
        let by_symbol: BTreeMap<Symbol, f64> = sigs3.into_iter().map(|s| (s.symbol, s.target_weight)).collect();
        // top_k=2，池内只有 AAA/BBB 两个标的，两个都应该入选（无论动量分是多少）。
        assert_eq!(by_symbol[&aaa], 0.5);
        assert_eq!(by_symbol[&bbb], 0.5);
    }
}
