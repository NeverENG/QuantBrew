use std::collections::VecDeque;

/// 增量 SMA：环形缓冲 + 滑动和，O(1) 摊还更新（PRD §3 FR3 增量算子约束）。
#[derive(Debug, Clone)]
pub struct RingSma {
    window: usize,
    buf: VecDeque<f64>,
    sum: f64,
}

impl RingSma {
    pub fn new(window: usize) -> Self {
        assert!(window > 0, "SMA 窗口必须 > 0");
        RingSma {
            window,
            buf: VecDeque::with_capacity(window),
            sum: 0.0,
        }
    }

    /// 推入一个新值，返回窗口填满后的当前 SMA（未填满时为 None）。
    pub fn push(&mut self, value: f64) -> Option<f64> {
        self.buf.push_back(value);
        self.sum += value;
        if self.buf.len() > self.window
            && let Some(old) = self.buf.pop_front()
        {
            self.sum -= old;
        }
        if self.buf.len() == self.window {
            Some(self.sum / self.window as f64)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive_sma(series: &[f64], window: usize) -> Vec<Option<f64>> {
        series
            .iter()
            .enumerate()
            .map(|(i, _)| {
                if i + 1 < window {
                    None
                } else {
                    let slice = &series[i + 1 - window..=i];
                    Some(slice.iter().sum::<f64>() / window as f64)
                }
            })
            .collect()
    }

    #[test]
    fn matches_naive_recompute_on_random_walk() {
        // 固定种子的线性同余生成器（qb-testkit::Lcg），不引入 `rand`，1000 个点，逐点比对。
        let series = qb_testkit::random_walk_series(1000, 12345, 100.0);
        for window in [1usize, 5, 20, 60] {
            let expected = naive_sma(&series, window);
            let mut sma = RingSma::new(window);
            for (i, &v) in series.iter().enumerate() {
                let got = sma.push(v);
                match (got, expected[i]) {
                    (Some(g), Some(e)) => {
                        assert!(
                            (g - e).abs() < 1e-9,
                            "window={window} idx={i}: got {g}, want {e}"
                        );
                    }
                    (None, None) => {}
                    (g, e) => panic!("window={window} idx={i}: got {g:?}, want {e:?}"),
                }
            }
        }
    }
}
