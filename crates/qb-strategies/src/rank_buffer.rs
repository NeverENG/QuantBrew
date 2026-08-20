//! 排名缓冲带选择器（SPEC-M9-增量.md §1）：`CsMomentum` 与 `FactorCombo` 的"打分排名
//! 之后怎么决定进出"逻辑完全一样，只是"怎么打分"不同——共享这一份，不重复实现两遍
//! （否则两处各自维护一份换手抑制逻辑，改一处忘了改另一处是迟早的事）。
//!
//! 语义：入场线仍是 `top_k`；已持仓标的跌出 `top_k` 后，只要仍在 `top_(k+rank_buffer)`
//! 名次内就继续持有（消除排名边界附近的高频进出抖动）。`min_hold_days` 额外规定新
//! 建仓位至少要被持有这么多个**交易日**（不是"再平衡次数"）才允许被换出，即使它已经
//! 跌出缓冲带名次。买入候选补位只补到满 `top_k` 持仓数——缓冲带/最短持有期保留下来的
//! "超编"持仓不占用新增补位的名额，但也不会被强行清仓到刚好 `top_k` 个。
//!
//! 零回归：`rank_buffer=0` 且 `min_hold_days=0` 时，本模块的输出恒等于"today's true
//! top_k 排名集合"，与不引入这份状态机之前的行为逐字节一致（见模块测试
//! `zero_buffer_and_zero_min_hold_matches_pure_top_k_每次` 系列）。

use std::collections::{BTreeMap, BTreeSet};

use qb_core::Symbol;

/// 持仓的"记账簿"：只记录每个当前持仓标的的建仓交易日序号（`day_index`），用来算
/// `min_hold_days` 是否已满足。策略自己不需要关心这个类型的内部结构，只调用
/// [`RankBufferSelector::select`]。
#[derive(Debug, Clone, Default)]
pub struct RankBufferSelector {
    /// symbol -> 建仓那天的 day_index。
    entries: BTreeMap<Symbol, usize>,
}

/// 一轮 `select()` 调用里"跟排名/时间轴相关"的固定参数，跟 `held`/`is_affordable`
/// 这两个"跟资金/持仓相关"的参数分开传（clippy 的 `too_many_arguments` 门槛是 7，
/// 8 个标量参数硬塞会撞上；打包纯粹是 API 形状调整，不改变任何一个参数的含义或
/// select() 的选择语义）。
#[derive(Debug, Clone, Copy)]
pub struct SelectionParams {
    pub top_k: usize,
    /// SPEC-M9-增量.md §1：排名缓冲带宽度。
    pub rank_buffer: usize,
    /// SPEC-M9-增量.md §1：新建仓位最短持有交易日数。
    pub min_hold_days: usize,
    /// 全局交易日轴序号（"策略被调用的次数"，见 `CsMomentum`/`FactorCombo` 里对
    /// `day_index` 的文档）。
    pub day_index: usize,
}

impl RankBufferSelector {
    pub fn new() -> Self {
        RankBufferSelector {
            entries: BTreeMap::new(),
        }
    }

    /// `ranked`：今天参与排名的候选，已经按"分数降序 + Symbol 字典序打破平局"排好序
    /// （调用方负责排序——两个策略各自的打分方式不同，排序本身用同一条规则，但打分
    /// 前的候选筛选逻辑不下放到这里）。`ranked[i]` 的名次是 `i+1`。
    ///
    /// `held`：当前真实持仓集合（真实份额 > EPS 的标的，由调用方从 `ctx.portfolio`
    /// 算好传入）。`is_affordable`：可负担性判定——给定一个标的，判断"如果今天新建
    /// 仓位买入它，是否至少能买够一手"，由调用方按自己的 per-winner 权重公式 +
    /// `ctx.equity` + 当日价格 + `ctx.min_tradable_shares` 算好传入（见
    /// [`affordable_at_least_one_lot`]）。本方法本身不碰任何权重/价格计算
    /// （SPEC-M21-增量.md §2.3：选择器只管选择语义）。
    ///
    /// 返回这一轮的最终持仓集合，同时原地更新内部的"建仓日"记账簿。
    pub fn select(
        &mut self,
        ranked: &[Symbol],
        params: SelectionParams,
        held: &BTreeSet<Symbol>,
        is_affordable: impl Fn(&Symbol) -> bool,
    ) -> BTreeSet<Symbol> {
        let SelectionParams {
            top_k,
            rank_buffer,
            min_hold_days,
            day_index,
        } = params;
        let rank_of: BTreeMap<&Symbol, usize> =
            ranked.iter().enumerate().map(|(i, s)| (s, i + 1)).collect();
        let exit_rank_limit = top_k + rank_buffer;

        // 1. 留任判定：SPEC-M21-增量.md §2.3——先过"是否仍受保护"这道门槛：只有
        //    "真实持仓非零"或"通过可负担性判定"，才有资格继续参与缓冲带/最短持有期
        //    的留任判断。这是本次修复的核心：以前 `entries` 只记"被 select() 选中"，
        //    不管有没有真的成交，一个被拒单、从未真正持有的标的照样天然享受缓冲带
        //    保护，永久锁死一个 top_k 名额。现在被拒单且当下也买不起的标的直接失去
        //    保护资格，让排名顺位得以递补。
        //
        //    通过这道门槛之后，"名次仍在缓冲带内" 或 "还没到最短持有期" 任一成立就
        //    留任。今天排不上名（停牌/历史不足，压根不在 `ranked` 里）的持仓标的，
        //    只有靠 min_hold_days 才能被强制留任；缓冲带判定天然要求"今天能排上名"，
        //    排不上名就无法确认"仍在缓冲带内"，这跟老版本"没数据当天广播
        //    target_weight=0"的既有语义是一致的（该标的当天本来就没法被引擎实际执行）。
        let mut retained: BTreeSet<Symbol> = BTreeSet::new();
        for (symbol, &entry_day) in &self.entries {
            let protected = held.contains(symbol) || is_affordable(symbol);
            if !protected {
                continue;
            }
            let still_in_min_hold = day_index.saturating_sub(entry_day) < min_hold_days;
            let within_buffer = rank_of.get(symbol).is_some_and(|&r| r <= exit_rank_limit);
            if still_in_min_hold || within_buffer {
                retained.insert(symbol.clone());
            }
        }

        // 2. 补位：按名次从高到低遍历候选，跳过已经留任的，也跳过买不起一手的
        //    （SPEC-M21-增量.md §2.3："不计入补位配额，不是提前截断"——继续看下一名，
        //    直到补满 top_k 或候选耗尽）。已经是真实持仓的候选不需要过可负担性这道
        //    检查——它已经被买入，不是"新建仓位"。
        let mut winners = retained.clone();
        for symbol in ranked {
            if winners.len() >= top_k {
                break;
            }
            if winners.contains(symbol) {
                continue;
            }
            if !held.contains(symbol) && !is_affordable(symbol) {
                continue;
            }
            winners.insert(symbol.clone());
        }

        // 3. 更新建仓日记账簿：留任的保留原建仓日；新入选的记为今天；被换出的整条删除。
        let mut updated = BTreeMap::new();
        for symbol in &winners {
            let entry_day = self.entries.get(symbol).copied().unwrap_or(day_index);
            updated.insert(symbol.clone(), entry_day);
        }
        self.entries = updated;

        winners
    }
}

/// 判定"新建一个仓位是否至少能买够一手"（SPEC-M21-增量.md §2.3）：`budget` 是调用方
/// 按自己的 per-winner 权重公式算出的资金预算（`ctx.equity × per_winner_weight`），
/// `price` 是当日 close（跟 `qb-engine::signals_to_orders` 把权重换算成股数时用的
/// 同一个价格字段），`min_tradable_shares` 就是 `ctx.min_tradable_shares`。
///
/// `min_tradable_shares <= 0.0`（缺省值）时恒真，不看价格——这是零回归的关键：不是
/// "算出来结果凑巧恒真"，而是结构上直接跳过判定，保证 SPEC §3 的"缺省 0.0 时全部
/// 行为与现状逐字节一致"不受任何价格数据边界情况影响。
///
/// 不是 `RankBufferSelector` 的方法：这是纯计算，选择器本身不掺和权重/价格
/// （SPEC-M21-增量.md §2.3 边界声明）。`CsMomentum`/`FactorCombo` 各自算好
/// budget/price 后调用同一份逻辑，避免两处重复实现同一条公式。
pub fn affordable_at_least_one_lot(budget: f64, price: f64, min_tradable_shares: f64) -> bool {
    if min_tradable_shares <= 0.0 {
        return true;
    }
    price > 0.0 && budget / price >= min_tradable_shares
}

#[cfg(test)]
mod tests {
    use super::*;

    fn syms(names: &[&str]) -> Vec<Symbol> {
        names.iter().map(|n| Symbol::from(*n)).collect()
    }

    /// 测试专用的 `SelectionParams` 简写构造，参数顺序跟改造前的位置参数顺序一致，
    /// 让这次重构对既有测试的 diff 只在"打包成一个值"这一层，不改测试本身的数字。
    fn sp(
        top_k: usize,
        rank_buffer: usize,
        min_hold_days: usize,
        day_index: usize,
    ) -> SelectionParams {
        SelectionParams {
            top_k,
            rank_buffer,
            min_hold_days,
            day_index,
        }
    }

    /// 这些测试的重点是缓冲带/最短持有期本身的语义，不是本次新增的可负担性判定——
    /// 传空持仓集合 + 恒真的可负担性判定，让"是否仍受保护"这道新门槛永远放行，
    /// 行为跟修复前逐字节一致。
    fn no_holdings() -> BTreeSet<Symbol> {
        BTreeSet::new()
    }
    fn always_affordable(_: &Symbol) -> bool {
        true
    }

    #[test]
    fn zero_buffer_and_zero_min_hold_matches_pure_top_k_across_multiple_rounds() {
        // 零回归的核心断言：buffer=0/min_hold=0 时，不管历史持仓是什么，输出永远等于
        // "今天的真实 top_k 排名集合"，跟这份状态机存在与否无关。
        let mut sel = RankBufferSelector::new();

        // 第 1 轮：A B C D E 排名如此，top_k=2 -> 应该是 {A,B}。
        let r1 = syms(&["A", "B", "C", "D", "E"]);
        let w1 = sel.select(&r1, sp(2, 0, 0, 0), &no_holdings(), always_affordable);
        assert_eq!(w1, ["A", "B"].iter().map(|s| Symbol::from(*s)).collect());

        // 第 2 轮：排名洗牌，A 掉到第 3，C 冲到第 1 —— buffer=0 应该立刻换成 {C, B}。
        let r2 = syms(&["C", "B", "A", "D", "E"]);
        let w2 = sel.select(&r2, sp(2, 0, 0, 1), &no_holdings(), always_affordable);
        assert_eq!(w2, ["B", "C"].iter().map(|s| Symbol::from(*s)).collect());
    }

    #[test]
    fn rank_buffer_retains_a_holding_that_drops_just_outside_top_k_but_within_buffer() {
        // top_k=2, rank_buffer=1 -> 允许留任到第 3 名。
        let mut sel = RankBufferSelector::new();
        let r1 = syms(&["A", "B", "C", "D"]);
        let w1 = sel.select(&r1, sp(2, 1, 0, 0), &no_holdings(), always_affordable); // {A, B}

        // A 掉到第 3 名（原来第 1），C 冲到第 1；B 仍第 2。
        // 名次：C=1, B=2, A=3, D=4。A 跌出 top_k=2 但仍在 top_(2+1)=3 内 -> 留任。
        let r2 = syms(&["C", "B", "A", "D"]);
        let w2 = sel.select(&r2, sp(2, 1, 0, 1), &no_holdings(), always_affordable);
        assert!(
            w2.contains(&Symbol::from("A")),
            "A 名次=3，在缓冲带 top_3 内，应该留任: {w2:?}"
        );
        assert!(w1.contains(&Symbol::from("A")));
    }

    #[test]
    fn rank_buffer_drops_a_holding_once_it_falls_outside_the_buffer() {
        let mut sel = RankBufferSelector::new();
        let r1 = syms(&["A", "B", "C", "D", "E"]);
        sel.select(&r1, sp(2, 1, 0, 0), &no_holdings(), always_affordable); // {A, B}

        // A 掉到第 4 名，超出 top_(2+1)=3 -> 应该被换出。
        let r2 = syms(&["C", "D", "E", "A", "B"]);
        let w2 = sel.select(&r2, sp(2, 1, 0, 1), &no_holdings(), always_affordable);
        assert!(
            !w2.contains(&Symbol::from("A")),
            "A 名次=4，超出缓冲带 top_3，应该被换出: {w2:?}"
        );
    }

    #[test]
    fn min_hold_days_forces_retention_even_outside_buffer() {
        // top_k=1, rank_buffer=0，但 min_hold_days=3：day_index=0 建仓的标的，第 1 天
        // （day_index=1）即使名次跌出 top_k 也不该被换出（还没满 3 个交易日）。
        let mut sel = RankBufferSelector::new();
        let r0 = syms(&["A", "B"]);
        let w0 = sel.select(&r0, sp(1, 0, 3, 0), &no_holdings(), always_affordable);
        assert_eq!(w0, [Symbol::from("A")].into_iter().collect());

        let r1 = syms(&["B", "A"]); // A 掉到第 2 名，跌出 top_1。
        let w1 = sel.select(&r1, sp(1, 0, 3, 1), &no_holdings(), always_affordable);
        assert!(
            w1.contains(&Symbol::from("A")),
            "min_hold_days=3，第 1 天不该被换出: {w1:?}"
        );

        // day_index=3：0+3<=3，min_hold 已满足，名次仍是第 2（不在 top_1），应该被换出。
        let r3 = syms(&["B", "A"]);
        let w3 = sel.select(&r3, sp(1, 0, 3, 3), &no_holdings(), always_affordable);
        assert!(
            !w3.contains(&Symbol::from("A")),
            "day_index=3 时 min_hold 已满足，应该被换出: {w3:?}"
        );
    }

    #[test]
    fn buffer_can_temporarily_exceed_top_k_and_new_entries_only_fill_remaining_slots() {
        // top_k=2, rank_buffer=2：A/B 已持仓，名次都跌出 top_2 但仍在 top_4 内 -> 都留任
        // （超编到 2 个，超过 top_k），此时不应该再补新标的进来。
        let mut sel = RankBufferSelector::new();
        let r0 = syms(&["A", "B", "C", "D"]);
        sel.select(&r0, sp(2, 2, 0, 0), &no_holdings(), always_affordable); // {A, B}

        // 名次：C=1,D=2,A=3,B=4 —— A/B 都在 top_(2+2)=4 内，全部留任 -> 已经 2 个，
        // need = 2-2 = 0，不补位，C/D 不入选（即使名次更高）。
        let r1 = syms(&["C", "D", "A", "B"]);
        let w1 = sel.select(&r1, sp(2, 2, 0, 1), &no_holdings(), always_affordable);
        assert_eq!(
            w1,
            ["A", "B"].iter().map(|s| Symbol::from(*s)).collect(),
            "留任已满 top_k，不该补新位置: {w1:?}"
        );
    }

    #[test]
    fn unranked_holding_without_min_hold_is_dropped() {
        // 持仓标的今天没有出现在 ranked 列表里（比如停牌/历史不足），且 min_hold_days=0：
        // 无法确认"仍在缓冲带内"，应该被换出（跟旧版"没数据当天广播 0" 语义一致）。
        let mut sel = RankBufferSelector::new();
        let r0 = syms(&["A", "B"]);
        sel.select(&r0, sp(1, 3, 0, 0), &no_holdings(), always_affordable); // {A}

        let r1: Vec<Symbol> = syms(&["B"]); // A 今天不在候选列表里。
        let w1 = sel.select(&r1, sp(1, 3, 0, 1), &no_holdings(), always_affordable);
        assert!(
            !w1.contains(&Symbol::from("A")),
            "A 今天排不上名且 min_hold=0，应该被换出: {w1:?}"
        );
    }

    // --- SPEC-M21-增量.md §4.2：可负担性约束的黄金测试 ---

    #[test]
    fn unaffordable_never_held_candidate_does_not_lock_a_slot_and_is_recycled() {
        // (a) 小资金+高价股场景的核心回归：top_k=1，A 排名第一但买不起（entries 里
        //     记了它，因为它在上一轮被 select() 选中——模拟"被选中但从未真正成交"），
        //     B 排名第二但买得起。旧行为：A 天然享受缓冲带保护，永久占着 top_1 唯一
        //     名额，B 永远递补不进来。新行为：A 既不是真实持仓也买不起，失去保护
        //     资格，被 B 顺位递补。
        let mut sel = RankBufferSelector::new();
        let a = Symbol::from("A");
        let b = Symbol::from("B");

        // 第 0 轮：A 排名第一且当时"可负担"，正常入选、记入 entries。
        let r0 = syms(&["A", "B"]);
        let w0 = sel.select(&r0, sp(1, 0, 0, 0), &no_holdings(), |_| true);
        assert_eq!(w0, [a.clone()].into_iter().collect());

        // 第 1 轮：A 仍然排名第一，但从未被真正买入（held 为空），且现在买不起；
        // B 排名第二、买得起。A 应该被递补掉，B 应该入选。
        let r1 = syms(&["A", "B"]);
        let w1 = sel.select(&r1, sp(1, 0, 0, 1), &no_holdings(), |s| *s == b);
        assert!(
            !w1.contains(&a),
            "A 从未真正持有且当下买不起，不该继续锁死名额: {w1:?}"
        );
        assert!(w1.contains(&b), "B 排名第二但可负担，应该顺位递补: {w1:?}");
    }

    #[test]
    fn rejected_never_filled_symbol_loses_buffer_protection() {
        // (b) 专门验证"被拒未成交标的不享受留任保护"：top_k=1, rank_buffer=5（缓冲带
        // 很宽，如果 A 享受保护，名次跌到第 2 也照样能靠缓冲带留任）。A 从未被真正
        // 持有、也买不起 -> 即使名次只跌到第 2（仍在 top_(1+5)=6 的缓冲带内），也应该
        // 被换出，因为它压根没有资格进入"留任判定"这一步。
        let mut sel = RankBufferSelector::new();
        let a = Symbol::from("A");
        let b = Symbol::from("B");

        let r0 = syms(&["A", "B"]);
        sel.select(&r0, sp(1, 5, 0, 0), &no_holdings(), |_| true); // A 入选，entries 记 A。

        let r1 = syms(&["B", "A"]); // A 掉到第 2，但仍在 rank_buffer 允许的 top_6 内。
        let w1 = sel.select(&r1, sp(1, 5, 0, 1), &no_holdings(), |s| *s != a);
        assert!(
            !w1.contains(&a),
            "A 从未真正持有且买不起，即使名次仍在缓冲带内也不该被保护: {w1:?}"
        );
        assert!(w1.contains(&b), "B 应该顶替: {w1:?}");
    }

    #[test]
    fn real_holding_is_not_forced_out_by_affordability_even_when_unaffordable_to_rebuy() {
        // (c) 已持仓标的价格涨破预算后不被强制清仓：A 是真实持仓（在 `held` 集合里），
        // 即使 is_affordable 判定它现在买不起一手新仓位，只要正常的排名/缓冲带/最短
        // 持有期判定让它留任，它就应该继续留任——可负担性只约束"新晋"候选，不强制
        // 已持仓标的退出。
        let mut sel = RankBufferSelector::new();
        let a = Symbol::from("A");

        let r0 = syms(&["A", "B"]);
        sel.select(&r0, sp(1, 0, 0, 0), &no_holdings(), |_| true); // A 首次入选。

        let held: BTreeSet<Symbol> = [a.clone()].into_iter().collect();
        // 名次不变（A 仍第一），但现在假设 A 涨破预算：is_affordable 恒假。
        let r1 = syms(&["A", "B"]);
        let w1 = sel.select(&r1, sp(1, 0, 0, 1), &held, |_| false);
        assert!(
            w1.contains(&a),
            "A 是真实持仓，即使买不起新的一手也不该被强制清仓: {w1:?}"
        );
    }

    #[test]
    fn min_tradable_shares_zero_path_ignores_affordability_closure_entirely() {
        // (d) 零回归：`affordable_at_least_one_lot` 在 `min_tradable_shares<=0.0` 时
        // 结构上直接返回 true，不看价格——这里直接验证该纯函数本身的这条捷径分支。
        assert!(affordable_at_least_one_lot(0.0, 0.0, 0.0));
        assert!(affordable_at_least_one_lot(1.0, -5.0, 0.0));
        assert!(!affordable_at_least_one_lot(50.0, 100.0, 1.0));
        assert!(affordable_at_least_one_lot(100.0, 100.0, 1.0));
    }
}
