//! 公司行为事件加载（SPEC-M2-增量.md v2 §1.2 §2）：从独立的 `{symbol}_events.csv`
//! 文件加载分红/送转事件，替代 v1 草案里"从 adj_factor 跳变反推"的方案（腾讯复权是
//! 仿射口径，单一乘法因子合成法已被证伪并作废，见 SPEC-M2-增量.md v2 引言）。

use std::collections::BTreeSet;
use std::path::Path;

use chrono::NaiveDate;
use qb_core::{CorporateEvent, Symbol};

use crate::error::DataError;
use crate::loader::CheckMode;

/// 读取一个品种的公司行为事件文件。
///
/// CSV 表头：`ex_date,cash_per_share,share_ratio`。行号约定与 [`crate::load_bars_csv`]
/// 一致（表头第 1 行，首条数据第 2 行）。质检（SPEC §2）：`cash_per_share >= 0`、
/// `share_ratio > 0`；违反时 Strict 模式报错并终止，Lenient 模式跳过该行并警告。
/// "无事件的品种给只有表头的空文件"对应返回空 Vec（不是错误）。
pub fn load_events_csv(
    path: &Path,
    symbol: &Symbol,
    mode: CheckMode,
) -> Result<Vec<CorporateEvent>, DataError> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_path(path)
        .map_err(|e| DataError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::other(e.to_string()),
        })?;

    let mut events = Vec::new();
    for (idx, result) in rdr.records().enumerate() {
        let line = idx + 2;
        let record = match result {
            Ok(r) => r,
            Err(e) => {
                if mode == CheckMode::Lenient {
                    eprintln!(
                        "warning: {}:{line}: 事件文件解析错误，已跳过: {e}",
                        path.display()
                    );
                    continue;
                }
                return Err(DataError::Parse {
                    path: path.to_path_buf(),
                    line,
                    message: e.to_string(),
                });
            }
        };

        match parse_event_row(symbol, &record) {
            Ok(ev) => match check_event(&ev) {
                Ok(()) => events.push(ev),
                Err(message) => {
                    if mode == CheckMode::Lenient {
                        eprintln!("warning: {}:{line}: {message}，已跳过该行", path.display());
                        continue;
                    }
                    return Err(DataError::Quality {
                        path: path.to_path_buf(),
                        line,
                        message,
                    });
                }
            },
            Err(message) => {
                if mode == CheckMode::Lenient {
                    eprintln!("warning: {}:{line}: {message}，已跳过该行", path.display());
                    continue;
                }
                return Err(DataError::Parse {
                    path: path.to_path_buf(),
                    line,
                    message,
                });
            }
        }
    }

    // 按 ex_date 排序，保证下游（MarketData 按日期索引）确定性；文件本身不强制要求
    // 已排序（这不是"逐行流式质检"，只是一次性小文件，排序成本可忽略）。
    events.sort_by_key(|e| e.ex_date);
    Ok(events)
}

fn parse_event_row(symbol: &Symbol, record: &csv::StringRecord) -> Result<CorporateEvent, String> {
    let get = |i: usize, name: &str| -> Result<&str, String> {
        record.get(i).ok_or_else(|| format!("缺少字段 `{name}`"))
    };

    let date_s = get(0, "ex_date")?;
    let ex_date = NaiveDate::parse_from_str(date_s, "%Y-%m-%d")
        .map_err(|e| format!("日期 `{date_s}` 格式非法（期望 YYYY-MM-DD）: {e}"))?;

    let parse_f64 = |i: usize, name: &str| -> Result<f64, String> {
        let s = get(i, name)?;
        s.parse::<f64>()
            .map_err(|e| format!("字段 `{name}` 值 `{s}` 非法浮点数: {e}"))
    };

    let cash_per_share = parse_f64(1, "cash_per_share")?;
    let share_ratio = parse_f64(2, "share_ratio")?;

    Ok(CorporateEvent {
        symbol: symbol.clone(),
        ex_date,
        cash_per_share,
        share_ratio,
    })
}

fn check_event(ev: &CorporateEvent) -> Result<(), String> {
    if ev.cash_per_share < 0.0 {
        return Err(format!(
            "cash_per_share 为负（{}），负分红没有意义，拒绝",
            ev.cash_per_share
        ));
    }
    if ev.share_ratio <= 0.0 {
        return Err(format!(
            "share_ratio 非正（{}），送转比必须 > 0，拒绝",
            ev.share_ratio
        ));
    }
    Ok(())
}

/// ex_date 必须是该品种的交易日，否则**只警告不阻断**（SPEC §2 原文："给出警告"，
/// 与 cash_per_share/share_ratio 的硬性拒绝不同——事件日期落在数据窗口之外或恰好是
/// 数据缺口，仍然是可用的信息，不应该让整次加载失败）。
pub fn warn_non_trading_ex_dates(
    symbol: &Symbol,
    events: &[CorporateEvent],
    trading_dates: &BTreeSet<NaiveDate>,
) {
    for ev in events {
        if !trading_dates.contains(&ev.ex_date) {
            eprintln!(
                "warning: {symbol} 的公司行为事件 ex_date={} 不是该品种已加载的交易日，仍会保留该事件（引擎在该日无 bar 时如何处理见 qb-engine 文档）",
                ev.ex_date
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp_path(name: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "qb-data-events-test-{}-{}",
            std::process::id(),
            name
        ));
        p
    }

    #[test]
    fn loads_valid_events_csv() {
        let path = tmp_path("valid.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "ex_date,cash_per_share,share_ratio").unwrap();
        writeln!(f, "2024-01-03,0.48,1.0").unwrap();
        writeln!(f, "2024-06-01,0.0,1.5").unwrap();
        drop(f);

        let symbol = Symbol::from("DDD");
        let events = load_events_csv(&path, &symbol, CheckMode::Strict).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].symbol, symbol);
        assert!((events[0].cash_per_share - 0.48).abs() < 1e-9);
        assert!((events[1].share_ratio - 1.5).abs() < 1e-9);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn empty_events_file_is_valid_and_yields_no_events() {
        let path = tmp_path("empty.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "ex_date,cash_per_share,share_ratio").unwrap();
        drop(f);

        let symbol = Symbol::from("ETF1");
        let events = load_events_csv(&path, &symbol, CheckMode::Strict).unwrap();
        assert!(events.is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn negative_cash_per_share_is_rejected_with_line_number() {
        let path = tmp_path("negative_cash.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "ex_date,cash_per_share,share_ratio").unwrap();
        writeln!(f, "2024-01-03,-0.10,1.0").unwrap(); // line 2
        drop(f);

        let symbol = Symbol::from("DDD");
        let err = load_events_csv(&path, &symbol, CheckMode::Strict).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(":2:"), "错误信息应包含行号 2，实际: {msg}");
        assert!(msg.contains("负"), "错误信息应指出负分红，实际: {msg}");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn non_positive_share_ratio_is_rejected() {
        let path = tmp_path("bad_ratio.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "ex_date,cash_per_share,share_ratio").unwrap();
        writeln!(f, "2024-01-03,0.0,0.0").unwrap();
        drop(f);

        let symbol = Symbol::from("DDD");
        let err = load_events_csv(&path, &symbol, CheckMode::Strict).unwrap_err();
        assert!(err.to_string().contains("share_ratio"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn lenient_mode_skips_bad_event_rows() {
        let path = tmp_path("lenient.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "ex_date,cash_per_share,share_ratio").unwrap();
        writeln!(f, "2024-01-03,-1.0,1.0").unwrap(); // 坏行，应跳过
        writeln!(f, "2024-06-01,0.5,1.0").unwrap();
        drop(f);

        let symbol = Symbol::from("DDD");
        let events = load_events_csv(&path, &symbol, CheckMode::Lenient).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].ex_date,
            NaiveDate::from_ymd_opt(2024, 6, 1).unwrap()
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn events_are_sorted_by_ex_date() {
        let path = tmp_path("unsorted.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "ex_date,cash_per_share,share_ratio").unwrap();
        writeln!(f, "2024-06-01,0.5,1.0").unwrap();
        writeln!(f, "2024-01-03,0.48,1.0").unwrap();
        drop(f);

        let symbol = Symbol::from("DDD");
        let events = load_events_csv(&path, &symbol, CheckMode::Strict).unwrap();
        assert_eq!(
            events[0].ex_date,
            NaiveDate::from_ymd_opt(2024, 1, 3).unwrap()
        );
        assert_eq!(
            events[1].ex_date,
            NaiveDate::from_ymd_opt(2024, 6, 1).unwrap()
        );
        std::fs::remove_file(&path).ok();
    }
}
