//! SPEC-M7-增量.md：统计显著性检验——回答"这个 OOS 超额收益有多大把握不是运气"。
//!
//! "引擎零改动，全部落在 qb-cli"（SPEC 原文）：本模块自成一体，不依赖 qb_report 的
//! `Report`/`Metrics` 类型，只吃"逐日超额收益序列"这种最朴素的 `&[f64]`，产出可独立
//! 序列化的结构体。`run`/`walkforward` 各自负责从自己手头的曲线抽出 `&[f64]` 喂给
//! 这里：`main.rs::run_cmd` 把结果通过 `serde_json::Value` 合并进 report.json（不改
//! `qb_report::Report` 的字段形状）；`walkforward.rs` 把结果直接接成
//! `WalkForwardReport` 的新字段（那个结构体本来就整个定义在 qb-cli 里）。
//!
//! ## 方法论
//!
//! **§1 单序列 bootstrap 置信区间**：循环块自助法（circular block bootstrap），
//! 块长 `⌈√n⌉`（n = 配对日收益天数）。裁量决定：SPEC 原文"平稳/循环块自助法"并列
//! 提及，但给了一个具体、确定的块长公式 `⌈√n⌉`——这本身就是**循环块**（固定块长）的
//! 定义；"平稳块自助法"（stationary bootstrap，Politis & Romano 1994）的块长是
//! 几何分布的随机量（参数为平均块长的倒数），不是一个单一确定的数字，跟"块长=⌈√n⌉"
//! 这个具体要求对不上——两者不是同一个方法的两个名字，这里选实现跟需求描述精确匹配
//! 的循环块自助法。
//!
//! **§2 多重检验校正**：White's Reality Check 的简化实现。核心动作是"去中心化 +
//! 联合重采样"：每组候选各自的"完整 OOS 化"（不做窗口内选参）超额收益序列先减去
//! 自己的观测均值（把 H0"真实均值 <= 0"显式加进重采样分布——这是让 bootstrap
//! 变成假设检验、而不只是百分位法置信区间的关键一步），然后**所有候选共享同一组
//! 块起点抽样**（保留候选之间的相关结构，不是各自独立重采样），取重采样后"候选间
//! 最大均值"的分布，用观测到的最优候选均值去这个分布里定位分位数，得到校正后 p 值。
//! 数学性质：校正后 p 值恒 `>=` 未校正 p 值（见 `tests::corrected_p_never_below_uncorrected`），
//! 符合"考虑了多重选择之后，显著性只会变难、不会变易"的直觉。

use serde::{Deserialize, Serialize};

/// `[significance].bootstrap_samples` 的合法范围下界（SPEC-M7-增量.md §3）。
pub const MIN_BOOTSTRAP_SAMPLES: usize = 200;
/// `[significance].bootstrap_samples` 的合法范围上界。
pub const MAX_BOOTSTRAP_SAMPLES: usize = 100_000;
/// `[significance].bootstrap_samples` 缺省值（SPEC-M7-增量.md §1）。
pub const DEFAULT_BOOTSTRAP_SAMPLES: usize = 2000;
/// `[significance].bootstrap_seed` 缺省值。
pub const DEFAULT_BOOTSTRAP_SEED: u64 = 42;

const TRADING_DAYS_PER_YEAR: f64 = 252.0;

/// 自实现的线性同余生成器（LCG，Numerical Recipes 经典常数）——跟 `qb-testkit::Lcg`
/// 算法一致，但这是生产代码自己的一份独立实现：`qb-testkit` 只是 dev-dependency，
/// qb-cli 的正式功能（`quantbrew run`/`walkforward` 的显著性检验）不能依赖测试专用
/// crate（SPEC-M7-增量.md §3 强调的"确定性红线"："bootstrap 用自实现 LCG"）。
pub struct Lcg {
    state: u64,
}

impl Lcg {
    pub fn new(seed: u64) -> Self {
        Lcg { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.state
    }

    /// `[0, 1)` 区间的浮点数（取高 53 位作尾数）。
    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / (1u64 << 53) as f64)
    }

    /// `[0, n)` 区间的均匀整数（`n >= 1`）。`.min(n-1)` 防御 `next_f64()` 理论上
    /// 可能返回的边界值 `1.0`（浮点舍入极端情况）越界。
    fn next_index(&mut self, n: usize) -> usize {
        let f = self.next_f64();
        ((f * n as f64) as usize).min(n - 1)
    }
}

/// 块长公式：`⌈√n⌉`（SPEC-M7-增量.md §1），下界 1（避免 n=0/1 时块长为 0）。
pub fn block_len_for(n: usize) -> usize {
    ((n as f64).sqrt().ceil() as usize).max(1)
}

/// 循环块自助法抽样：生成长度恰为 `n` 的重采样下标序列（值域 `[0, n)`）。每次取一个
/// 随机起点，连续取 `block_len` 个下标（对 `n` 取模，越过序列末尾时从头绕回——这是
/// "循环"的含义），重复直到凑满 `n` 个（最后一个块可能被截断）。`out` 由调用方复用
/// 的缓冲区（避免每次重采样都分配一次 `Vec`，见性能预算 SPEC-M7-增量.md §3）。
fn circular_block_resample(n: usize, block_len: usize, lcg: &mut Lcg, out: &mut Vec<usize>) {
    out.clear();
    while out.len() < n {
        let start = lcg.next_index(n);
        for j in 0..block_len {
            if out.len() >= n {
                break;
            }
            out.push((start + j) % n);
        }
    }
}

fn mean(xs: &[f64]) -> f64 {
    xs.iter().sum::<f64>() / xs.len() as f64
}

fn std_ddof1(xs: &[f64], m: f64) -> f64 {
    if xs.len() < 2 {
        return 0.0;
    }
    let var = xs.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (xs.len() as f64 - 1.0);
    var.sqrt()
}

/// 线性插值分位数（R "type 7" 方法，最常见的默认分位数算法）。`sorted` 必须已经
/// 升序排列；`p ∈ [0, 1]`。
fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    if n == 1 {
        return sorted[0];
    }
    let h = p * (n as f64 - 1.0);
    let lo = h.floor() as usize;
    let hi = h.ceil() as usize;
    if lo == hi {
        return sorted[lo];
    }
    let frac = h - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// §1 输出：一条配对逐日超额收益序列的 bootstrap 置信区间估计。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapCi {
    pub samples: usize,
    pub seed: u64,
    pub block_len: usize,
    pub n_days: usize,
    /// 年化超额收益点估计：`mean(daily_excess) * 252`（配对日差的线性年化——注意这
    /// **不是** `strategy.annualized_return - benchmark.annualized_return`
    /// 那个复利口径的"年化超额收益"，两者用途不同：主报告的结论行是给人看的叙事
    /// 数字，这里是统计检验用的、跟逐日配对差分/bootstrap 天然匹配的线性口径，
    /// 数值上通常接近但不相等，见回报里的裁量说明）。
    pub point_annualized_excess: f64,
    pub ci90_annualized_excess: (f64, f64),
    pub ci95_annualized_excess: (f64, f64),
    /// 超额收益序列自身的 Sharpe（即信息比率 Information Ratio 的标准定义：
    /// `mean(excess)/std(excess, ddof=1) * sqrt(252)`），标准差为 0 时 `None`。
    pub point_sharpe: Option<f64>,
    pub ci90_sharpe: Option<(f64, f64)>,
    pub ci95_sharpe: Option<(f64, f64)>,
    /// P(超额>0) 的经验概率：`samples` 次重采样里，年化超额收益 > 0 的比例。
    pub p_excess_positive: f64,
}

/// §1：对一条"配对逐日超额收益"序列做循环块自助法，估计年化超额收益 + 信息比率的
/// 90%/95% 置信区间，以及 P(超额>0) 的经验概率。
///
/// `daily_excess[t] = strategy_daily_return[t] - benchmark_daily_return[t]`（同日
/// 配对），调用方负责对齐（`main.rs::run_cmd` / `walkforward.rs` 各自从策略/基准
/// 曲线抽取）。`n < 2` 或 `samples == 0` 时返回 `None`（数据不足以定义置信区间，不
/// 产生误导性的数字）。
pub fn bootstrap_ci(daily_excess: &[f64], samples: usize, seed: u64) -> Option<BootstrapCi> {
    let n = daily_excess.len();
    if n < 2 || samples == 0 {
        return None;
    }
    let block_len = block_len_for(n);
    let mut lcg = Lcg::new(seed);
    let mut idx_buf = Vec::with_capacity(n);
    let mut resampled = Vec::with_capacity(n);

    let point_mean = mean(daily_excess);
    let point_std = std_ddof1(daily_excess, point_mean);
    let point_annualized_excess = point_mean * TRADING_DAYS_PER_YEAR;
    let point_sharpe = if point_std > 0.0 {
        Some((point_mean / point_std) * TRADING_DAYS_PER_YEAR.sqrt())
    } else {
        None
    };

    let mut excess_dist = Vec::with_capacity(samples);
    let mut sharpe_dist = Vec::with_capacity(samples);
    let mut positive_count = 0usize;

    for _ in 0..samples {
        circular_block_resample(n, block_len, &mut lcg, &mut idx_buf);
        resampled.clear();
        resampled.extend(idx_buf.iter().map(|&i| daily_excess[i]));

        let m = mean(&resampled);
        let annualized = m * TRADING_DAYS_PER_YEAR;
        excess_dist.push(annualized);
        if annualized > 0.0 {
            positive_count += 1;
        }
        let s = std_ddof1(&resampled, m);
        if s > 0.0 {
            sharpe_dist.push((m / s) * TRADING_DAYS_PER_YEAR.sqrt());
        }
    }

    excess_dist.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let ci90_annualized_excess = (
        percentile(&excess_dist, 0.05),
        percentile(&excess_dist, 0.95),
    );
    let ci95_annualized_excess = (
        percentile(&excess_dist, 0.025),
        percentile(&excess_dist, 0.975),
    );

    let (ci90_sharpe, ci95_sharpe) = if sharpe_dist.len() >= 2 {
        sharpe_dist.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (
            Some((
                percentile(&sharpe_dist, 0.05),
                percentile(&sharpe_dist, 0.95),
            )),
            Some((
                percentile(&sharpe_dist, 0.025),
                percentile(&sharpe_dist, 0.975),
            )),
        )
    } else {
        (None, None)
    };

    Some(BootstrapCi {
        samples,
        seed,
        block_len,
        n_days: n,
        point_annualized_excess,
        ci90_annualized_excess,
        ci95_annualized_excess,
        point_sharpe,
        ci90_sharpe,
        ci95_sharpe,
        p_excess_positive: positive_count as f64 / samples as f64,
    })
}

/// §2 输出：White's Reality Check 简化实现的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealityCheckResult {
    pub samples: usize,
    pub seed: u64,
    pub block_len: usize,
    pub n_days: usize,
    pub num_candidates: usize,
    /// 候选数组里下标最优的一项（各自完整 OOS 化后，均值最高者）。
    pub best_candidate_index: usize,
    pub best_point_mean_daily_excess: f64,
    /// 未校正 p 值：只对"最优候选自己的"去中心化序列做单独 bootstrap（不考虑
    /// K 重选择）。
    pub p_uncorrected: f64,
    /// 校正后 p 值：联合重采样全部 K 个候选、取候选间最大值的分布（见模块文档）。
    pub p_corrected: f64,
}

/// §2：White's Reality Check 简化实现。`candidate_daily_excess[k]` 是第 k 组候选
/// "各自完整 OOS 化"（不做窗口内选参，每组参数独立地在全部测试窗口上跑一遍再拼接）
/// 的配对逐日超额收益序列；调用方保证所有候选同长（同一组测试窗口边界拼出来的，
/// 天然同长——长度不一致时本函数返回 `None`，不给一个可能对错了位的误导性结果）。
pub fn reality_check(
    candidate_daily_excess: &[Vec<f64>],
    samples: usize,
    seed: u64,
) -> Option<RealityCheckResult> {
    let k = candidate_daily_excess.len();
    if k == 0 || samples == 0 {
        return None;
    }
    let n = candidate_daily_excess[0].len();
    if n < 2 {
        return None;
    }
    if candidate_daily_excess.iter().any(|c| c.len() != n) {
        return None;
    }

    let means: Vec<f64> = candidate_daily_excess.iter().map(|c| mean(c)).collect();
    let best_idx = means
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap())
        .map(|(i, _)| i)
        .expect("k>0 已在上面检查过");
    let v_obs = means[best_idx];

    let block_len = block_len_for(n);
    let mut lcg = Lcg::new(seed);
    let mut idx_buf = Vec::with_capacity(n);

    let mut count_corrected = 0usize;
    let mut count_uncorrected = 0usize;

    for _ in 0..samples {
        // 联合重采样：同一组块起点抽样应用到全部 K 个候选，保留候选间的相关结构
        // （不是各自独立重采样）——这是 Reality Check 校正"多重选择"效应的关键。
        circular_block_resample(n, block_len, &mut lcg, &mut idx_buf);

        let mut v_star = f64::NEG_INFINITY;
        let mut best_star = f64::NAN;
        for (ki, series) in candidate_daily_excess.iter().enumerate() {
            let mk = means[ki];
            // 去中心化：先减去自己的观测均值再重采样均值——把 H0（真实均值 <= 0）
            // 显式加进重采样分布，这是让 bootstrap 变成假设检验（而不只是百分位法
            // 置信区间）的关键一步（White Reality Check 原始方法）。
            let resampled_mean: f64 =
                idx_buf.iter().map(|&i| series[i] - mk).sum::<f64>() / n as f64;
            if ki == best_idx {
                best_star = resampled_mean;
            }
            if resampled_mean > v_star {
                v_star = resampled_mean;
            }
        }
        if v_star >= v_obs {
            count_corrected += 1;
        }
        if best_star >= v_obs {
            count_uncorrected += 1;
        }
    }

    // +1/+1 连续性修正（标准置换检验惯例）：B 次重采样里一次都没超过观测值，不代表
    // "真实 p=0"，只代表"有限次重采样没抽到"——见 Davison & Hinkley (1997) 对
    // bootstrap p 值的标准处理。
    let p_corrected = (1.0 + count_corrected as f64) / (1.0 + samples as f64);
    let p_uncorrected = (1.0 + count_uncorrected as f64) / (1.0 + samples as f64);

    Some(RealityCheckResult {
        samples,
        seed,
        block_len,
        n_days: n,
        num_candidates: k,
        best_candidate_index: best_idx,
        best_point_mean_daily_excess: v_obs,
        p_uncorrected,
        p_corrected,
    })
}

fn pct(x: f64) -> String {
    format!("{:+.2}%", x * 100.0)
}

/// §1 结果的终端渲染（`main.rs::run_cmd` 与 `walkforward.rs` 共用）。
pub fn render_bootstrap_section(ci: &BootstrapCi) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "=== 显著性检验（循环块自助法，B={}，seed={}，块长={}，n={} 天）===\n",
        ci.samples, ci.seed, ci.block_len, ci.n_days
    ));
    s.push_str(&format!(
        "年化超额收益（配对日差）：{}   90% CI [{}, {}]   95% CI [{}, {}]\n",
        pct(ci.point_annualized_excess),
        pct(ci.ci90_annualized_excess.0),
        pct(ci.ci90_annualized_excess.1),
        pct(ci.ci95_annualized_excess.0),
        pct(ci.ci95_annualized_excess.1),
    ));
    match (ci.point_sharpe, ci.ci90_sharpe, ci.ci95_sharpe) {
        (Some(p), Some(c90), Some(c95)) => {
            s.push_str(&format!(
                "超额收益 Sharpe（信息比率）：{p:.3}   90% CI [{:.3}, {:.3}]   95% CI [{:.3}, {:.3}]\n",
                c90.0, c90.1, c95.0, c95.1
            ));
        }
        _ => s.push_str("超额收益 Sharpe（信息比率）：N/A（重采样标准差恒为 0）\n"),
    }
    s.push_str(&format!(
        "P(超额>0) ≈ {:.1}%（{} 次重采样中的经验概率）\n",
        ci.p_excess_positive * 100.0,
        ci.samples
    ));
    s
}

/// §2 结果的"人话"结论行（SPEC-M7-增量.md §2 示例："9 组候选中的最优者,校正多重选择
/// 后 p=0.08——在 90% 置信下显著,95% 下不显著"）。
///
/// 易混淆点（advisor review 发现）：这里的"最优"是"该候选各自完整 OOS 化后，自己的
/// 均值最高"（`reality_check` 内部 `max_by` 的定义），**不等于**"walk-forward 在各
/// 窗口实际选中它的次数最多"——一个候选可能从未被任何窗口选中（`param_stability`
/// 里选中比例 0%），却因为"固定用这组参数跑满整个 OOS 期间"算出来的均值最高而在这里
/// 当选。两者回答的是不同问题：前者是"这组固定参数整体表现如何"，后者是"walk-forward
/// 的动态选参过程实际选了什么"。调用方（`walkforward.rs`）应该把 `candidate_label`
/// 里带上 grid 下标 + 该下标在 `param_stability` 里的选中比例，让读者不会把"这里的
/// 最优候选"误当成"walk-forward 报告里跑出来的那条 OOS 曲线"。
pub fn reality_check_conclusion(r: &RealityCheckResult, candidate_label: &str) -> String {
    let sig_90 = r.p_corrected <= 0.10;
    let sig_95 = r.p_corrected <= 0.05;
    let verdict = match (sig_90, sig_95) {
        (true, true) => "在 90% 与 95% 置信下均显著",
        (true, false) => "在 90% 置信下显著，95% 下不显著",
        (false, _) => "在 90% 置信下也不显著",
    };
    format!(
        "{} 组候选中，各自完整 OOS 化后均值最高的是 {}；校正多重选择后 p={:.2}（未校正 p={:.2}）\
        ——{}。\n\
        注意：\"均值最高\"是该候选自己独立跑满整个 OOS 期间算出来的，不代表 walk-forward \
        实际在各窗口选中过它（有可能选中比例是 0%）——见后面括号里的选中比例。\n\
        提示：p 值大不代表策略无效，只代表当前证据不足以拒绝\"表现纯属巧合\"这个假设——\
        不是\"证伪\"，更多历史数据或更强的效应量都可能改变结论。",
        r.num_candidates, candidate_label, r.p_corrected, r.p_uncorrected, verdict
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- LCG：已知向量（SPEC-M7-增量.md §3） ---

    #[test]
    fn lcg_known_vector_matches_numerical_recipes_constants() {
        let mut lcg = Lcg::new(42);
        let a = lcg.next_u64();
        let b = lcg.next_u64();
        // 手算：state1 = 42 * 6364136223846793005 + 1442695040888963407 (wrapping)。
        let expected1 = 42u64
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        assert_eq!(a, expected1);
        let expected2 = expected1
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        assert_eq!(b, expected2);
    }

    #[test]
    fn lcg_is_deterministic_across_instances() {
        let mut a = Lcg::new(7);
        let mut b = Lcg::new(7);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn lcg_next_f64_in_unit_range() {
        let mut lcg = Lcg::new(123);
        for _ in 0..1000 {
            let f = lcg.next_f64();
            assert!((0.0..1.0).contains(&f));
        }
    }

    #[test]
    fn lcg_next_index_never_reaches_n() {
        let mut lcg = Lcg::new(999);
        for _ in 0..1000 {
            assert!(lcg.next_index(7) < 7);
        }
    }

    // --- 循环块自助法：性质测试 ---

    #[test]
    fn circular_block_resample_always_yields_length_n() {
        let mut lcg = Lcg::new(1);
        let mut out = Vec::new();
        for n in [1usize, 2, 5, 17, 100] {
            circular_block_resample(n, block_len_for(n), &mut lcg, &mut out);
            assert_eq!(out.len(), n);
            assert!(out.iter().all(|&i| i < n));
        }
    }

    #[test]
    fn circular_block_resample_is_deterministic_given_same_seed() {
        let mut lcg1 = Lcg::new(2024);
        let mut lcg2 = Lcg::new(2024);
        let mut out1 = Vec::new();
        let mut out2 = Vec::new();
        circular_block_resample(500, block_len_for(500), &mut lcg1, &mut out1);
        circular_block_resample(500, block_len_for(500), &mut lcg2, &mut out2);
        assert_eq!(out1, out2);
    }

    #[test]
    fn block_len_matches_ceil_sqrt_formula() {
        assert_eq!(block_len_for(100), 10);
        assert_eq!(block_len_for(101), 11); // sqrt(101)=10.0499...-> ceil 11
        assert_eq!(block_len_for(2800), 53); // sqrt(2800)=52.915...-> ceil 53
        assert_eq!(block_len_for(0), 1);
        assert_eq!(block_len_for(1), 1);
    }

    // --- percentile ---

    #[test]
    fn percentile_matches_hand_calculation_on_small_sorted_array() {
        let sorted = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        assert!((percentile(&sorted, 0.0) - 1.0).abs() < 1e-9);
        assert!((percentile(&sorted, 1.0) - 5.0).abs() < 1e-9);
        assert!((percentile(&sorted, 0.5) - 3.0).abs() < 1e-9);
        // h = 0.25*4 = 1.0 -> 恰好落在下标1（value=2.0）。
        assert!((percentile(&sorted, 0.25) - 2.0).abs() < 1e-9);
    }

    // --- bootstrap_ci：基本性质 + 确定性 ---

    #[test]
    fn bootstrap_ci_none_when_too_few_days() {
        assert!(bootstrap_ci(&[0.01], 100, 42).is_none());
        assert!(bootstrap_ci(&[], 100, 42).is_none());
    }

    #[test]
    fn bootstrap_ci_none_when_zero_samples() {
        let data = vec![0.001; 300];
        assert!(bootstrap_ci(&data, 0, 42).is_none());
    }

    #[test]
    fn bootstrap_ci_is_byte_deterministic_given_same_seed() {
        let data: Vec<f64> = (0..300)
            .map(|i| ((i * 37 % 11) as f64 - 5.0) / 100.0)
            .collect();
        let r1 = bootstrap_ci(&data, 500, 42).unwrap();
        let r2 = bootstrap_ci(&data, 500, 42).unwrap();
        assert_eq!(
            r1.point_annualized_excess.to_bits(),
            r2.point_annualized_excess.to_bits()
        );
        assert_eq!(r1.ci90_annualized_excess, r2.ci90_annualized_excess);
        assert_eq!(r1.ci95_annualized_excess, r2.ci95_annualized_excess);
        assert_eq!(r1.p_excess_positive, r2.p_excess_positive);
    }

    #[test]
    fn bootstrap_ci_different_seed_gives_different_distribution() {
        let data: Vec<f64> = (0..300)
            .map(|i| ((i * 37 % 11) as f64 - 5.0) / 100.0)
            .collect();
        let r1 = bootstrap_ci(&data, 500, 1).unwrap();
        let r2 = bootstrap_ci(&data, 500, 2).unwrap();
        assert_ne!(
            r1.ci95_annualized_excess, r2.ci95_annualized_excess,
            "不同种子不应该恰好给出完全相同的 CI"
        );
    }

    #[test]
    fn bootstrap_ci_ci90_is_narrower_than_or_equal_to_ci95() {
        let data: Vec<f64> = (0..500)
            .map(|i| ((i * 53 % 23) as f64 - 11.0) / 200.0)
            .collect();
        let r = bootstrap_ci(&data, 1000, 42).unwrap();
        assert!(r.ci90_annualized_excess.0 >= r.ci95_annualized_excess.0);
        assert!(r.ci90_annualized_excess.1 <= r.ci95_annualized_excess.1);
    }

    #[test]
    fn bootstrap_ci_all_positive_excess_gives_p_close_to_one() {
        // 全部严格 > 0 的超额收益：重采样（本身就是从这些正值里有放回抽取）的均值
        // 也必然恒为正——P(超额>0) 应该恰好是 1.0（不是"接近"，是数学上必然）。
        let data = vec![0.002; 300];
        let r = bootstrap_ci(&data, 500, 42).unwrap();
        assert!((r.p_excess_positive - 1.0).abs() < 1e-9);
    }

    // --- reality_check：核心数学性质 ---

    #[test]
    fn reality_check_none_on_mismatched_lengths() {
        let candidates = vec![vec![0.001; 100], vec![0.001; 99]];
        assert!(reality_check(&candidates, 200, 42).is_none());
    }

    #[test]
    fn reality_check_picks_the_candidate_with_highest_mean() {
        let mut rng_data = vec![0.0f64; 200];
        for (i, v) in rng_data.iter_mut().enumerate() {
            *v = ((i * 31 % 13) as f64 - 6.0) / 1000.0;
        }
        let low: Vec<f64> = rng_data.iter().map(|x| x - 0.01).collect();
        let high: Vec<f64> = rng_data.iter().map(|x| x + 0.01).collect();
        let candidates = vec![low, rng_data.clone(), high];
        let r = reality_check(&candidates, 300, 42).unwrap();
        assert_eq!(
            r.best_candidate_index, 2,
            "index2（high）均值最大，应该被选为最优"
        );
    }

    #[test]
    fn corrected_p_never_below_uncorrected() {
        // 数学性质（模块文档）：校正后 p 值恒 >= 未校正 p 值。在多组随机构造的候选集
        // 合上重复验证，不是只挑一个巧合的例子。
        for seed in [1u64, 2, 3, 4, 5] {
            let mut lcg = Lcg::new(seed * 1000 + 7);
            let k = 6;
            let n = 250;
            let candidates: Vec<Vec<f64>> = (0..k)
                .map(|_| (0..n).map(|_| (lcg.next_f64() - 0.5) * 0.02).collect())
                .collect();
            let r = reality_check(&candidates, 300, 123).unwrap();
            assert!(
                r.p_corrected >= r.p_uncorrected - 1e-12,
                "seed={seed}: p_corrected={} 应该 >= p_uncorrected={}",
                r.p_corrected,
                r.p_uncorrected
            );
        }
    }

    #[test]
    fn reality_check_is_byte_deterministic_given_same_seed() {
        let mut lcg = Lcg::new(555);
        let candidates: Vec<Vec<f64>> = (0..5)
            .map(|_| (0..200).map(|_| (lcg.next_f64() - 0.5) * 0.02).collect())
            .collect();
        let r1 = reality_check(&candidates, 400, 42).unwrap();
        let r2 = reality_check(&candidates, 400, 42).unwrap();
        assert_eq!(r1.p_corrected, r2.p_corrected);
        assert_eq!(r1.p_uncorrected, r2.p_uncorrected);
    }

    #[test]
    fn reality_check_more_candidates_makes_correction_harsher_or_equal() {
        // 直觉检查（不是严格数学定理，但在这个构造下应该稳定成立）：候选池越大
        // （越多"噪声"候选参与 max 竞争），校正后 p 值不应该变得更小。用同一批
        // "真信号"候选 + 逐步加入更多纯噪声候选来验证。
        let mut lcg = Lcg::new(77);
        let n = 300;
        let signal: Vec<f64> = (0..n).map(|_| lcg.next_f64() * 0.02 + 0.001).collect(); // 均值明显>0
        let noise_a: Vec<f64> = (0..n).map(|_| (lcg.next_f64() - 0.5) * 0.02).collect();
        let noise_b: Vec<f64> = (0..n).map(|_| (lcg.next_f64() - 0.5) * 0.02).collect();
        let noise_c: Vec<f64> = (0..n).map(|_| (lcg.next_f64() - 0.5) * 0.02).collect();

        let small = vec![signal.clone(), noise_a.clone()];
        let large = vec![signal, noise_a, noise_b, noise_c];

        let r_small = reality_check(&small, 1000, 42).unwrap();
        let r_large = reality_check(&large, 1000, 42).unwrap();
        assert!(
            r_large.p_corrected >= r_small.p_corrected - 1e-9,
            "候选池更大时校正后 p 值不应该更小: small={}, large={}",
            r_small.p_corrected,
            r_large.p_corrected
        );
    }

    // --- §3 统计正确性冒烟测试（SPEC-M7-增量.md §3，固定种子） ---

    /// Box-Muller 变换：从两个 `Lcg` 均匀抽样合成一个标准正态抽样。测试专用（生产
    /// 代码路径 `bootstrap_ci`/`reality_check` 本身不需要正态分布假设，块自助法是
    /// 非参数方法），只是为了构造"已知真实分布"的合成数据来检验覆盖率。
    fn synthetic_normal_returns(n: usize, mean_daily: f64, std_daily: f64, seed: u64) -> Vec<f64> {
        let mut lcg = Lcg::new(seed);
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let u1 = lcg.next_f64().max(1e-12); // 避免 ln(0)
            let u2 = lcg.next_f64();
            let z0 = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
            out.push(mean_daily + std_daily * z0);
        }
        out
    }

    #[test]
    fn ninety_five_percent_ci_coverage_is_between_90_and_98_percent_on_iid_normal_data() {
        // SPEC-M7-增量.md §3："块自助法在独立同分布正态收益合成数据上，95% CI 覆盖率
        // 实测在 90%~98% 区间（固定种子）"。
        //
        // 构造：200 次独立重复实验，每次抽 n=300 天 iid N(mean_daily, std_daily) 合成
        // 日收益（当作"配对超额收益"），用固定的 bootstrap 参数（B=500，每次实验的
        // bootstrap_seed 各不相同但由主种子确定性推出）算 95% CI，检验真实
        // 年化均值（mean_daily*252）是否落在 CI 内，统计覆盖次数。
        let true_mean_daily = 0.0003;
        let std_daily = 0.01;
        let true_annualized = true_mean_daily * TRADING_DAYS_PER_YEAR;
        let n_days = 300;
        let repetitions = 200;
        let bootstrap_samples = 500;

        let mut covered = 0usize;
        for rep in 0..repetitions {
            let data_seed = 1_000_000 + rep as u64;
            let data = synthetic_normal_returns(n_days, true_mean_daily, std_daily, data_seed);
            let bootstrap_seed = 42 + rep as u64; // 每次实验独立但确定性推出的种子
            let ci = bootstrap_ci(&data, bootstrap_samples, bootstrap_seed).unwrap();
            if ci.ci95_annualized_excess.0 <= true_annualized
                && true_annualized <= ci.ci95_annualized_excess.1
            {
                covered += 1;
            }
        }
        let coverage = covered as f64 / repetitions as f64;
        assert!(
            (0.90..=0.98).contains(&coverage),
            "95% CI 实测覆盖率应该落在 [0.90, 0.98]，实测 {coverage:.3}（覆盖 {covered}/{repetitions}）"
        );
    }

    #[test]
    fn p_excess_positive_is_close_to_half_when_true_mean_is_zero() {
        // SPEC-M7-增量.md §3："已知全零超额时 P(超额>0)≈0.5"。这里的"全零"指真实
        // 生成分布的均值为零（不是数据本身逐点恒为 0——那样每次重采样也恒为 0，
        // P(超额>0) 会是 0 而不是 0.5，见模块顶部对这个易混淆点的讨论）：n 足够大时，
        // 实际抽样均值会因为对称噪声而落在真实值 0 附近，bootstrap 分布应该大致
        // 对称地跨在 0 两侧。
        // 用合成抽样，但显式减去"这次抽样自己的样本均值"，强制观测样本均值恰好为 0
        // （不依赖某个随机种子恰好抽出一个接近 0 的样本均值——单次实验的样本均值本身
        // 有抽样误差，直接指望"真实生成均值为 0" => "这次抽样的样本均值也接近 0"
        // 对单次实验不成立，是这条断言最初失败的原因；块自助法本身是围绕**观测样本**
        // 的均值重采样，所以显式把观测样本的均值钉在 0 才是对"P(超额>0)≈0.5"这个
        // 性质的正确、稳定的检验方式）。
        let mut data = synthetic_normal_returns(1000, 0.0, 0.01, 424242);
        let sample_mean = data.iter().sum::<f64>() / data.len() as f64;
        for x in &mut data {
            *x -= sample_mean;
        }
        let ci = bootstrap_ci(&data, 2000, 42).unwrap();
        assert!(
            (ci.p_excess_positive - 0.5).abs() <= 0.05,
            "真实均值为 0 时 P(超额>0) 应该 ≈ 0.5 ± 0.05，实测 {}",
            ci.p_excess_positive
        );
    }

    // --- 渲染：只检查关键字段真的出现在输出里，不检查完整格式 ---

    #[test]
    fn render_bootstrap_section_contains_key_numbers() {
        let data: Vec<f64> = (0..300)
            .map(|i| ((i * 37 % 11) as f64 - 5.0) / 100.0)
            .collect();
        let ci = bootstrap_ci(&data, 500, 42).unwrap();
        let rendered = render_bootstrap_section(&ci);
        assert!(rendered.contains("显著性检验"));
        assert!(rendered.contains("P(超额>0)"));
        assert!(rendered.contains("90% CI"));
        assert!(rendered.contains("95% CI"));
    }

    #[test]
    fn reality_check_conclusion_mentions_evidence_not_invalid() {
        let candidates = vec![vec![0.0001; 200], vec![-0.0001; 200]];
        let r = reality_check(&candidates, 500, 42).unwrap();
        let msg = reality_check_conclusion(&r, "grid[0]");
        assert!(msg.contains("证据不足"));
        assert!(msg.contains("p="));
    }

    #[test]
    fn reality_check_conclusion_distinguishes_oosized_mean_from_actual_selection() {
        // advisor review：这里的"最优"是"各自完整 OOS 化后均值最高"，不是"walk-forward
        // 实际选中次数最多"——结论文案必须显式点破这一点，否则读者会把两者混为一谈。
        let candidates = vec![vec![0.0001; 200], vec![-0.0001; 200]];
        let r = reality_check(&candidates, 500, 42).unwrap();
        let msg = reality_check_conclusion(&r, "grid[0]");
        assert!(msg.contains("均值最高"));
        assert!(msg.contains("不代表 walk-forward"));
    }
}
