//! 锚点质检（SPEC-M2 §2，"D1 内核化"）：把原来外部脚本（`scripts/validate_ashare.py`）
//! 做的"这批数据看起来靠谱吗"检查搬进内核，成为加载流程的一等步骤而非事后旁路脚本。

use qb_core::{Bar, Symbol};
use serde::Deserialize;

use crate::error::DataError;
use crate::loader::CheckMode;

fn default_max_daily_move() -> f64 {
    0.21
}

/// 对应配置里的 `[data.sanity]` 表（SPEC-M2 §2）。
///
/// 裁量决定：SPEC 给出的示例是一张不按品种区分的扁平表；本实现原样保持扁平——一个配置
/// 对一批品种统一套用同一组锚点阈值。M1/M2 的示例配置都只声明一个品种，不受此限制；
/// 真要支持"每个品种各自的锚点区间"需要按 symbol 建表，留作 M3 的 TODO。
#[derive(Debug, Clone, Deserialize)]
pub struct SanityConfig {
    #[serde(default = "default_max_daily_move")]
    pub max_daily_move: f64,
    #[serde(default)]
    pub last_close_range: Option<[f64; 2]>,
}

impl Default for SanityConfig {
    fn default() -> Self {
        SanityConfig {
            max_daily_move: default_max_daily_move(),
            last_close_range: None,
        }
    }
}

/// 检查一个品种的 bar 序列是否符合锚点区间。`mode == Lenient` 时降级为警告，不中断加载。
pub fn check_sanity(
    symbol: &Symbol,
    bars: &[Bar],
    cfg: &SanityConfig,
    mode: CheckMode,
) -> Result<(), DataError> {
    for w in bars.windows(2) {
        let prev = w[0].adj_close;
        let cur = w[1].adj_close;
        if prev <= 0.0 {
            continue;
        }
        let mv = (cur - prev).abs() / prev;
        if mv > cfg.max_daily_move {
            let message = format!(
                "{} 复权价单日波动 {:.2}% 超过锚点上限 {:.2}%（prev_adj_close={prev}, cur_adj_close={cur}）",
                w[1].date,
                mv * 100.0,
                cfg.max_daily_move * 100.0
            );
            report(symbol, message, mode)?;
        }
    }

    if let Some([lo, hi]) = cfg.last_close_range
        && let Some(last) = bars.last()
        && !(lo <= last.close && last.close <= hi)
    {
        let message = format!(
            "最新原始收盘 {}（{}）不在锚点区间 [{lo}, {hi}] 内",
            last.close, last.date
        );
        report(symbol, message, mode)?;
    }

    Ok(())
}

fn report(symbol: &Symbol, message: String, mode: CheckMode) -> Result<(), DataError> {
    if mode == CheckMode::Lenient {
        eprintln!("warning: {symbol} 锚点质检: {message}");
        Ok(())
    } else {
        Err(DataError::Sanity {
            symbol: symbol.clone(),
            message,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
    }

    fn bar(date: NaiveDate, close: f64) -> Bar {
        Bar {
            date,
            open: close,
            high: close,
            low: close,
            close,
            volume: 100.0,
            amount: 1000.0,
            adj_close: close,
        }
    }

    #[test]
    fn last_close_range_violation_rejected_in_strict_mode() {
        let symbol = Symbol::from("600519");
        let bars = vec![bar(d(1), 10.0), bar(d(2), 10.0)];
        let cfg = SanityConfig {
            max_daily_move: 0.21,
            last_close_range: Some([1000.0, 2000.0]),
        };
        let err = check_sanity(&symbol, &bars, &cfg, CheckMode::Strict).unwrap_err();
        assert!(matches!(err, DataError::Sanity { .. }));
    }

    #[test]
    fn last_close_range_violation_only_warns_in_lenient_mode() {
        let symbol = Symbol::from("600519");
        let bars = vec![bar(d(1), 10.0), bar(d(2), 10.0)];
        let cfg = SanityConfig {
            max_daily_move: 0.21,
            last_close_range: Some([1000.0, 2000.0]),
        };
        let result = check_sanity(&symbol, &bars, &cfg, CheckMode::Lenient);
        assert!(result.is_ok());
    }

    #[test]
    fn max_daily_move_violation_rejected() {
        let symbol = Symbol::from("AAA");
        // 单日复权价从 10.0 跳到 15.0：涨幅 50% > 21%
        let bars = vec![bar(d(1), 10.0), bar(d(2), 15.0)];
        let cfg = SanityConfig {
            max_daily_move: 0.21,
            last_close_range: None,
        };
        let err = check_sanity(&symbol, &bars, &cfg, CheckMode::Strict).unwrap_err();
        assert!(matches!(err, DataError::Sanity { .. }));
    }

    #[test]
    fn within_anchors_passes() {
        let symbol = Symbol::from("510300");
        let bars = vec![bar(d(1), 4.0), bar(d(2), 4.1)];
        let cfg = SanityConfig {
            max_daily_move: 0.21,
            last_close_range: Some([3.0, 6.0]),
        };
        assert!(check_sanity(&symbol, &bars, &cfg, CheckMode::Strict).is_ok());
    }
}
