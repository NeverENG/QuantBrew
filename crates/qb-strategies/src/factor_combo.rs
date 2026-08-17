use std::collections::{BTreeMap, BTreeSet};

use qb_core::{ConfigError, Ctx, Signal, Strategy, Symbol};

use crate::factors::{FactorKind, FactorState};
use crate::validate::{validate_factor_combo, FactorSpec as ValidateFactorSpec};

/// 配置里的一份因子条目（对外公开的构造参数形状，qb-cli 从 `[[strategy.factors]]`
/// 解析出同名字段后原样传进来）。
#[derive(Debug, Clone)]
pub struct FactorSpec {
    pub name: String,
    pub lookback: usize,
    pub weight: f64,
}

/// 内部规整后的因子条目：`name` 已解析成 [`FactorKind`]，避免每次打分都重新 match 字符串。
#[derive(Debug, Clone)]
struct FactorEntry {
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
    day_index: usize,
    /// `states[i]` 是第 i 个因子对每个标的的增量状态；由于每次 `push` 都同步更新全部
    /// 因子，`states[i].keys()` 在任意时刻对所有 i 都是同一个集合，取 `states[0]` 的
    /// key 集合即为"曾经出现过 bar 的标的池"（与 `CsMomentum::history` 语义一致）。
    states: Vec<BTreeMap<Symbol, FactorState>>,
}

impl FactorCombo {
    /// 校验失败返回结构化 [`ConfigError`]，不 panic（SPEC-M5-增量.md §2）。
    pub fn new(factors: Vec<FactorSpec>, top_k: usize, rebalance_days: usize, weight: f64) -> Result<Self, ConfigError> {
        let validate_specs: Vec<ValidateFactorSpec> = factors
            .iter()
            .map(|f| ValidateFactorSpec {
                name: f.name.clone(),
                lookback: f.lookback,
                weight: f.weight,
            })
            .collect();
        validate_factor_combo(&validate_specs, top_k, rebalance_days, weight)?;

        let entries: Vec<FactorEntry> = factors
            .into_iter()
            .map(|f| FactorEntry {
                kind: FactorKind::parse(&f.name).expect("validate_factor_combo 已确认 name 合法"),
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
            day_index: 0,
            states,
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
            for (i, entry) in self.factors.iter().enumerate() {
                self.states[i]
                    .entry(symbol.clone())
                    .or_insert_with(|| FactorState::new(entry.lookback))
                    .push(adj_close);
            }
        }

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

        // 3. 每个因子在候选截面上做 z-score，再按因子权重线性合成综合分。
        let mut composite: BTreeMap<Symbol, f64> = BTreeMap::new();
        if !candidates.is_empty() {
            let n_factors = self.factors.len();
            let mut z_by_factor: Vec<Vec<f64>> = Vec::with_capacity(n_factors);
            for i in 0..n_factors {
                let raw: Vec<f64> = candidates.iter().map(|(_, scores)| scores[i]).collect();
                z_by_factor.push(z_scores(&raw));
            }
            for (ci, (symbol, _)) in candidates.iter().enumerate() {
                let sum: f64 = (0..n_factors).map(|i| self.factors[i].weight * z_by_factor[i][ci]).sum();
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
        let winners: BTreeSet<Symbol> = scored.into_iter().take(self.top_k).map(|(s, _)| s).collect();

        // 5. 全池广播：池 = states[0] 的 key 集合（曾经出现过 bar 的标的），语义与
        //    CsMomentum 的"全池广播"完全一致（见该文件注释）。
        let per_winner_weight = self.weight / self.top_k as f64;
        self.states[0]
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
        "factor_combo"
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
        let err = FactorCombo::new(vec![], 3, 20, 0.95).unwrap_err();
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
        )
        .unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let (aaa, bbb, ccc) = (Symbol::from("AAA"), Symbol::from("BBB"), Symbol::from("CCC"));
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

        let by_symbol: BTreeMap<Symbol, f64> = sigs.into_iter().map(|s| (s.symbol, s.target_weight)).collect();
        assert!((by_symbol[&aaa] - 0.5).abs() < 1e-9, "字典序最小的 AAA 应入选");
        assert!((by_symbol[&bbb] - 0.5).abs() < 1e-9, "字典序次小的 BBB 应入选");
        assert_eq!(by_symbol[&ccc], 0.0, "CCC 字典序最大，n=3>top_k=2，不应入选");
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
        let by_symbol: BTreeMap<Symbol, f64> = sigs.into_iter().map(|s| (s.symbol, s.target_weight)).collect();
        assert!((by_symbol[&aaa] - 1.0).abs() < 1e-9, "综合分打平，字典序更小的 AAA 应入选");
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
        )
        .unwrap();
        let portfolio = Portfolio::new(1_000_000.0);
        let aaa = Symbol::from("AAA");
        let d0 = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
        let mut bars0 = BTreeMap::new();
        bars0.insert(aaa.clone(), bar(10.0));
        let sigs = strat.on_session_close(&ctx_for(d0, &bars0, &portfolio));
        assert_eq!(sigs.len(), 1);
        assert_eq!(sigs[0].target_weight, 0.0, "历史只有 1 个点，不足 lookback+1=3，不应入选");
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

        let by_symbol: BTreeMap<Symbol, f64> = sigs.into_iter().map(|s| (s.symbol, s.target_weight)).collect();
        assert_eq!(by_symbol.len(), 2, "两个标的都应该在信号里出现（全池广播）");
        assert!((by_symbol[&bbb] - 1.0).abs() < 1e-9, "BBB 的 z 分明显更大，top_k=1 应选中它: {by_symbol:?}");
        assert_eq!(by_symbol[&aaa], 0.0, "AAA 未入选应记 0");
    }
}
