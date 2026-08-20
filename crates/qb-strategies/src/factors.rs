//! 因子注册表（SPEC-M5-增量.md §1）：首批 3 个增量算子——momentum/reversal/
//! low_volatility。每个因子：输入 = 某标的的 `adj_close` 历史，输出 = 当日因子原始分
//! （历史不足 = `None`）。
//!
//! 设计原则（SPEC-M5 §0）："因子的计算留在内核（审计过的 Rust + 黄金测试）"——这里就是
//! 那一小撮被审计的算子；新因子的准入流程与新策略相同（契约 -> 实现 -> 数值一致性测试）。

use std::collections::VecDeque;

/// 因子种类：配置枚举名 <-> 计算规则的唯一映射（"注册表 = 枚举 + match"，SPEC §1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactorKind {
    Momentum,
    Reversal,
    LowVolatility,
    /// SPEC-M8-增量.md §1：`(adj_close_t − SMA_n) / SampleStd_n`（ddof=1，n=lookback）。
    /// 超卖为负、超买为正——`MeanReversion` 策略（`crate::mean_reversion`）直接复用
    /// 这个因子实现自己的择时判断，是"注册表架构红利"的第二个证据（第一个是
    /// `FactorCombo` 自动能配 `zscore`，见下面 `min_lookback`/`parse` 的改动本身
    /// 就是唯一需要接线的地方）。
    Zscore,
}

impl FactorKind {
    /// 配置里的 `name` 字符串 -> 因子种类；未知名字返回 `None`（qb-cli 据此拒绝配置）。
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "momentum" => Some(FactorKind::Momentum),
            "reversal" => Some(FactorKind::Reversal),
            "low_volatility" => Some(FactorKind::LowVolatility),
            "zscore" => Some(FactorKind::Zscore),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            FactorKind::Momentum => "momentum",
            FactorKind::Reversal => "reversal",
            FactorKind::LowVolatility => "low_volatility",
            FactorKind::Zscore => "zscore",
        }
    }

    /// 各因子 `lookback` 参数的最小值（SPEC §1 表格："momentum/reversal: lookback>=2"，
    /// "low_volatility/zscore: lookback>=5"——两者都要算样本标准差 ddof=1，n 太小时
    /// 方差退化没有意义）。`MeanReversion::MIN_LOOKBACK`（qb-strategies::validate）
    /// 直接等于这个值，不是巧合，是同一件事的两处引用——见该常量的文档注释。
    pub fn min_lookback(&self) -> usize {
        match self {
            FactorKind::Momentum | FactorKind::Reversal => 2,
            FactorKind::LowVolatility | FactorKind::Zscore => 5,
        }
    }

    /// 注册表里全部因子名（供 qb-cli schema/校验错误信息枚举合法值用，保证唯一权威来源）。
    pub const ALL_NAMES: [&'static str; 4] = ["momentum", "reversal", "low_volatility", "zscore"];
}

/// 单个因子对单个标的的增量状态：一份 `adj_close` 环形缓冲（capacity=lookback+1，
/// momentum/reversal 直接用其首尾计算）+ 一份日收益率滑动统计（capacity=lookback，
/// low_volatility 用其算样本标准差）。两者用同一份价格推入同步维护，O(1) 摊还更新
/// （PRD §3 FR3 增量算子约束，沿用 `qb-strategies::RingSma`/`CsMomentum::History` 的模式）。
#[derive(Debug, Clone)]
pub struct FactorState {
    lookback: usize,
    prices: VecDeque<f64>,
    ret_buf: VecDeque<f64>,
    ret_sum: f64,
    ret_sum_sq: f64,
    /// SPEC-M8-增量.md §1（`zscore`）：滑动窗口=`lookback` 个 `adj_close`**价格本身**
    /// 的和/平方和——跟 `ret_buf`（窗口=`lookback` 个**收益率**，服务 low_volatility）
    /// 是两份独立的滑动统计，容易混淆但不是同一件事：low_volatility 要"收益率的
    /// 波动"，zscore 要"价格相对其自身均值的偏离程度"，分母分子的量纲都不同。
    price_buf: VecDeque<f64>,
    price_sum: f64,
    price_sum_sq: f64,
}

impl FactorState {
    pub fn new(lookback: usize) -> Self {
        FactorState {
            lookback,
            prices: VecDeque::with_capacity(lookback + 1),
            ret_buf: VecDeque::with_capacity(lookback),
            ret_sum: 0.0,
            ret_sum_sq: 0.0,
            price_buf: VecDeque::with_capacity(lookback),
            price_sum: 0.0,
            price_sum_sq: 0.0,
        }
    }

    /// 推入当日 `adj_close`：更新价格环形缓冲，并（若已有上一个价格点）把新产生的日
    /// 收益率计入滑动的和/平方和（用于 O(1) 增量算样本方差，沿用 `RingSma` 的"滑动和"
    /// 思路，这里多维护一份平方和以支持方差）；同时维护 `zscore` 用的价格窗口和/平方和。
    pub fn push(&mut self, adj_close: f64) {
        if let Some(&last) = self.prices.back()
            && last > 0.0
        {
            let ret = adj_close / last - 1.0;
            self.ret_buf.push_back(ret);
            self.ret_sum += ret;
            self.ret_sum_sq += ret * ret;
            if self.ret_buf.len() > self.lookback
                && let Some(old) = self.ret_buf.pop_front()
            {
                self.ret_sum -= old;
                self.ret_sum_sq -= old * old;
            }
        }
        self.prices.push_back(adj_close);
        if self.prices.len() > self.lookback + 1 {
            self.prices.pop_front();
        }

        self.price_buf.push_back(adj_close);
        self.price_sum += adj_close;
        self.price_sum_sq += adj_close * adj_close;
        if self.price_buf.len() > self.lookback
            && let Some(old) = self.price_buf.pop_front()
        {
            self.price_sum -= old;
            self.price_sum_sq -= old * old;
        }
    }

    /// 给定因子种类，计算当日原始分（历史不足 = `None`）。momentum/reversal 需要
    /// `lookback+1` 个价格点（t 与 t-lookback 都要有数据）；low_volatility 同样需要
    /// `lookback+1` 个价格点才能凑出 `lookback` 个日收益率；zscore 只需要 `lookback`
    /// 个价格点本身（不派生收益率），门槛比前两者低一天——因此各分支各自检查自己
    /// 需要的缓冲区长度，不再用一个共享的"至少 lookback+1 个价格点"上级门槛
    /// （早期实现把这个检查提到 `match` 外面，会让 zscore 也被迫多等一天才可用，
    /// 跟 SPEC 定义的 `n=lookback` 对不上）。
    pub fn score(&self, kind: FactorKind) -> Option<f64> {
        match kind {
            FactorKind::Momentum | FactorKind::Reversal => {
                if self.prices.len() < self.lookback + 1 {
                    return None;
                }
                let oldest = *self.prices.front()?;
                let latest = *self.prices.back()?;
                if oldest <= 0.0 {
                    return None;
                }
                let raw = latest / oldest - 1.0;
                Some(if kind == FactorKind::Reversal {
                    -raw
                } else {
                    raw
                })
            }
            FactorKind::LowVolatility => {
                if self.ret_buf.len() < self.lookback {
                    return None;
                }
                let n = self.lookback as f64;
                let mean = self.ret_sum / n;
                // 样本方差 (ddof=1)，与 qb-report::mean_and_sample_std 的口径一致
                // （SPEC-M5 §1："lookback 日的日收益率样本标准差"）。
                let var = ((self.ret_sum_sq - n * mean * mean) / (n - 1.0)).max(0.0);
                Some(-var.sqrt())
            }
            FactorKind::Zscore => {
                if self.price_buf.len() < self.lookback {
                    return None;
                }
                let n = self.lookback as f64;
                let mean = self.price_sum / n;
                let var = ((self.price_sum_sq - n * mean * mean) / (n - 1.0)).max(0.0);
                let std = var.sqrt();
                if std <= 0.0 {
                    // 窗口内价格恒定（方差为 0）：z-score 分母为 0，没有"偏离程度"这个
                    // 概念可言——返回 None（不产生除零的 Inf/NaN），等价于"这天不评估"。
                    return None;
                }
                let latest = *self.price_buf.back()?;
                Some((latest - mean) / std)
            }
        }
    }

    /// 已实现波动率：`lookback` 日窗口日收益率样本标准差（ddof=1），**原始值**（不像
    /// `score(LowVolatility)` 那样取负号——那个负号是"低波动因子分数越高越好"这个排序
    /// 约定的产物，跟"波动率本身多大"是两件事）。SPEC-M23-增量.md §1："波动率估计
    /// 复用 M8 已验证的增量算法...不重新实现滑动方差"——这里复用的就是 `ret_sum`/
    /// `ret_sum_sq` 这份已经被 `LowVolatility` 分支验证过的增量统计量，不是重新写一份。
    ///
    /// 历史不足 `lookback` 个收益率样本时返回 `None`（调用方——`qb_strategies::sizing`
    /// ——把这当作"退化为参与等权分摊"的信号，见该模块文档）。
    pub fn realized_vol(&self) -> Option<f64> {
        if self.ret_buf.len() < self.lookback {
            return None;
        }
        let n = self.lookback as f64;
        let mean = self.ret_sum / n;
        let var = ((self.ret_sum_sq - n * mean * mean) / (n - 1.0)).max(0.0);
        Some(var.sqrt())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 朴素全量重算：对每个下标 i，直接切片重新算一遍，不复用任何增量状态——
    /// 沿用 M1 SMA 数值一致性测试的模式（`qb-strategies::sma::tests::naive_sma`）。
    fn naive_momentum(series: &[f64], lookback: usize) -> Vec<Option<f64>> {
        series
            .iter()
            .enumerate()
            .map(|(i, _)| {
                if i + 1 < lookback + 1 {
                    None
                } else {
                    let oldest = series[i - lookback];
                    let latest = series[i];
                    if oldest > 0.0 {
                        Some(latest / oldest - 1.0)
                    } else {
                        None
                    }
                }
            })
            .collect()
    }

    fn naive_sample_std(xs: &[f64]) -> f64 {
        let n = xs.len();
        let mean = xs.iter().sum::<f64>() / n as f64;
        let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n as f64 - 1.0);
        var.max(0.0).sqrt()
    }

    fn naive_low_vol(series: &[f64], lookback: usize) -> Vec<Option<f64>> {
        // 先把价格序列转成日收益率序列（长度 = series.len()-1，returns[k] 对应
        // series[k+1] 相对 series[k] 的收益率），再对每个下标做朴素窗口标准差。
        let returns: Vec<f64> = series.windows(2).map(|w| w[1] / w[0] - 1.0).collect();
        series
            .iter()
            .enumerate()
            .map(|(i, _)| {
                // 第 i 个价格点对应的收益率下标是 i-1（returns[i-1] = 价格 i-1 -> i 的收益率）。
                // 需要 lookback 个收益率：returns[i-lookback .. i)（0-based，即价格下标
                // i-lookback+1 .. i 之间的收益率），要求 i >= lookback。
                if i < lookback {
                    None
                } else {
                    let window = &returns[i - lookback..i];
                    Some(-naive_sample_std(window))
                }
            })
            .collect()
    }

    #[test]
    fn momentum_matches_naive_recompute_on_random_walk() {
        let series = qb_testkit::random_walk_series(500, 777, 50.0);
        for lookback in [2usize, 10, 60] {
            let expected = naive_momentum(&series, lookback);
            let mut state = FactorState::new(lookback);
            for (i, &v) in series.iter().enumerate() {
                state.push(v);
                let got = state.score(FactorKind::Momentum);
                match (got, expected[i]) {
                    (Some(g), Some(e)) => assert!(
                        (g - e).abs() < 1e-9,
                        "momentum lookback={lookback} idx={i}: got {g}, want {e}"
                    ),
                    (None, None) => {}
                    (g, e) => panic!("momentum lookback={lookback} idx={i}: got {g:?}, want {e:?}"),
                }
            }
        }
    }

    #[test]
    fn reversal_is_negated_momentum() {
        let series = qb_testkit::random_walk_series(300, 42, 20.0);
        let lookback = 10;
        let expected = naive_momentum(&series, lookback);
        let mut state = FactorState::new(lookback);
        for (i, &v) in series.iter().enumerate() {
            state.push(v);
            let got = state.score(FactorKind::Reversal);
            match (got, expected[i]) {
                (Some(g), Some(e)) => {
                    assert!((g - (-e)).abs() < 1e-9, "idx={i}: got {g}, want {}", -e)
                }
                (None, None) => {}
                (g, e) => panic!("idx={i}: got {g:?}, want {e:?}"),
            }
        }
    }

    #[test]
    fn low_volatility_matches_naive_recompute_on_random_walk() {
        let series = qb_testkit::random_walk_series(500, 999, 30.0);
        for lookback in [5usize, 20, 60] {
            let expected = naive_low_vol(&series, lookback);
            let mut state = FactorState::new(lookback);
            for (i, &v) in series.iter().enumerate() {
                state.push(v);
                let got = state.score(FactorKind::LowVolatility);
                match (got, expected[i]) {
                    (Some(g), Some(e)) => assert!(
                        (g - e).abs() < 1e-9,
                        "low_vol lookback={lookback} idx={i}: got {g}, want {e}"
                    ),
                    (None, None) => {}
                    (g, e) => panic!("low_vol lookback={lookback} idx={i}: got {g:?}, want {e:?}"),
                }
            }
        }
    }

    /// SPEC-M23-增量.md §1：`realized_vol()` 是 `score(LowVolatility)` 去掉符号
    /// 的原始值——两者复用同一份增量统计量，这条测试钉住这个恒等关系，不是重新验证
    /// 一遍朴素重算（那个已经被 `low_volatility_matches_naive_recompute_on_random_walk`
    /// 验证过）。
    #[test]
    fn realized_vol_is_unsigned_low_volatility_score() {
        let series = qb_testkit::random_walk_series(300, 555, 40.0);
        let lookback = 20;
        let mut state = FactorState::new(lookback);
        for &v in &series {
            state.push(v);
            match (state.realized_vol(), state.score(FactorKind::LowVolatility)) {
                (Some(rv), Some(lv)) => assert!((rv - (-lv)).abs() < 1e-12),
                (None, None) => {}
                (rv, lv) => panic!(
                    "realized_vol={rv:?} 与 score(LowVolatility)={lv:?} 应同时可用/同时不可用"
                ),
            }
        }
    }

    #[test]
    fn realized_vol_none_before_lookback_returns_filled() {
        // lookback=5 需要 5 个日收益率样本 = 6 个价格点（n 个价格点产生 n-1 个收益率）。
        let mut state = FactorState::new(5);
        for v in [10.0, 10.5, 9.8, 10.2, 9.9] {
            state.push(v); // 5 个价格点 -> 只有 4 个收益率，还不够。
        }
        assert!(
            state.realized_vol().is_none(),
            "只有 4 个收益率窗口点，lookback=5 尚未填满"
        );
        state.push(10.1); // 第 6 个价格点 -> 第 5 个收益率，窗口填满。
        assert!(
            state.realized_vol().is_some(),
            "推入第 6 个价格点后应该已经有 5 个收益率样本可用"
        );
    }

    #[test]
    fn factor_kind_parse_roundtrips_through_name() {
        for &n in FactorKind::ALL_NAMES.iter() {
            let k = FactorKind::parse(n).expect("已注册的名字必须能解析");
            assert_eq!(k.name(), n);
        }
        assert!(FactorKind::parse("not_a_factor").is_none());
    }

    #[test]
    fn min_lookback_matches_spec_table() {
        assert_eq!(FactorKind::Momentum.min_lookback(), 2);
        assert_eq!(FactorKind::Reversal.min_lookback(), 2);
        assert_eq!(FactorKind::LowVolatility.min_lookback(), 5);
        assert_eq!(FactorKind::Zscore.min_lookback(), 5);
    }

    fn naive_zscore(series: &[f64], lookback: usize) -> Vec<Option<f64>> {
        series
            .iter()
            .enumerate()
            .map(|(i, _)| {
                if i + 1 < lookback {
                    return None;
                }
                let window = &series[i + 1 - lookback..=i];
                let mean = window.iter().sum::<f64>() / lookback as f64;
                let std = naive_sample_std(window);
                if std <= 0.0 {
                    None
                } else {
                    Some((series[i] - mean) / std)
                }
            })
            .collect()
    }

    #[test]
    fn zscore_matches_naive_recompute_on_random_walk() {
        // SPEC-M8-增量.md §1："增量实现 + 朴素重算一致性测试"。
        let series = qb_testkit::random_walk_series(500, 2026, 40.0);
        for lookback in [5usize, 20, 60] {
            let expected = naive_zscore(&series, lookback);
            let mut state = FactorState::new(lookback);
            for (i, &v) in series.iter().enumerate() {
                state.push(v);
                let got = state.score(FactorKind::Zscore);
                match (got, expected[i]) {
                    // 容差比 momentum/low_volatility 的 1e-9 松一档（1e-7）：那两个测试的
                    // 增量统计量分别建立在"价格比值"和"日收益率"（量级 ~0.01）上，这里的
                    // `price_sum`/`price_sum_sq` 直接建在价格本身（量级 ~几十）上——
                    // "和的平方 vs 平方的和"相减这个朴素方差公式的相对舍入误差随数值量级
                    // 增大而放大（教科书上的灾难性抵消问题），不是逻辑 bug，是这份增量
                    // 实现在大数值输入下的正常浮点行为；1e-7 仍然远小于任何有意义的 z 分
                    // 差异，足够抓真的实现错误。
                    (Some(g), Some(e)) => assert!(
                        (g - e).abs() < 1e-7,
                        "zscore lookback={lookback} idx={i}: got {g}, want {e}"
                    ),
                    (None, None) => {}
                    (g, e) => panic!("zscore lookback={lookback} idx={i}: got {g:?}, want {e:?}"),
                }
            }
        }
    }

    #[test]
    fn zscore_becomes_available_after_exactly_lookback_prices_not_lookback_plus_one() {
        // 门槛验证（区别于 momentum/low_volatility 都要 lookback+1 个价格点）：zscore
        // 只需要 `lookback` 个价格点就应该产出分数。
        let lookback = 5;
        let mut state = FactorState::new(lookback);
        for v in [10.0, 10.5, 9.8, 10.2, 9.9] {
            // 恰好 5 个不同价格点
            state.push(v);
        }
        assert!(
            state.score(FactorKind::Zscore).is_some(),
            "推入恰好 lookback 个价格点后 zscore 应该已经可用"
        );
    }
}
