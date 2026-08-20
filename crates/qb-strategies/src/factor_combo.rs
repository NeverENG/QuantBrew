use std::collections::{BTreeMap, BTreeSet};

use qb_core::{
    ConfigError, Ctx, FactorContribution, RebalanceAttribution, Signal, Strategy, Symbol,
};

use crate::factors::{FactorKind, FactorState};
use crate::rank_buffer::{RankBufferSelector, SelectionParams, affordable_at_least_one_lot};
use crate::sizing::{SizingKind, SizingSpec, allocate, parse_sizing_kind};
use crate::validate::{FactorSpec as ValidateFactorSpec, validate_factor_combo};

/// 配置里的一份因子条目（对外公开的构造参数形状，qb-cli 从 `[[strategy.factors]]`
/// 解析出同名字段后原样传进来）。
#[derive(Debug, Clone)]
pub struct FactorSpec {
    pub name: String,
    pub lookback: usize,
    pub weight: f64,
}

/// 内部规整后的因子条目：`name` 已解析成 [`FactorKind`]，避免每次打分都重新 match 字符串；
/// 原始 `name` 字符串仍然保留（`kind.name()` 本可以反推，但 SPEC-M9-增量.md §2 的归因
/// 记录直接用配置里写的名字更直白，两者理论上恒等，保留原字符串只是少一次转换）。
#[derive(Debug, Clone)]
struct FactorEntry {
    name: String,
    kind: FactorKind,
    lookback: usize,
    weight: f64,
}

/// 截面因子组合策略（SPEC-M5-增量.md §2）：配置驱动的多因子线性组合选股，是"路线A.5
/// 配置化因子层"的落地——因子怎么算（`qb_strategies::factors`）仍是审过的 Rust 代码，
/// "用哪些因子、怎么配权"变成纯配置（`Vec<FactorSpec>`），不用为每种因子组合新写一个
/// 策略结构体。
///
/// 语义（每 `rebalance_days` 个交易日收盘触发一次再平衡）：
/// 1. 对每个"当日有 bar 且所有因子历史都充足"的标的，计算各因子原始分。
/// 2. 每个因子在当日截面上做 z-score 标准化（均值 0、方差 1，ddof=1，与
///    `qb_report::compute_metrics` 的样本标准差口径一致；截面 n<2 或方差为 0 时该因子
///    当日全体记 0）。
/// 3. 综合分 = Σ 因子权重 × z 分，按综合分降序取前 `top_k`，其余记 0；并列用 Symbol
///    字典序打破（确定性）。
/// 4. 全池广播（池 = 曾经出现过 bar 的标的集合，语义与 `CsMomentum` 完全一致）。
///
/// **因子权重不要求归一**（SPEC §2）：z 分组合下只有权重之间的*比例*有意义（决定各因子
/// 对综合分的相对贡献），绝对值本身没有意义——`momentum:0.6, reversal:0.4` 和
/// `momentum:6, reversal:4` 产出完全相同的排名。负权重合法，表示该因子反向贡献综合分。
#[derive(Debug)]
pub struct FactorCombo {
    factors: Vec<FactorEntry>,
    top_k: usize,
    rebalance_days: usize,
    weight: f64,
    /// SPEC-M9-增量.md §1：排名缓冲带宽度，默认 0（现行为，零回归）。
    rank_buffer: usize,
    /// SPEC-M9-增量.md §1：新建仓位最短持有交易日数，默认 0（不限制）。
    min_hold_days: usize,
    day_index: usize,
    /// `states[i]` 是第 i 个因子对每个标的的增量状态；由于每次 `push` 都同步更新全部
    /// 因子，`states[i].keys()` 在任意时刻对所有 i 都是同一个集合，取 `states[0]` 的
    /// key 集合即为"曾经出现过 bar 的标的池"（与 `CsMomentum::history` 语义一致）。
    states: Vec<BTreeMap<Symbol, FactorState>>,
    selector: RankBufferSelector,
    /// SPEC-M9-增量.md §2：全程累积的因子归因记录，`Strategy::attribution()` 在回测
    /// 结束后整体取出（见该 trait 方法的文档）。只在真正入选（top_k 名单内）的标的上
    /// 记录——候选池可能很大，只记入选的能把数据量控制在跟"实际持仓变化"同一个量级。
    attribution_log: Vec<RebalanceAttribution>,
    /// SPEC-M23-增量.md §1：仓位算法种类，缺省 `EqualWeight`（零回归）。
    sizing: SizingKind,
    /// 仅当 `sizing` 是 `InverseVolatility` 时才会被推入/查询，语义与
    /// `CsMomentum::vol_states` 完全一致（含"为什么跟 `states` 分开维护"的理由，见该
    /// 字段文档）——`states` 里每个因子各自的 `lookback` 是因子自己的窗口，跟 sizing
    /// 自己的波动率窗口是独立的配置。
    vol_states: BTreeMap<Symbol, FactorState>,
}

impl FactorCombo {
    /// 校验失败返回结构化 [`ConfigError`]，不 panic（SPEC-M5-增量.md §2）。
    /// `rank_buffer`/`min_hold_days` 不需要额外校验（同 `CsMomentum::new`，两者都是
    /// `usize`，0 是合法且是缺省值，没有规定的上界）。`sizing`（SPEC-M23-增量.md §1）
    /// 校验见 [`crate::sizing::parse_sizing_kind`]。
    pub fn new(
        factors: Vec<FactorSpec>,
        top_k: usize,
        rebalance_days: usize,
        weight: f64,
        rank_buffer: usize,
        min_hold_days: usize,
        sizing: SizingSpec,
    ) -> Result<Self, ConfigError> {
        let validate_specs: Vec<ValidateFactorSpec> = factors
            .iter()
            .map(|f| ValidateFactorSpec {
                name: f.name.clone(),
                lookback: f.lookback,
                weight: f.weight,
            })
            .collect();
        validate_factor_combo(&validate_specs, top_k, rebalance_days, weight)?;
        let sizing = parse_sizing_kind(&sizing)?;

        let entries: Vec<FactorEntry> = factors
            .into_iter()
            .map(|f| FactorEntry {
                kind: FactorKind::parse(&f.name).expect("validate_factor_combo 已确认 name 合法"),
                name: f.name,
                lookback: f.lookback,
                weight: f.weight,
            })
            .collect();
        let states = entries.iter().map(|_| BTreeMap::new()).collect();

        Ok(FactorCombo {
            factors: entries,
            top_k,
            rebalance_days,
            weight,
            rank_buffer,
            min_hold_days,
            day_index: 0,
            states,
            selector: RankBufferSelector::new(),
            attribution_log: Vec::new(),
            sizing,
            vol_states: BTreeMap::new(),
        })
    }
}

/// 截面 z-score：均值 0、方差 1（样本方差 ddof=1）。`n<2` 或方差为 0 时全体记 0
/// （SPEC-M5-增量.md §2，两种情况都是"这个因子在今天的截面上没有区分度"）。
fn z_scores(values: &[f64]) -> Vec<f64> {
    let n = values.len();
    if n < 2 {
        return vec![0.0; n];
    }
    let mean = values.iter().sum::<f64>() / n as f64;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n as f64 - 1.0);
    let std_dev = var.max(0.0).sqrt();
    if std_dev < 1e-12 {
        return vec![0.0; n];
    }
    values.iter().map(|v| (v - mean) / std_dev).collect()
}

impl Strategy for FactorCombo {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        // 1. 更新每个因子对每个"当日有 bar"标的的增量状态——停牌日原地不动
        //    （语义与 CsMomentum::History::push 完全一致，见该文件的注释）。
        for symbol in ctx.bars.keys() {
            let adj_close = ctx.adj_close(symbol).unwrap_or(0.0);
            let amount = ctx.amount(symbol).unwrap_or(0.0);
            for (i, entry) in self.factors.iter().enumerate() {
                self.states[i]
                    .entry(symbol.clone())
                    .or_insert_with(|| FactorState::new(entry.lookback))
                    .push(adj_close, amount);
            }
        }

        // 1.5. SPEC-M23-增量.md §1：同 `CsMomentum` 的对应步骤（见该文件注释）——只在
        //    `sizing` 是 `InverseVolatility` 时维护这份独立的波动率窗口。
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

        // 2. 候选集合：当日有 bar 且所有因子历史都充足的标的，各自算出因子原始分向量。
        let mut candidates: Vec<(Symbol, Vec<f64>)> = Vec::new();
        for symbol in ctx.bars.keys() {
            let mut scores = Vec::with_capacity(self.factors.len());
            let mut all_defined = true;
            for (i, entry) in self.factors.iter().enumerate() {
                match self.states[i].get(symbol).and_then(|s| s.score(entry.kind)) {
                    Some(sc) => scores.push(sc),
                    None => {
                        all_defined = false;
                        break;
                    }
                }
            }
            if all_defined {
                candidates.push((symbol.clone(), scores));
            }
        }

        // 3. 每个因子在候选截面上做 z-score，再按因子权重线性合成综合分。`z_by_factor`
        //    留到排序之后也要用（SPEC-M9-增量.md §2 的归因记录：入选标的各因子的 z 分
        //    与加权贡献），所以不像 M5 版本那样只在这个 if 块内部临时用一下就丢弃。
        let n_factors = self.factors.len();
        let mut z_by_factor: Vec<Vec<f64>> = vec![Vec::new(); n_factors];
        let mut composite: BTreeMap<Symbol, f64> = BTreeMap::new();
        if !candidates.is_empty() {
            for i in 0..n_factors {
                let raw: Vec<f64> = candidates.iter().map(|(_, scores)| scores[i]).collect();
                z_by_factor[i] = z_scores(&raw);
            }
            for (ci, (symbol, _)) in candidates.iter().enumerate() {
                let sum: f64 = (0..n_factors)
                    .map(|i| self.factors[i].weight * z_by_factor[i][ci])
                    .sum();
                composite.insert(symbol.clone(), sum);
            }
        }

        // 4. 排序：综合分降序，并列（含浮点完全相等）用 Symbol 字典序打破——确定性要求，
        //    与 CsMomentum 完全同一条规则。
        let mut scored: Vec<(Symbol, f64)> = composite.into_iter().collect();
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });

        // 4.5. SPEC-M9-增量.md §1：排名缓冲带 + 最短持有期，逻辑跟 CsMomentum 完全共享
        //    （`rank_buffer::RankBufferSelector`），`rank_buffer=0`/`min_hold_days=0` 时
        //    恒等于"今天真实的 top_k 排名集合"（零回归，见该模块的测试）。
        //
        //    SPEC-M21-增量.md §2.3：可负担性约束，接线方式跟 CsMomentum 完全一致——
        //    `held` 是真实持仓（真实份额 > EPS），`is_affordable` 用 per-winner 预算 +
        //    当日 close 判断新建一手是否够，两处调用同一份 `affordable_at_least_one_lot`
        //    公式，避免重复实现。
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

        // 4.6. SPEC-M9-增量.md §2：只给真正入选（在 winners 里）的标的记因子归因——
        //    候选池可能远大于 top_k，只记入选的能把数据量控制住。`candidates`/
        //    `z_by_factor` 是同一份索引对齐的数据（`ci` 同时索引两者），直接按下标查。
        for (ci, (symbol, _)) in candidates.iter().enumerate() {
            if !winners.contains(symbol) {
                continue;
            }
            for (i, entry) in self.factors.iter().enumerate() {
                let z = z_by_factor[i][ci];
                self.attribution_log.push(RebalanceAttribution {
                    date: ctx.date,
                    symbol: symbol.clone(),
                    factor_name: entry.name.clone(),
                    contribution: FactorContribution {
                        weighted_contribution: entry.weight * z,
                        z_score: z,
                    },
                });
            }
        }

        // 4.7. SPEC-M23-增量.md §2：把 `weight` 分给 winners，跟 `CsMomentum` 完全同一份
        //    `sizing::allocate` 调用（可负担性判定已在上面 4.5 步完成，winners 已敲定，
        //    这里只是选择结束后的广播权重计算，见 SPEC §3 的显式禁止条款/`CsMomentum`
        //    对应位置的注释）。
        let ranked_with_vol: Vec<(Symbol, Option<f64>)> = winners
            .iter()
            .map(|s| {
                let vol = self.vol_states.get(s).and_then(|st| st.realized_vol());
                (s.clone(), vol)
            })
            .collect();
        let weights = allocate(self.sizing, &ranked_with_vol, self.weight, self.top_k);

        // 5. 全池广播：池 = states[0] 的 key 集合（曾经出现过 bar 的标的），语义与
        //    CsMomentum 的"全池广播"完全一致（见该文件注释）。
        self.states[0]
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
        "factor_combo"
    }

    /// SPEC-M9-增量.md §2：整段回测累积的因子归因记录。`Engine::run` 在回测结束后
    /// 调用且只调用一次；这里克隆一份返回（`Strategy::attribution` 签名是 `&self`，
    /// 拿不走内部状态的所有权）。
    fn attribution(&self) -> Vec<qb_core::RebalanceAttribution> {
        self.attribution_log.clone()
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

    /// 同 `bar`，但 `amount` 可自定义——SPEC-M27-增量.md §1.2（`amihud_illiq`）测试专用
    /// （其余因子都不关心 amount，`bar()` 的固定 1000.0 已经够用）。
    fn bar_with_amount(close: f64, amount: f64) -> Bar {
        Bar {
            amount,
            ..bar(close)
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
        let err = FactorCombo::new(vec![], 3, 20, 0.95, 0, 0, SizingSpec::default()).unwrap_err();
        assert_eq!(err.field, "factors");
    }

    #[test]
    fn zero_variance_cross_section_zeros_that_factor_but_still_breaks_ties_lexicographically() {
        // 三个标的的动量分完全相同（方差=0）：该因子当天全体记 0 -> 综合分全为 0 ->
        // 排序退化为纯字典序打破平局，AAA < BBB < CCC，top_k=2 应选 AAA/BBB。
        let mut strat = FactorCombo::new(
            vec![FactorSpec {
                name: "momentum".to_string(),
                lookback: 2,
                weight: 1.0,
            }],
            2,
            1,
            1.0,
            0,
            0,
            SizingSpec::default(),
        )
        .unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb, ccc) = (
            Symbol::from("AAA"),
            Symbol::from("BBB"),
            Symbol::from("CCC"),
        );
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        // lookback=2 需要 3 个点(t、t-1、t-2)才有动量分——d0/d1 铺垫历史，d2 才真正打分。
        let mut bars0 = BTreeMap::new();
        for s in [&aaa, &bbb, &ccc] {
            bars0.insert(s.clone(), bar(10.0));
        }
        strat.on_session_close(&ctx_for(d0, &bars0, &portfolio));

        let d1 = d0 + chrono::Days::new(1);
        let mut bars1 = BTreeMap::new();
        for s in [&aaa, &bbb, &ccc] {
            bars1.insert(s.clone(), bar(10.0));
        }
        strat.on_session_close(&ctx_for(d1, &bars1, &portfolio));

        let d2 = d1 + chrono::Days::new(1);
        let mut bars2 = BTreeMap::new();
        for s in [&aaa, &bbb, &ccc] {
            bars2.insert(s.clone(), bar(11.0)); // 三者涨幅完全相同(+10%)
        }
        let sigs = strat.on_session_close(&ctx_for(d2, &bars2, &portfolio));

        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert!(
            (by_symbol[&aaa] - 0.5).abs() < 1e-9,
            "字典序最小的 AAA 应入选"
        );
        assert!(
            (by_symbol[&bbb] - 0.5).abs() < 1e-9,
            "字典序次小的 BBB 应入选"
        );
        assert_eq!(
            by_symbol[&ccc], 0.0,
            "CCC 字典序最大，n=3>top_k=2，不应入选"
        );
    }

    #[test]
    fn single_candidate_cross_section_has_zero_variance_and_still_selects_it() {
        // n=1 的候选截面：z_scores 对 n<2 直接返回 0，综合分为 0，但 top_k=1 时唯一的
        // 候选仍然应该入选（"分数是 0"不代表"不入选"，只是这个因子当天没有区分度）。
        // lookback=2 需要 3 个点才有动量分，d0/d1 铺垫历史，d2 才真正打分。
        let mut strat = FactorCombo::new(
            vec![FactorSpec {
                name: "momentum".to_string(),
                lookback: 2,
                weight: 1.0,
            }],
            1,
            1,
            0.8,
            0,
            0,
            SizingSpec::default(),
        )
        .unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let aaa = Symbol::from("AAA");
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut bars0 = BTreeMap::new();
        bars0.insert(aaa.clone(), bar(10.0));
        strat.on_session_close(&ctx_for(d0, &bars0, &portfolio));

        let d1 = d0 + chrono::Days::new(1);
        let mut bars1 = BTreeMap::new();
        bars1.insert(aaa.clone(), bar(10.0));
        strat.on_session_close(&ctx_for(d1, &bars1, &portfolio));

        let d2 = d1 + chrono::Days::new(1);
        let mut bars2 = BTreeMap::new();
        bars2.insert(aaa.clone(), bar(12.0));
        let sigs = strat.on_session_close(&ctx_for(d2, &bars2, &portfolio));

        assert_eq!(sigs.len(), 1);
        assert!((sigs[0].target_weight - 0.8).abs() < 1e-9);
    }

    #[test]
    fn multi_factor_combination_ranks_by_weighted_composite_score() {
        // 两个因子：momentum(权重0.5) + reversal(权重0.5)，lookback=2。
        // AAA: +20%（动量赢，反转输）；BBB: -10%（动量输，反转赢）；权重相同时综合分
        // 应该打平——用这个场景验证"z 分按权重线性合成"而不是任选一个因子。
        let mut strat = FactorCombo::new(
            vec![
                FactorSpec {
                    name: "momentum".to_string(),
                    lookback: 2,
                    weight: 0.5,
                },
                FactorSpec {
                    name: "reversal".to_string(),
                    lookback: 2,
                    weight: 0.5,
                },
            ],
            1,
            1,
            1.0,
            0,
            0,
            SizingSpec::default(),
        )
        .unwrap();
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
        bars2.insert(aaa.clone(), bar(12.0)); // +20%
        bars2.insert(bbb.clone(), bar(9.0)); // -10%
        let sigs = strat.on_session_close(&ctx_for(d2, &bars2, &portfolio));

        // reversal 的原始分恒等于 momentum 原始分的负数（同一组 raw 值取反）。z-score
        // 对"整组取反"是奇函数（均值跟着取反、标准差不变），所以 z_rev[s] = -z_mom[s]
        // 对每个候选 s 都成立，不管具体数值是多少。于是
        // composite[s] = 0.5*z_mom[s] + 0.5*z_rev[s] = 0.5*z_mom[s] - 0.5*z_mom[s] = 0，
        // AAA 和 BBB 的综合分都精确为 0 -> 打破平局用字典序 -> top_k=1 应选 AAA。
        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert!(
            (by_symbol[&aaa] - 1.0).abs() < 1e-9,
            "综合分打平，字典序更小的 AAA 应入选"
        );
        assert_eq!(by_symbol[&bbb], 0.0);
    }

    #[test]
    fn history_insufficient_symbols_are_excluded_from_ranking_but_still_broadcast() {
        let mut strat = FactorCombo::new(
            vec![FactorSpec {
                name: "momentum".to_string(),
                lookback: 2,
                weight: 1.0,
            }],
            1,
            1,
            1.0,
            0,
            0,
            SizingSpec::default(),
        )
        .unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let aaa = Symbol::from("AAA");
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
        let mut bars0 = BTreeMap::new();
        bars0.insert(aaa.clone(), bar(10.0));
        let sigs = strat.on_session_close(&ctx_for(d0, &bars0, &portfolio));
        assert_eq!(sigs.len(), 1);
        assert_eq!(
            sigs[0].target_weight, 0.0,
            "历史只有 1 个点，不足 lookback+1=3，不应入选"
        );
    }

    /// SPEC-M8-增量.md §1 冒烟测试："zscore 因子进注册表后 FactorCombo 自动可用"——
    /// 这条测试本身就是"注册表架构红利真实成立"的证据：`FactorCombo` 的代码（本文件）
    /// 没有为 `zscore` 加任何一行新分支，只要 `FactorKind::parse("zscore")` 认得这个
    /// 名字（factors.rs 里加的），配置层就能直接用。
    #[test]
    fn factor_combo_with_zscore_factor_runs_and_ranks_by_deviation() {
        let mut strat = FactorCombo::new(
            vec![FactorSpec {
                name: "zscore".to_string(),
                lookback: 5,
                weight: 1.0,
            }],
            1,
            1,
            1.0,
            0,
            0,
            SizingSpec::default(),
        )
        .unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb) = (Symbol::from("AAA"), Symbol::from("BBB"));
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        // 铺垫 5 天历史：AAA 恒定在 10（z 分恒为 0/无定义），BBB 也恒定在 10——两者
        // 目前完全对称，只是让 zscore 的窗口先填满。
        let mut d = d0;
        for _ in 0..4 {
            let mut bars = BTreeMap::new();
            bars.insert(aaa.clone(), bar(10.0));
            bars.insert(bbb.clone(), bar(10.0));
            strat.on_session_close(&ctx_for(d, &bars, &portfolio));
            d = d + chrono::Days::new(1);
        }
        // 第 5 天：AAA 继续在 10（z≈0，"没有偏离"）；BBB 跳到 20（z 正且很大，"强烈
        // 偏离均值"）。综合分（这里权重=1.0，直接是标准化后的 z 分）应该让 BBB 排在前面
        // ——zscore 本身是"偏离程度"，不像 momentum 那样有方向性的"越正越好"，这里只是
        // 验证"z 分较大的的确排在前面"这个最基本的排序行为，不是验证 MeanReversion
        // 的择时语义（那是 mean_reversion.rs 的黄金测试的职责）。
        let mut bars = BTreeMap::new();
        bars.insert(aaa.clone(), bar(10.0));
        bars.insert(bbb.clone(), bar(20.0));
        let sigs = strat.on_session_close(&ctx_for(d, &bars, &portfolio));

        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert_eq!(by_symbol.len(), 2, "两个标的都应该在信号里出现（全池广播）");
        assert!(
            (by_symbol[&bbb] - 1.0).abs() < 1e-9,
            "BBB 的 z 分明显更大，top_k=1 应选中它: {by_symbol:?}"
        );
        assert_eq!(by_symbol[&aaa], 0.0, "AAA 未入选应记 0");
    }

    /// SPEC-M9-增量.md §1：`FactorCombo` 自己也要接入 `rank_buffer`——这是跟
    /// `CsMomentum` 完全独立的一份接线（`RankBufferSelector::select` 的调用点不同），
    /// 必须单独验证，不能只靠共享模块本身的测试。用单因子 momentum（权重=1.0，z-score
    /// 是原始动量分的单调仿射变换，不改变排序），复用 `cs_momentum.rs` 黄金测试同一份
    /// 价格路径：day2 A 第一、day3 B 冲到第一但 A 仍在 top_(1+1)=2 内应该留任、day4 A
    /// 跌到第三被换出。
    #[test]
    fn rank_buffer_is_wired_into_factor_combo_too() {
        let mut strat = FactorCombo::new(
            vec![FactorSpec {
                name: "momentum".to_string(),
                lookback: 2,
                weight: 1.0,
            }],
            1,
            1,
            1.0,
            1,
            0,
            SizingSpec::default(),
        )
        .unwrap();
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

        assert_eq!(day_signals[2][&aaa], 1.0, "day2: A 排名第一应该建仓");
        assert_eq!(
            day_signals[3][&aaa], 1.0,
            "day3: A 跌到第 2 名但仍在 rank_buffer 的 top_2 内，不应该被换出"
        );
        assert_eq!(
            day_signals[3][&bbb], 0.0,
            "day3: B 虽排名第一，但 A 还占着缓冲带内的位置，不应该被换入"
        );
        assert_eq!(
            day_signals[4][&aaa], 0.0,
            "day4: A 跌到第 3，超出 top_2，应该被换出"
        );
        assert_eq!(day_signals[4][&ccc], 1.0, "day4: 排名第一的 C 应该被换入");
    }

    /// SPEC-M9-增量.md §2：因子归因记录——两个因子（momentum 权重 0.6、reversal 权重
    /// 0.4），单标的、单次再平衡，手算每个因子的 z 分与加权贡献，核对
    /// `Strategy::attribution()` 吐出来的记录跟手算一致，而不仅仅是"非空"。
    #[test]
    fn attribution_records_each_factor_z_score_and_weighted_contribution_for_winners() {
        let mut strat = FactorCombo::new(
            vec![
                FactorSpec {
                    name: "momentum".to_string(),
                    lookback: 2,
                    weight: 0.6,
                },
                FactorSpec {
                    name: "reversal".to_string(),
                    lookback: 2,
                    weight: 0.4,
                },
            ],
            1,
            1,
            1.0,
            0,
            0,
            SizingSpec::default(),
        )
        .unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb) = (Symbol::from("AAA"), Symbol::from("BBB"));
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        // 铺垫两天历史（lookback=2 需要 3 个点才能打分）。
        for i in 0..2 {
            let date = d0 + chrono::Days::new(i);
            let mut bars = BTreeMap::new();
            bars.insert(aaa.clone(), bar(10.0));
            bars.insert(bbb.clone(), bar(10.0));
            strat.on_session_close(&ctx_for(date, &bars, &portfolio));
        }
        // 第 3 天：AAA 涨 20%（momentum=+0.2），BBB 跌 10%（momentum=-0.1）。
        // 两个候选的动量分：[0.2, -0.1] -> 均值=0.05，样本方差(ddof=1)=((0.15)^2+(0.15)^2)/1=0.045，
        // std=√0.045≈0.21213。z_mom(AAA)=(0.2-0.05)/0.21213≈0.70711，z_mom(BBB)=-0.70711。
        // reversal 是 momentum 的相反数：reversal 原始分 = [-0.2, 0.1] -> 均值=-0.05，
        // 方差同上，std 同上。z_rev(AAA)=(-0.2-(-0.05))/0.21213≈-0.70711，z_rev(BBB)=+0.70711。
        let date2 = d0 + chrono::Days::new(2);
        let mut bars2 = BTreeMap::new();
        bars2.insert(aaa.clone(), bar(12.0));
        bars2.insert(bbb.clone(), bar(9.0));
        let sigs = strat.on_session_close(&ctx_for(date2, &bars2, &portfolio));

        // 综合分：AAA = 0.6*0.70711 + 0.4*(-0.70711) = 0.2*0.70711 ≈ 0.14142；
        // BBB = 0.6*(-0.70711) + 0.4*0.70711 = -0.14142 -> top_k=1 应选 AAA。
        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert_eq!(by_symbol[&aaa], 1.0, "AAA 综合分更高，应该入选");
        assert_eq!(by_symbol[&bbb], 0.0);

        let attribution = strat.attribution();
        // 只有入选的 AAA 应该被记录，BBB 不应该出现在归因日志里；AAA 应该有两条记录
        // （momentum 一条、reversal 一条）。
        assert!(
            attribution.iter().all(|a| a.symbol == aaa),
            "只有入选的 AAA 才应该出现在归因记录里: {attribution:?}"
        );
        assert_eq!(
            attribution.len(),
            2,
            "AAA 应该有 momentum/reversal 各一条记录: {attribution:?}"
        );

        let mom = attribution
            .iter()
            .find(|a| a.factor_name == "momentum")
            .expect("应该有 momentum 归因");
        let rev = attribution
            .iter()
            .find(|a| a.factor_name == "reversal")
            .expect("应该有 reversal 归因");

        let expected_z = 0.5_f64.sqrt(); // 1/√2 ≈ 0.70711
        assert!(
            (mom.contribution.z_score - expected_z).abs() < 1e-6,
            "momentum z 分手算应为 +1/√2: {mom:?}"
        );
        assert!(
            (rev.contribution.z_score - (-expected_z)).abs() < 1e-6,
            "reversal z 分手算应为 -1/√2: {rev:?}"
        );
        assert!(
            (mom.contribution.weighted_contribution - 0.6 * expected_z).abs() < 1e-6,
            "momentum 加权贡献应为 weight(0.6)×z: {mom:?}"
        );
        assert!(
            (rev.contribution.weighted_contribution - 0.4 * (-expected_z)).abs() < 1e-6,
            "reversal 加权贡献应为 weight(0.4)×z: {rev:?}"
        );
        assert_eq!(mom.date, date2);
    }

    #[test]
    fn attribution_is_empty_when_no_rebalance_has_happened_yet() {
        let strat = FactorCombo::new(
            vec![FactorSpec {
                name: "momentum".to_string(),
                lookback: 2,
                weight: 1.0,
            }],
            1,
            1,
            1.0,
            0,
            0,
            SizingSpec::default(),
        )
        .unwrap();
        assert!(
            strat.attribution().is_empty(),
            "还没跑过一天，归因记录应该是空的"
        );
    }

    /// SPEC-M23-增量.md §1：`sizing` 在 `FactorCombo` 里是跟 `CsMomentum` 完全独立的一份
    /// 接线（各自的 `vol_states` 字段/更新循环/`allocate` 调用点），必须单独验证——
    /// 不能只靠 `sizing.rs`/`cs_momentum.rs` 的测试就假设这里也接对了（同
    /// `rank_buffer_is_wired_into_factor_combo_too` 的先例理由，见该测试文档）。
    /// 价格路径复用 `cs_momentum.rs::affordability_decision_...` 已经验证过的
    /// LOWVOL/HIVOL 数值（已实现波动率相差约 4 个数量级），单因子 momentum（权重=1.0，
    /// z-score 是原始动量分的单调仿射变换，不改变排序，两者都能正常入选 top_k=2）。
    #[test]
    fn sizing_inverse_volatility_is_wired_into_factor_combo_independently_of_cs_momentum() {
        let equity = 1_000_000.0;
        let top_k = 2;
        let weight = 1.0;

        let mut strat = FactorCombo::new(
            vec![FactorSpec {
                name: "momentum".to_string(),
                lookback: 2,
                weight: 1.0,
            }],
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

        let lowvol_prices = [100.0, 100.01, 100.02, 100.01, 100.02, 100.03];
        let hivol_prices = [100.0, 150.0, 80.0, 160.0, 70.0, 200.0];
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

        let mut sigs = Vec::new();
        for i in 0..6 {
            let date = d0 + chrono::Days::new(i as u64);
            let mut bars = BTreeMap::new();
            bars.insert(lowvol.clone(), bar(lowvol_prices[i]));
            bars.insert(hivol.clone(), bar(hivol_prices[i]));
            sigs = strat.on_session_close(&ctx_for(date, &bars, &portfolio));
        }

        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();

        let equal_share = weight / top_k as f64;
        assert!(
            by_symbol[&lowvol] > 0.0 && by_symbol[&hivol] > 0.0,
            "{by_symbol:?}"
        );
        assert!(
            by_symbol[&hivol] < equal_share,
            "HIVOL 波动率远高于 LOWVOL，最终权重应远低于等权份额: {by_symbol:?}"
        );
        assert!(
            by_symbol[&lowvol] > equal_share,
            "LOWVOL 波动率远低于 HIVOL，最终权重应远高于等权份额: {by_symbol:?}"
        );
    }

    /// SPEC-M27-增量.md §1.2：`Bar.amount` 首次被因子使用——这条测试钉住"`ctx.amount()`
    /// 真的从 `FactorCombo::on_session_close` 流进了 `FactorState::push()`"，不能只靠
    /// `factors.rs` 里 `FactorState` 自己的单元测试（那些直接手调 `push(v, amount)`，
    /// 测不出 `FactorCombo` 这一层有没有正确接线）就默认接对了——跟
    /// `rank_buffer_is_wired_into_factor_combo_too`/
    /// `sizing_inverse_volatility_is_wired_into_factor_combo_independently_of_cs_momentum`
    /// 同一条先例理由（各自见其文档）。
    ///
    /// 两个标的价格路径完全相同（收益率序列逐日恒等），只有 `amount` 常量不同：
    /// `amihud_illiq` 分数 = mean(|r|/amount)，同样的 |r| 下 amount 越小分数越高
    /// （越不流动）。第一轮 AAA 低 amount 应该胜出；第二轮互换 amount 后改成 BBB
    /// 胜出——两轮都做是为了排除"AAA 字典序恰好更小，胜出只是巧合"这个假阳性
    /// （如果 amount 根本没接进去，两组分数会因为价格路径相同而恒等，两轮都会退化
    /// 成字典序打破平局，永远选 AAA，第二轮就会失败，从而暴露接线缺失）。
    #[test]
    fn amihud_illiq_amount_actually_flows_from_ctx_into_factor_state() {
        let make_strat = || {
            FactorCombo::new(
                vec![FactorSpec {
                    name: "amihud_illiq".to_string(),
                    lookback: 2,
                    weight: 1.0,
                }],
                1,
                1,
                1.0,
                0,
                0,
                SizingSpec::default(),
            )
            .unwrap()
        };
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb) = (Symbol::from("AAA"), Symbol::from("BBB"));
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
        let prices = [10.0, 11.0, 10.5];

        // 第一轮：AAA 低成交额（更不流动），BBB 高成交额（更流动）——AAA 应该胜出。
        let mut strat = make_strat();
        let mut sigs = Vec::new();
        for (i, &p) in prices.iter().enumerate() {
            let date = d0 + chrono::Days::new(i as u64);
            let mut bars = BTreeMap::new();
            bars.insert(aaa.clone(), bar_with_amount(p, 100.0));
            bars.insert(bbb.clone(), bar_with_amount(p, 100_000.0));
            sigs = strat.on_session_close(&ctx_for(date, &bars, &portfolio));
        }
        let by_symbol: BTreeMap<Symbol, f64> = sigs
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert!(
            (by_symbol[&aaa] - 1.0).abs() < 1e-9,
            "AAA 成交额更小(更不流动)，amihud_illiq 分数应更高，top_k=1 应选 AAA: {by_symbol:?}"
        );
        assert_eq!(by_symbol[&bbb], 0.0);

        // 第二轮：互换 amount——这次应该反过来选 BBB，排除"字典序巧合"。
        let mut strat2 = make_strat();
        let mut sigs2 = Vec::new();
        for (i, &p) in prices.iter().enumerate() {
            let date = d0 + chrono::Days::new(i as u64);
            let mut bars = BTreeMap::new();
            bars.insert(aaa.clone(), bar_with_amount(p, 100_000.0));
            bars.insert(bbb.clone(), bar_with_amount(p, 100.0));
            sigs2 = strat2.on_session_close(&ctx_for(date, &bars, &portfolio));
        }
        let by_symbol2: BTreeMap<Symbol, f64> = sigs2
            .into_iter()
            .map(|s| (s.symbol, s.target_weight))
            .collect();
        assert!(
            (by_symbol2[&bbb] - 1.0).abs() < 1e-9,
            "互换 amount 后 BBB 成交额更小，应该反过来选 BBB（排除字典序巧合）: {by_symbol2:?}"
        );
        assert_eq!(by_symbol2[&aaa], 0.0);
    }
}
