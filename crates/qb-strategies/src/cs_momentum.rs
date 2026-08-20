use std::collections::{BTreeMap, BTreeSet, VecDeque};

use qb_core::{ConfigError, Ctx, Signal, Strategy, Symbol};

use crate::factors::FactorState;
use crate::rank_buffer::{RankBufferSelector, SelectionParams, affordable_at_least_one_lot};
use crate::sizing::{SizingKind, SizingSpec, allocate, parse_sizing_kind};
use crate::validate::validate_cs_momentum;

/// 每个标的的复权收盘价滚动历史（容量固定为 `lookback+1`，环形缓冲）。
#[derive(Debug)]
struct History {
    buf: VecDeque<f64>,
}

impl History {
    fn new() -> Self {
        History {
            buf: VecDeque::new(),
        }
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
    /// SPEC-M9-增量.md §1：排名缓冲带宽度，默认 0（现行为，零回归）。
    rank_buffer: usize,
    /// SPEC-M9-增量.md §1：新建仓位最短持有交易日数，默认 0（不限制）。
    min_hold_days: usize,
    /// 从 0 开始的调用计数；`day_index % rebalance_days == 0` 时触发再平衡
    /// （第 0 天，也就是策略第一次被调用那天，必定触发——立即建立初始组合）。同时也是
    /// `RankBufferSelector` 用来判断 `min_hold_days` 的"交易日轴"（注意：是"策略被调用
    /// 的次数"这个全局轴，不是"隔了几次再平衡"——`min_hold_days` 是交易日数，不是
    /// 再平衡次数，即便 `rebalance_days>1` 也一样）。
    day_index: usize,
    history: BTreeMap<Symbol, History>,
    selector: RankBufferSelector,
    /// SPEC-M23-增量.md §1：仓位算法种类，缺省 `EqualWeight`（零回归）。
    sizing: SizingKind,
    /// 仅当 `sizing` 是 `InverseVolatility` 时才会被推入/查询——`EqualWeight` 下这个
    /// map 永远为空，不产生任何多余的每日计算（`on_session_close` 里用 `if let` 门控
    /// 更新，见该方法的注释）。跟 `history` 分开维护：`history` 的容量是
    /// `lookback+1`（策略自己的动量窗口），这里的容量是 `sizing` 自己的
    /// `lookback`（波动率窗口），两者是完全独立的两份配置。
    vol_states: BTreeMap<Symbol, FactorState>,
}

impl CsMomentum {
    /// 校验失败返回结构化 [`ConfigError`]（SPEC-M3-增量.md §3.1/§3.5-B），不 panic：
    /// `lookback >= 2`、`top_k >= 1`、`rebalance_days >= 1`、`weight ∈ (0,1]`。
    /// `rank_buffer`/`min_hold_days` 不需要额外校验（SPEC-M9-增量.md §1：两者都是
    /// `usize`，0 是合法且是缺省值，没有规定的上界）。`sizing`（SPEC-M23-增量.md §1）
    /// 校验见 [`crate::sizing::parse_sizing_kind`]。
    pub fn new(
        lookback: usize,
        top_k: usize,
        rebalance_days: usize,
        weight: f64,
        rank_buffer: usize,
        min_hold_days: usize,
        sizing: SizingSpec,
    ) -> Result<Self, ConfigError> {
        validate_cs_momentum(lookback, top_k, rebalance_days, weight)?;
        let sizing = parse_sizing_kind(&sizing)?;
        Ok(CsMomentum {
            lookback,
            top_k,
            rebalance_days,
            weight,
            rank_buffer,
            min_hold_days,
            day_index: 0,
            history: BTreeMap::new(),
            selector: RankBufferSelector::new(),
            sizing,
            vol_states: BTreeMap::new(),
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

        // 1.5. SPEC-M23-增量.md §1：`sizing` 是 `InverseVolatility` 时同步维护每个标的
        //    自己的波动率窗口（跟 1. 同一份"当日有 bar 才更新"规则，独立于 `history`
        //    ——两者容量不同，见字段文档）。`EqualWeight` 下这段整体跳过，不产生任何
        //    多余状态/计算（零回归的一部分：不配置 `sizing_kind` 时这个 if 恒为假）。
        if let SizingKind::InverseVolatility {
            lookback: vol_lookback,
        } = self.sizing
        {
            for symbol in ctx.bars.keys() {
                let adj_close = ctx.adj_close(symbol).unwrap_or(0.0);
                let amount = ctx.amount(symbol).unwrap_or(0.0);
                self.vol_states
                    .entry(symbol.clone())
                    .or_insert_with(|| FactorState::new(vol_lookback))
                    .push(adj_close, amount);
            }
        }

        let current_day = self.day_index;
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

        // 3.5. SPEC-M9-增量.md §1：排名缓冲带 + 最短持有期。`rank_buffer=0` 且
        //    `min_hold_days=0` 时，`RankBufferSelector` 的输出恒等于"今天真实的
        //    top_k 排名集合"，跟原来直接 `.take(top_k)` 逐字节一致（见该模块的零回归
        //    测试）。
        //
        //    SPEC-M21-增量.md §2.3：新增可负担性约束。`per_winner_weight` 提前到这里
        //    算（原来在广播那一步才算），因为可负担性判定需要它换算预算。`held` 是
        //    真实持仓集合（真实份额 > EPS），不是"被 select() 选中过"——这正是本次
        //    修复的根因：以前 `RankBufferSelector` 只认 entries 簿记，不管有没有真的
        //    成交。`is_affordable` 用当日 close（跟引擎 `signals_to_orders` 把权重换算
        //    成股数用的同一个价格字段）+ `ctx.equity` 算出的预算，判断新建一手是否够。
        let per_winner_weight = self.weight / self.top_k as f64;
        let budget = ctx.equity * per_winner_weight;
        let held: BTreeSet<Symbol> = ctx
            .portfolio
            .positions
            .iter()
            .filter(|(_, pos)| pos.shares > qb_core::EPS)
            .map(|(s, _)| s.clone())
            .collect();
        let is_affordable = |symbol: &Symbol| -> bool {
            ctx.bars.get(symbol).is_some_and(|bar| {
                affordable_at_least_one_lot(budget, bar.close, ctx.min_tradable_shares)
            })
        };

        let ranked: Vec<Symbol> = scored.iter().map(|(s, _)| s.clone()).collect();
        let winners = self.selector.select(
            &ranked,
            SelectionParams {
                top_k: self.top_k,
                rank_buffer: self.rank_buffer,
                min_hold_days: self.min_hold_days,
                day_index: current_day,
            },
            &held,
            is_affordable,
        );

        // 3.6. SPEC-M23-增量.md §2：把 `weight` 分给 winners——`EqualWeight` 时恒等于
        //    `per_winner_weight`（上面已经算过，直接复用同一个数，见 `sizing::allocate`
        //    对应分支的文档），`InverseVolatility` 时按每个 winner 的已实现波动率重新
        //    分配。**可负担性判定（上面的 `budget`/`is_affordable`）已经完成、winners
        //    集合已经敲定**——这里只是选择结束后的广播权重计算，不反过来影响 winners
        //    是谁（SPEC-M23-增量.md §3 的显式禁止条款：sizer 与可负担性判定零耦合）。
        let ranked_with_vol: Vec<(Symbol, Option<f64>)> = winners
            .iter()
            .map(|s| {
                let vol = self.vol_states.get(s).and_then(|st| st.realized_vol());
                (s.clone(), vol)
            })
            .collect();
        let weights = allocate(self.sizing, &ranked_with_vol, self.weight, self.top_k);

        // 4. 全池广播：池内每个"曾经出现过 bar"的标的都发一条信号——winners 拿
        //    `weights` 里算出的权重，其余一律清零（SPEC §3.1："池内其余标的
        //    target_weight = 0"）。池 = `self.history` 里累计出现过的标的集合
        //    （裁量决定，见回报里的裁量决定清单：CsMomentum 没有显式的"标的池"构造
        //    参数，池由数据侧自然发现）。某标的今天恰好停牌也照样发 target_weight=0
        //    的信号——引擎在没有当日 bar 时会跳过该信号对应的下单（见
        //    qb-engine::signals_to_orders），效果等价于"停牌期间无法清仓"，与 SPEC
        //    §3.2 的"不可卖出"语义天然一致，不需要额外代码。
        self.history
            .keys()
            .map(|symbol| {
                let target_weight = weights.get(symbol).copied().unwrap_or(0.0);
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
        let err = CsMomentum::new(1, 3, 20, 0.95, 0, 0, SizingSpec::default()).unwrap_err();
        assert_eq!(err.field, "lookback");
    }

    #[test]
    fn no_signal_before_history_is_full() {
        // lookback=2 需要 3 个点(t, t-1, t-2)才有动量分；rebalance_days=1 让每天都是
        // 再平衡日，专门用来测试"历史不够就不参与排名"这条规则本身，与再平衡节奏无关。
        let mut strat = CsMomentum::new(2, 1, 1, 1.0, 0, 0, SizingSpec::default()).unwrap();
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
        let mut strat = CsMomentum::new(2, 1, 1, 0.9, 0, 0, SizingSpec::default()).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb, ccc) = (
            Symbol::from("AAA"),
            Symbol::from("BBB"),
            Symbol::from("CCC"),
        );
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
        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert!(
            (by_symbol[&aaa] - 0.9).abs() < 1e-9,
            "AAA 动量最高应该入选 top_k=1"
        );
        assert_eq!(by_symbol[&bbb], 0.0);
        assert_eq!(by_symbol[&ccc], 0.0);
    }

    #[test]
    fn ties_are_broken_by_symbol_lexicographic_order() {
        // BBB 和 AAA 涨幅完全相同（都是 +10%），top_k=1：按 Symbol 字典序，AAA < BBB，
        // 应该选 AAA（确定性要求，SPEC-M3-增量.md §3.1 第 2 条）。
        let mut strat = CsMomentum::new(2, 1, 1, 1.0, 0, 0, SizingSpec::default()).unwrap();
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

        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert_eq!(by_symbol[&aaa], 1.0, "并列时应该选字典序更小的 AAA");
        assert_eq!(by_symbol[&bbb], 0.0);
    }

    #[test]
    fn no_signal_on_non_rebalance_day() {
        let mut strat = CsMomentum::new(2, 1, 3, 1.0, 0, 0, SizingSpec::default()).unwrap();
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
        let mut strat = CsMomentum::new(2, 2, 1, 1.0, 0, 0, SizingSpec::default()).unwrap();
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
        assert!(
            sigs2
                .iter()
                .any(|s| s.symbol == bbb && s.target_weight == 0.0)
        );
        assert!(
            !sigs2
                .iter()
                .any(|s| s.symbol == aaa && s.target_weight == 0.0),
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
        let by_symbol: BTreeMap<Symbol, f64> = sigs3
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        // top_k=2，池内只有 AAA/BBB 两个标的，两个都应该入选（无论动量分是多少）。
        assert_eq!(by_symbol[&aaa], 0.5);
        assert_eq!(by_symbol[&bbb], 0.5);
    }

    /// SPEC-M9-增量.md §1 黄金测试："手算一段排名在 k 与 k+buffer 间震荡的序列，证明
    /// 缓冲带内不交易"。lookback=2（capacity=3），top_k=1，rank_buffer=1（离场线放宽到
    /// 第 2 名），rebalance_days=1（每天都重新打分）。三标的 A/B/C，手算动量（Python
    /// 复算过，注释附数字）：
    ///
    /// 价格路径：A=[10,10,11,10.5,9.0] B=[10,10,10.2,11,12] C=[10,10,9.5,9.6,13]，
    /// momentum(t) = price[t]/price[t-2]-1（capacity=3，t 从 2 开始有定义）。
    ///
    /// - day2: A=+10.00% B=+2.00% C=-5.00% -> 排名 A>B>C -> top_1 选 A（首次建仓）。
    /// - day3: A=+5.00% B=+10.00% C=-4.00% -> 排名 B>A>C -> **A 名次跌到第 2，但
    ///   top_(1+1)=2 仍在缓冲带内 -> 应该继续持有 A，不换成 B**（buffer=0 时会立刻
    ///   换成 B——这正是缓冲带要消除的高频进出）。
    /// - day4: A=-18.18% B=+17.65% C=+36.84% -> 排名 C>B>A -> A 名次跌到第 3，超出
    ///   top_2 -> 应该被换出，新赢家是当前排名第 1 的 C。
    #[test]
    fn golden_rank_buffer_holds_through_boundary_oscillation_then_exits_when_truly_outranked() {
        let mut strat = CsMomentum::new(2, 1, 1, 1.0, 1, 0, SizingSpec::default()).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb, ccc) = (
            Symbol::from("AAA"),
            Symbol::from("BBB"),
            Symbol::from("CCC"),
        );

        let a_prices = [10.0, 10.0, 11.0, 10.5, 9.0];
        let b_prices = [10.0, 10.0, 10.2, 11.0, 12.0];
        let c_prices = [10.0, 10.0, 9.5, 9.6, 13.0];
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut day_signals: Vec<BTreeMap<Symbol, f64>> = Vec::new();
        for i in 0..5 {
            let date = d0 + chrono::Days::new(i as u64);
            let mut bars = BTreeMap::new();
            bars.insert(aaa.clone(), bar(a_prices[i]));
            bars.insert(bbb.clone(), bar(b_prices[i]));
            bars.insert(ccc.clone(), bar(c_prices[i]));
            let sigs = strat.on_session_close(&ctx_for(date, &bars, &portfolio));
            day_signals.push(
                sigs.into_iter()
                    .map(|s| (s.symbol, s.target_weight))
                    .collect(),
            );
        }

        // day2（下标2）：A 首次建仓，target_weight=1.0；B/C=0。
        assert_eq!(day_signals[2][&aaa], 1.0, "day2: A 排名第一，应该建仓");
        assert_eq!(day_signals[2][&bbb], 0.0);
        assert_eq!(day_signals[2][&ccc], 0.0);

        // day3（下标3）：B 冲到第一，但 A 仍在缓冲带（top_2）内，应该继续持有 A，不换成 B。
        assert_eq!(
            day_signals[3][&aaa], 1.0,
            "day3: A 名次跌到第 2 但仍在 rank_buffer 允许的 top_2 内，不应该被换出"
        );
        assert_eq!(
            day_signals[3][&bbb], 0.0,
            "day3: 排名第一的 B 不应该被换入——A 还在缓冲带内占着位置"
        );
        assert_eq!(day_signals[3][&ccc], 0.0);

        // day4（下标4）：A 跌到第 3，超出 top_2，应该被换出；新赢家是当前排名第一的 C。
        assert_eq!(
            day_signals[4][&aaa], 0.0,
            "day4: A 名次=3，超出 rank_buffer 的 top_2，应该被换出"
        );
        assert_eq!(day_signals[4][&ccc], 1.0, "day4: C 排名第一，应该被换入");
        assert_eq!(day_signals[4][&bbb], 0.0);
    }

    #[test]
    fn without_rank_buffer_the_same_scenario_switches_immediately() {
        // 对照组：rank_buffer=0（老行为）在同一份数据上，day3 应该立刻换成排名第一的 B——
        // 证明"day3 不换"这个结果确实是 rank_buffer=1 造成的，不是数据本身凑巧的结果。
        let mut strat = CsMomentum::new(2, 1, 1, 1.0, 0, 0, SizingSpec::default()).unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb, ccc) = (
            Symbol::from("AAA"),
            Symbol::from("BBB"),
            Symbol::from("CCC"),
        );

        let a_prices = [10.0, 10.0, 11.0, 10.5, 9.0];
        let b_prices = [10.0, 10.0, 10.2, 11.0, 12.0];
        let c_prices = [10.0, 10.0, 9.5, 9.6, 13.0];
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut day3_sigs = BTreeMap::new();
        for i in 0..4 {
            let date = d0 + chrono::Days::new(i as u64);
            let mut bars = BTreeMap::new();
            bars.insert(aaa.clone(), bar(a_prices[i]));
            bars.insert(bbb.clone(), bar(b_prices[i]));
            bars.insert(ccc.clone(), bar(c_prices[i]));
            let sigs = strat.on_session_close(&ctx_for(date, &bars, &portfolio));
            if i == 3 {
                day3_sigs = sigs
                    .into_iter()
                    .map(|s| (s.symbol, s.target_weight))
                    .collect();
            }
        }
        assert_eq!(
            day3_sigs[&bbb], 1.0,
            "buffer=0：day3 应该立刻换成排名第一的 B"
        );
        assert_eq!(
            day3_sigs[&aaa], 0.0,
            "buffer=0：A 跌出 top_1 应该立刻被换出"
        );
    }

    /// SPEC-M23-增量.md §7 第 3 条（可负担性零耦合黄金测试）：`InverseVolatility` 给
    /// HIVOL（波动率远高于 LOWVOL）的最终权重远低于等权份额（`weight/top_k`）——但
    /// "是否入选"这道判定用的预算恒是等权预算 `equity×(weight/top_k)`，不是这个更小的
    /// 最终权重。如果错误地用最终权重当预算，按 `min_tradable_shares=100` 这一手的
    /// 门槛，HIVOL 会被判定"买不起一手"而出局；实际实现用的是等权预算，HIVOL 应该
    /// 正常入选，只是分到一份远低于等权的目标权重（"仅下单股数受影响"，SPEC 原文）。
    #[test]
    fn affordability_decision_uses_equal_weight_budget_independent_of_inverse_volatility_final_weight()
     {
        let equity = 1_000_000.0;
        let top_k = 2;
        let weight = 1.0;
        let min_tradable_shares = 100.0;

        let mut strat = CsMomentum::new(
            2,
            top_k,
            1, // rebalance_days=1：每天都重新打分，只关心最后一天（历史填满后）的结果。
            weight,
            0,
            0,
            SizingSpec {
                kind: Some("inverse_volatility".to_string()),
                lookback: Some(5),
            },
        )
        .unwrap();
        let portfolio = Portfolio::new(equity);
        let (lowvol, hivol) = (Symbol::from("LOWVOL"), Symbol::from("HIVOL"));

        // LOWVOL：日收益率幅度约 0.0001（几乎恒定）；HIVOL：日收益率在 -56%~+186% 间
        // 剧烈震荡——两者已实现波动率相差约 4 个数量级，足以让 InverseVolatility 产出
        // 悬殊到远超/远低于等权份额的目标权重。sizing lookback=5 需要 6 个价格点
        // （5 个日收益率样本）才有定义。
        let lowvol_prices = [100.0, 100.01, 100.02, 100.01, 100.02, 100.03];
        let hivol_prices = [100.0, 150.0, 80.0, 160.0, 70.0, 200.0];
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut sigs = Vec::new();
        for i in 0..6 {
            let date = d0 + chrono::Days::new(i as u64);
            let mut bars = BTreeMap::new();
            bars.insert(lowvol.clone(), bar(lowvol_prices[i]));
            bars.insert(hivol.clone(), bar(hivol_prices[i]));
            let ctx = Ctx {
                date,
                bars: &bars,
                portfolio: &portfolio,
                equity,
                min_tradable_shares,
            };
            sigs = strat.on_session_close(&ctx);
        }

        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();

        let equal_share = weight / top_k as f64;
        assert!(
            by_symbol[&hivol] > 0.0,
            "HIVOL 应该正常入选（等权预算下可负担）: {by_symbol:?}"
        );
        assert!(by_symbol[&lowvol] > 0.0, "{by_symbol:?}");
        assert!(
            by_symbol[&hivol] < equal_share,
            "HIVOL 波动率远高于 LOWVOL，最终权重应远低于等权份额: {by_symbol:?}"
        );
        assert!(
            by_symbol[&lowvol] > equal_share,
            "LOWVOL 波动率远低于 HIVOL，最终权重应远高于等权份额: {by_symbol:?}"
        );

        // 核心断言：把 HIVOL 实际拿到的（很小的）最终权重当预算去反推，会判定"买不起
        // 一手"；但代码实际用来做入选判定的等权预算能买够一手——证明可负担性判定
        // 用的是等权预算，不是这个更小的最终权重（否则 HIVOL 压根不会出现在信号里）。
        let hivol_price = hivol_prices[5];
        let final_weight_budget = equity * by_symbol[&hivol];
        let equal_weight_budget = equity * equal_share;
        assert!(
            !affordable_at_least_one_lot(final_weight_budget, hivol_price, min_tradable_shares),
            "用 HIVOL 实际拿到的最终权重当预算，本该买不起一手（反证不是用它做可负担性判定）: budget={final_weight_budget}"
        );
        assert!(
            affordable_at_least_one_lot(equal_weight_budget, hivol_price, min_tradable_shares),
            "等权预算应该能买够一手，且这正是代码里真正用来做入选判定的预算: budget={equal_weight_budget}"
        );
    }
}
