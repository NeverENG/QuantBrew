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
}

impl FactorKind {
    /// 配置里的 `name` 字符串 -> 因子种类；未知名字返回 `None`（qb-cli 据此拒绝配置）。
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "momentum" => Some(FactorKind::Momentum),
            "reversal" => Some(FactorKind::Reversal),
            "low_volatility" => Some(FactorKind::LowVolatility),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            FactorKind::Momentum => "momentum",
            FactorKind::Reversal => "reversal",
            FactorKind::LowVolatility => "low_volatility",
        }
    }

    /// 各因子 `lookback` 参数的最小值（SPEC §1 表格："momentum/reversal: lookback>=2"，
    /// "low_volatility: lookback>=5"）。
    pub fn min_lookback(&self) -> usize {
        match self {
            FactorKind::Momentum | FactorKind::Reversal => 2,
            FactorKind::LowVolatility => 5,
        }
    }

    /// 注册表里全部因子名（供 qb-cli schema/校验错误信息枚举合法值用，保证唯一权威来源）。
    pub const ALL_NAMES: [&'static str; 3] = ["momentum", "reversal", "low_volatility"];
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
}

impl FactorState {
    pub fn new(lookback: usize) -> Self {
        FactorState {
            lookback,
            prices: VecDeque::with_capacity(lookback + 1),
            ret_buf: VecDeque::with_capacity(lookback),
            ret_sum: 0.0,
            ret_sum_sq: 0.0,
        }
    }

    /// 推入当日 `adj_close`：更新价格环形缓冲，并（若已有上一个价格点）把新产生的日
    /// 收益率计入滑动的和/平方和（用于 O(1) 增量算样本方差，沿用 `RingSma` 的"滑动和"
    /// 思路，这里多维护一份平方和以支持方差）。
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
    }

    /// 给定因子种类，计算当日原始分（历史不足 = `None`）。momentum/reversal 需要
    /// `lookback+1` 个价格点（t 与 t-lookback 都要有数据）；low_volatility 同样需要
    /// `lookback+1` 个价格点才能凑出 `lookback` 个日收益率。
    pub fn score(&self, kind: FactorKind) -> Option<f64> {
        let capacity = self.lookback + 1;
        if self.prices.len() < capacity {
            return None;
        }
        match kind {
            FactorKind::Momentum | FactorKind::Reversal => {
                let oldest = *self.prices.front()?;
                let latest = *self.prices.back()?;
                if oldest <= 0.0 {
                    return None;
                }
                let raw = latest / oldest - 1.0;
                Some(if kind == FactorKind::Reversal { -raw } else { raw })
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
        }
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
                (Some(g), Some(e)) => assert!((g - (-e)).abs() < 1e-9, "idx={i}: got {g}, want {}", -e),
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
    }
}
