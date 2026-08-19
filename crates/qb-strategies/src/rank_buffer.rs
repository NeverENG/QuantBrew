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
    /// 返回这一轮的最终持仓集合，同时原地更新内部的"建仓日"记账簿。
    pub fn select(
        &mut self,
        ranked: &[Symbol],
        top_k: usize,
        rank_buffer: usize,
        min_hold_days: usize,
        day_index: usize,
    ) -> BTreeSet<Symbol> {
        let rank_of: BTreeMap<&Symbol, usize> =
            ranked.iter().enumerate().map(|(i, s)| (s, i + 1)).collect();
        let exit_rank_limit = top_k + rank_buffer;

        // 1. 留任判定：对每个当前持仓标的，"名次仍在缓冲带内" 或 "还没到最短持有期"
        //    任一成立就留任。今天排不上名（停牌/历史不足，压根不在 `ranked` 里）的
        //    持仓标的，只有靠 min_hold_days 才能被强制留任；缓冲带判定天然要求"今天
        //    能排上名"，排不上名就无法确认"仍在缓冲带内"，这跟老版本"没数据当天广播
        //    target_weight=0"的既有语义是一致的（该标的当天本来就没法被引擎实际执行）。
        let mut retained: BTreeSet<Symbol> = BTreeSet::new();
        for (symbol, &entry_day) in &self.entries {
            let still_in_min_hold = day_index.saturating_sub(entry_day) < min_hold_days;
            let within_buffer = rank_of.get(symbol).is_some_and(|&r| r <= exit_rank_limit);
            if still_in_min_hold || within_buffer {
                retained.insert(symbol.clone());
            }
        }

        // 2. 补位：按名次从高到低，跳过已经留任的，补到满 top_k 为止。
        let need = top_k.saturating_sub(retained.len());
        let new_entries: Vec<Symbol> = ranked
            .iter()
            .filter(|s| !retained.contains(*s))
            .take(need)
            .cloned()
            .collect();

        let mut winners = retained.clone();
        winners.extend(new_entries.iter().cloned());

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

#[cfg(test)]
mod tests {
    use super::*;

    fn syms(names: &[&str]) -> Vec<Symbol> {
        names.iter().map(|n| Symbol::from(*n)).collect()
    }

    #[test]
    fn zero_buffer_and_zero_min_hold_matches_pure_top_k_across_multiple_rounds() {
        // 零回归的核心断言：buffer=0/min_hold=0 时，不管历史持仓是什么，输出永远等于
        // "今天的真实 top_k 排名集合"，跟这份状态机存在与否无关。
        let mut sel = RankBufferSelector::new();

        // 第 1 轮：A B C D E 排名如此，top_k=2 -> 应该是 {A,B}。
        let r1 = syms(&["A", "B", "C", "D", "E"]);
        let w1 = sel.select(&r1, 2, 0, 0, 0);
        assert_eq!(w1, ["A", "B"].iter().map(|s| Symbol::from(*s)).collect());

        // 第 2 轮：排名洗牌，A 掉到第 3，C 冲到第 1 —— buffer=0 应该立刻换成 {C, B}。
        let r2 = syms(&["C", "B", "A", "D", "E"]);
        let w2 = sel.select(&r2, 2, 0, 0, 1);
        assert_eq!(w2, ["B", "C"].iter().map(|s| Symbol::from(*s)).collect());
    }

    #[test]
    fn rank_buffer_retains_a_holding_that_drops_just_outside_top_k_but_within_buffer() {
        // top_k=2, rank_buffer=1 -> 允许留任到第 3 名。
        let mut sel = RankBufferSelector::new();
        let r1 = syms(&["A", "B", "C", "D"]);
        let w1 = sel.select(&r1, 2, 1, 0, 0); // {A, B}

        // A 掉到第 3 名（原来第 1），C 冲到第 1；B 仍第 2。
        // 名次：C=1, B=2, A=3, D=4。A 跌出 top_k=2 但仍在 top_(2+1)=3 内 -> 留任。
        let r2 = syms(&["C", "B", "A", "D"]);
        let w2 = sel.select(&r2, 2, 1, 0, 1);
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
        sel.select(&r1, 2, 1, 0, 0); // {A, B}

        // A 掉到第 4 名，超出 top_(2+1)=3 -> 应该被换出。
        let r2 = syms(&["C", "D", "E", "A", "B"]);
        let w2 = sel.select(&r2, 2, 1, 0, 1);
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
        let w0 = sel.select(&r0, 1, 0, 3, 0);
        assert_eq!(w0, [Symbol::from("A")].into_iter().collect());

        let r1 = syms(&["B", "A"]); // A 掉到第 2 名，跌出 top_1。
        let w1 = sel.select(&r1, 1, 0, 3, 1);
        assert!(
            w1.contains(&Symbol::from("A")),
            "min_hold_days=3，第 1 天不该被换出: {w1:?}"
        );

        // day_index=3：0+3<=3，min_hold 已满足，名次仍是第 2（不在 top_1），应该被换出。
        let r3 = syms(&["B", "A"]);
        let w3 = sel.select(&r3, 1, 0, 3, 3);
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
        sel.select(&r0, 2, 2, 0, 0); // {A, B}

        // 名次：C=1,D=2,A=3,B=4 —— A/B 都在 top_(2+2)=4 内，全部留任 -> 已经 2 个，
        // need = 2-2 = 0，不补位，C/D 不入选（即使名次更高）。
        let r1 = syms(&["C", "D", "A", "B"]);
        let w1 = sel.select(&r1, 2, 2, 0, 1);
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
        sel.select(&r0, 1, 3, 0, 0); // {A}

        let r1: Vec<Symbol> = syms(&["B"]); // A 今天不在候选列表里。
        let w1 = sel.select(&r1, 1, 3, 0, 1);
        assert!(
            !w1.contains(&Symbol::from("A")),
            "A 今天排不上名且 min_hold=0，应该被换出: {w1:?}"
        );
    }
}
