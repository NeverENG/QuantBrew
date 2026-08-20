//! 仓位算法家族（SPEC-M23-增量.md §1）：`CsMomentum`/`FactorCombo` 排名选出 winners
//! 之后，"怎么把 `weight` 分给这些 winners"从"恒等权"扩展成一个小小的算法族。
//!
//! 架构裁决（SPEC-M23-增量.md §1）：不引入 trait object——sizer 只在本 crate 内使用，
//! 没有跨 crate 的注入边界（不像 `TradingRules`/`CostModel` 那样需要 qb-engine 反过来
//! 注入不同市场的实现）。用"枚举 + 纯函数"就够，参照 `rank_buffer.rs` 的共享模块先例：
//! 两个策略调用同一份 [`allocate`]，不各自实现一遍。
//!
//! **与可负担性判定的边界（SPEC-M23-增量.md §3，显式禁止条款）**：本模块完全不参与
//! `RankBufferSelector::select`/`affordable_at_least_one_lot` 的调用——winners 集合
//! 在调用 [`allocate`] 之前已经由 M21 的等权预算判定敲定，[`allocate`] 只是"selection
//! 结束后，把 `weight` 分给已经选定的 winners"这一个纯粹的后续步骤，不反过来影响谁
//! 能入选。

use std::collections::BTreeMap;

use qb_core::{ConfigError, Symbol};

/// 仓位算法种类（SPEC-M23-增量.md §1）。`EqualWeight` 是缺省值——不配置 `sizing_kind`
/// 时的现行为，逐字节零回归。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SizingKind {
    #[default]
    EqualWeight,
    /// `lookback`：波动率估计窗口（日收益率样本数），语义与 `qb_strategies::factors`
    /// 里各因子的 `lookback` 一致（"要多少天窗口"），不是"总共等待多少天"。
    InverseVolatility { lookback: usize },
}

/// 配置里 `sizing_kind`/`sizing_lookback` 两个原始字段的镜像（`qb-cli::StrategyConfig`
/// 的对应形状）——`CsMomentum::new`/`FactorCombo::new` 接这个而不是两个裸参数，避免把
/// 构造函数参数个数推过 clippy `too_many_arguments` 的门槛（同 `rank_buffer::
/// SelectionParams` 打包参数的理由，见该类型文档）。
#[derive(Debug, Clone, Default)]
pub struct SizingSpec {
    /// `None` = 未配置 `sizing_kind`，等价于 `Some("equal_weight")`。
    pub kind: Option<String>,
    /// 仅 `kind == Some("inverse_volatility")` 时需要。
    pub lookback: Option<usize>,
}

/// 配置里 `sizing_kind` 字符串的合法取值全集（供 qb-cli schema/校验错误信息用，
/// 唯一权威来源，跟 `factors::FactorKind::ALL_NAMES` 同一个模式）。
pub const SIZING_KIND_NAMES: [&str; 2] = ["equal_weight", "inverse_volatility"];

/// `InverseVolatility.lookback` 的下界：样本标准差 (ddof=1) 至少需要 2 个日收益率
/// 样本才有定义（除以 `n-1` 不能是 0）。跟 `qb-cli::validate::MIN_VOL_LOOKBACK`
/// （风控叠加层的 `vol_lookback` 下界）概念上是两件独立的事——`sizing_lookback` 和
/// `[risk].vol_lookback` 是两个不同配置项，只是恰好都要求"至少 2 个收益率样本"这同一条
/// 数学约束，不因为数值巧合就合并成同一个常量（未来两者的下界可能各自独立演化）。
pub const MIN_SIZING_LOOKBACK: usize = 2;

/// 把 [`SizingSpec`] 解析成 [`SizingKind`]，结构化校验失败（未知名字/`inverse_volatility`
/// 缺 `lookback`/`lookback` 太小）返回 [`ConfigError`]，不 panic（与本 crate `validate`
/// 模块其余函数同一风格）。
pub fn parse_sizing_kind(spec: &SizingSpec) -> Result<SizingKind, ConfigError> {
    match spec.kind.as_deref() {
        None | Some("equal_weight") => Ok(SizingKind::EqualWeight),
        Some("inverse_volatility") => {
            let lookback = spec.lookback.ok_or_else(|| ConfigError {
                field: "sizing_lookback".to_string(),
                value: "<missing>".to_string(),
                expected: "sizing_kind=\"inverse_volatility\" 需要 sizing_lookback 字段"
                    .to_string(),
            })?;
            if lookback < MIN_SIZING_LOOKBACK {
                return Err(ConfigError {
                    field: "sizing_lookback".to_string(),
                    value: lookback.to_string(),
                    expected: format!(
                        ">= {MIN_SIZING_LOOKBACK}（样本标准差 ddof=1 至少需要 2 个收益率样本）"
                    ),
                });
            }
            Ok(SizingKind::InverseVolatility { lookback })
        }
        Some(other) => Err(ConfigError {
            field: "sizing_kind".to_string(),
            value: other.to_string(),
            expected: SIZING_KIND_NAMES.join(" | "),
        }),
    }
}

/// 把 `total_weight` 分给 `ranked_with_vol` 里的 winners（SPEC-M23-增量.md §2）。
///
/// - `ranked_with_vol`：本轮入选的 winners，每个标的配一份可选的已实现波动率
///   （由调用方用 [`crate::factors::FactorState::realized_vol`] 算好传入；`None` =
///   历史不足 `lookback`，见下面 `InverseVolatility` 分支的退化规则）。**这个切片本身
///   就是最终 winners 集合**——不在这里做任何"选择"（谁入选/谁出局的判定已经由
///   `RankBufferSelector::select` 敲定），只做"分权重"。
/// - `total_weight`：策略配置的总仓位权重（如 `cs_momentum.weight`）。
/// - `top_k`：策略配置的目标持仓数（不是 `ranked_with_vol.len()`）——只有
///   `EqualWeight` 分支用它，且是刻意的：现状（M3 起）就是 `per_winner =
///   total_weight/top_k`，即使当前实际入选数因为可负担性约束而少于 `top_k`，也不会把
///   总权重"抬高"分给现有 winners（SPEC-M23-增量.md §4："现金留账是诚实行为"）。
///
/// 返回值：symbol -> 目标权重；不在 `ranked_with_vol` 里的标的不出现在返回的 map 里
///（调用方在广播阶段对不在 map 里的标的记 0，跟原来的写法一致）。
pub fn allocate(
    kind: SizingKind,
    ranked_with_vol: &[(Symbol, Option<f64>)],
    total_weight: f64,
    top_k: usize,
) -> BTreeMap<Symbol, f64> {
    match kind {
        SizingKind::EqualWeight => {
            // 现状（零回归）：每个 winner 固定拿 total_weight/top_k，不管
            // ranked_with_vol.len() 是不是恰好等于 top_k。
            let per_winner = total_weight / top_k as f64;
            ranked_with_vol
                .iter()
                .map(|(s, _)| (s.clone(), per_winner))
                .collect()
        }
        SizingKind::InverseVolatility { .. } => {
            allocate_inverse_volatility(ranked_with_vol, total_weight)
        }
    }
}

/// `InverseVolatility` 的核心公式（SPEC-M23-增量.md §2）：
///
/// `weight_i = total_weight × (1/σ_i) / Σ_{j∈winners，有效 σ}(1/σ_j)`——但这条公式只
/// 对"有有效 σ"的 winners 生效。**退化规则**（同一节："历史不足 lookback 的 winner
/// 退化为参与等权分摊，不丢弃不报错"）：
///
/// 1. 先给每个 winner（不管有没有有效 σ）预留一份等权份额
///    `eq = total_weight / winners.len()`（`winners.len()`，不是 `top_k`——§2 的公式
///    明确写的是 `Σ_{j∈winners}`，分母是"实际入选的这一批"，跟 `EqualWeight` 分支刻意
///    使用配置的 `top_k` 是两件不同的事，不是疏漏：`EqualWeight` 分支复刻的是 M3 起就
///    有的既有行为，这里是 §2 新公式本身的字面定义）。
/// 2. 没有有效 σ 的 winner（历史不足 `lookback`，或 σ<=0——恒定价格窗口，避免
///    `1/σ` 产生 `inf`，同 `factors::z_scores` 对零方差截面的处理哲学：不产生 Inf/NaN，
///    宁可退化）直接拿这份 `eq`，"参与等权分摊"照字面实现。
/// 3. 剩下的预算 `remaining = total_weight − (退化 winner 数) × eq` 按 §2 公式在"有
///    有效 σ"的 winners 之间做 InverseVolatility 分配。
///
/// 这个构造保证：不管这一轮有 0 个、部分、还是全部 winner 退化，
/// `Σ 分配到的权重 == total_weight`（`winners` 非空时）恒成立——退化不会让总权重
/// "消失"或"多算"，纯粹是同一笔预算在"按 1/σ 分"与"等权分"之间重新切分。
/// 全员退化（没有一个标的有有效 σ）时公式退化为纯等权（`remaining=0`），这也是
/// "退化"两个字在边界情形下的自洽延伸，不是特殊分支。
fn allocate_inverse_volatility(
    ranked_with_vol: &[(Symbol, Option<f64>)],
    total_weight: f64,
) -> BTreeMap<Symbol, f64> {
    let n = ranked_with_vol.len();
    if n == 0 {
        return BTreeMap::new();
    }
    let eq_share = total_weight / n as f64;

    // 有效 σ 的判定：Some(sigma) 且 sigma > 0（sigma<=0 视同"无有效 σ"——恒定价格窗口
    // 的样本标准差是 0，1/0 会产生 inf，不是我们想要的退化目标）。
    let valid_sigma = |v: &Option<f64>| v.filter(|&s| s > 0.0);

    let degenerate_count = ranked_with_vol
        .iter()
        .filter(|(_, v)| valid_sigma(v).is_none())
        .count();
    let remaining = total_weight - degenerate_count as f64 * eq_share;

    let inv_sum: f64 = ranked_with_vol
        .iter()
        .filter_map(|(_, v)| valid_sigma(v).map(|s| 1.0 / s))
        .sum();

    let mut out = BTreeMap::new();
    for (symbol, v) in ranked_with_vol {
        let w = match valid_sigma(v) {
            Some(sigma) if inv_sum > 0.0 => remaining * (1.0 / sigma) / inv_sum,
            _ => eq_share,
        };
        out.insert(symbol.clone(), w);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(name: &str) -> Symbol {
        Symbol::from(name)
    }

    // --- parse_sizing_kind ---

    #[test]
    fn missing_kind_defaults_to_equal_weight() {
        let spec = SizingSpec {
            kind: None,
            lookback: None,
        };
        assert_eq!(parse_sizing_kind(&spec).unwrap(), SizingKind::EqualWeight);
    }

    #[test]
    fn explicit_equal_weight_name_ignores_lookback() {
        let spec = SizingSpec {
            kind: Some("equal_weight".to_string()),
            lookback: Some(5),
        };
        assert_eq!(parse_sizing_kind(&spec).unwrap(), SizingKind::EqualWeight);
    }

    #[test]
    fn inverse_volatility_without_lookback_is_rejected() {
        let spec = SizingSpec {
            kind: Some("inverse_volatility".to_string()),
            lookback: None,
        };
        let err = parse_sizing_kind(&spec).unwrap_err();
        assert_eq!(err.field, "sizing_lookback");
    }

    #[test]
    fn inverse_volatility_lookback_below_min_is_rejected() {
        let spec = SizingSpec {
            kind: Some("inverse_volatility".to_string()),
            lookback: Some(1),
        };
        let err = parse_sizing_kind(&spec).unwrap_err();
        assert_eq!(err.field, "sizing_lookback");
    }

    #[test]
    fn inverse_volatility_with_valid_lookback_is_accepted() {
        let spec = SizingSpec {
            kind: Some("inverse_volatility".to_string()),
            lookback: Some(20),
        };
        assert_eq!(
            parse_sizing_kind(&spec).unwrap(),
            SizingKind::InverseVolatility { lookback: 20 }
        );
    }

    #[test]
    fn unknown_kind_name_is_rejected() {
        let spec = SizingSpec {
            kind: Some("risk_parity".to_string()),
            lookback: None,
        };
        let err = parse_sizing_kind(&spec).unwrap_err();
        assert_eq!(err.field, "sizing_kind");
    }

    // --- allocate: EqualWeight（零回归）---

    #[test]
    fn equal_weight_divides_by_configured_top_k_not_winner_count() {
        // 只有 2 个 winner，但 top_k=3（比如可负担性约束刷掉了第 3 个候选）：
        // 每个 winner 仍然只拿 total_weight/top_k=3，不是 total_weight/2——这是
        // M3 起的既有行为，SPEC-M23 §4 的"现金留账"要求延续它。
        let ranked = vec![(sym("AAA"), None), (sym("BBB"), None)];
        let out = allocate(SizingKind::EqualWeight, &ranked, 0.9, 3);
        assert!((out[&sym("AAA")] - 0.3).abs() < 1e-12);
        assert!((out[&sym("BBB")] - 0.3).abs() < 1e-12);
    }

    // --- allocate: InverseVolatility 数值单测（SPEC-M23-增量.md §7 第 2 条）---
    //
    // 3 票已知 σ 手算场景：A σ=0.01，B σ=0.02，C σ=0.04（1/σ 分别为 100/50/25，
    // 合计 175）。total_weight=0.9。
    // 手算：w_A = 0.9 × 100/175 = 0.514285714...
    //       w_B = 0.9 × 50/175  = 0.257142857...
    //       w_C = 0.9 × 25/175  = 0.128571428...
    // 三者合计应恰好等于 0.9（浮点误差内）。
    #[test]
    fn inverse_volatility_matches_hand_calculation_for_three_known_sigmas() {
        let ranked = vec![
            (sym("AAA"), Some(0.01)),
            (sym("BBB"), Some(0.02)),
            (sym("CCC"), Some(0.04)),
        ];
        let total_weight = 0.9;
        let out = allocate(
            SizingKind::InverseVolatility { lookback: 20 },
            &ranked,
            total_weight,
            3,
        );

        // 测试内独立重新算一遍（不是照抄实现），核对纯手算结果。
        let inv = [1.0 / 0.01, 1.0 / 0.02, 1.0 / 0.04];
        let inv_sum: f64 = inv.iter().sum();
        let expected = [
            total_weight * inv[0] / inv_sum,
            total_weight * inv[1] / inv_sum,
            total_weight * inv[2] / inv_sum,
        ];

        assert!((out[&sym("AAA")] - expected[0]).abs() < 1e-9, "{out:?}");
        assert!((out[&sym("BBB")] - expected[1]).abs() < 1e-9, "{out:?}");
        assert!((out[&sym("CCC")] - expected[2]).abs() < 1e-9, "{out:?}");

        let sum: f64 = out.values().sum();
        assert!(
            (sum - total_weight).abs() < 1e-9,
            "三者权重合计应恰好等于 total_weight: {sum}"
        );
        // AAA 波动率最低，应该拿到最高权重（"反向"于波动率排序）。
        assert!(out[&sym("AAA")] > out[&sym("BBB")]);
        assert!(out[&sym("BBB")] > out[&sym("CCC")]);
    }

    // --- allocate: InverseVolatility 退化公式黄金测试 ---

    #[test]
    fn degenerate_winner_takes_equal_share_and_reduces_remaining_budget() {
        // A/B 有效 σ（0.01/0.02），C 历史不足（None）——C 应该拿 eq=total_weight/3，
        // 剩余预算 total_weight - eq 在 A/B 之间按 1/σ 分配。
        let total_weight = 0.9;
        let ranked = vec![
            (sym("AAA"), Some(0.01)),
            (sym("BBB"), Some(0.02)),
            (sym("CCC"), None),
        ];
        let out = allocate(
            SizingKind::InverseVolatility { lookback: 20 },
            &ranked,
            total_weight,
            3,
        );

        let eq = total_weight / 3.0;
        assert!((out[&sym("CCC")] - eq).abs() < 1e-12, "{out:?}");

        let remaining = total_weight - eq;
        let inv = [1.0 / 0.01, 1.0 / 0.02];
        let inv_sum: f64 = inv.iter().sum();
        let expected_a = remaining * inv[0] / inv_sum;
        let expected_b = remaining * inv[1] / inv_sum;
        assert!((out[&sym("AAA")] - expected_a).abs() < 1e-9, "{out:?}");
        assert!((out[&sym("BBB")] - expected_b).abs() < 1e-9, "{out:?}");

        let sum: f64 = out.values().sum();
        assert!(
            (sum - total_weight).abs() < 1e-9,
            "退化情形下合计仍应恰好等于 total_weight: {sum}"
        );
    }

    #[test]
    fn all_degenerate_reduces_to_pure_equal_weight() {
        let total_weight = 0.6;
        let ranked = vec![(sym("AAA"), None), (sym("BBB"), None), (sym("CCC"), None)];
        let out = allocate(
            SizingKind::InverseVolatility { lookback: 20 },
            &ranked,
            total_weight,
            3,
        );
        let eq = total_weight / 3.0;
        for s in [sym("AAA"), sym("BBB"), sym("CCC")] {
            assert!((out[&s] - eq).abs() < 1e-12, "{out:?}");
        }
    }

    #[test]
    fn zero_sigma_is_treated_as_degenerate_not_infinite_weight() {
        // sigma=0.0（恒定价格窗口）不应该产生 inf/NaN——退化为等权，跟 None 同等对待。
        let total_weight = 0.9;
        let ranked = vec![(sym("AAA"), Some(0.0)), (sym("BBB"), Some(0.02))];
        let out = allocate(
            SizingKind::InverseVolatility { lookback: 20 },
            &ranked,
            total_weight,
            2,
        );
        assert!(out.values().all(|w| w.is_finite()), "{out:?}");
        let eq = total_weight / 2.0;
        assert!((out[&sym("AAA")] - eq).abs() < 1e-12, "{out:?}");
        // BBB 是唯一有效 σ 的标的，拿走全部剩余预算 total_weight-eq。
        assert!(
            (out[&sym("BBB")] - (total_weight - eq)).abs() < 1e-9,
            "{out:?}"
        );
    }

    #[test]
    fn empty_ranked_returns_empty_map() {
        let out = allocate(SizingKind::EqualWeight, &[], 0.9, 3);
        assert!(out.is_empty());
        let out = allocate(SizingKind::InverseVolatility { lookback: 20 }, &[], 0.9, 3);
        assert!(out.is_empty());
    }
}
