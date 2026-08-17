use std::path::Path;

use chrono::NaiveDate;
use qb_core::Bar;

use crate::error::DataError;

/// 质检失败时的处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckMode {
    /// 默认：发现问题立即报错退出，附带出错行号。
    Strict,
    /// `--lenient`：质检失败的行降级为警告并跳过（不计入结果，也不参与后续行的单调性判断）。
    Lenient,
}

/// 读取单个品种的 CSV 行情文件并执行质检（SPEC §2）。
///
/// CSV 表头：`date,open,high,low,close,volume,amount`。行号约定：表头是第 1 行，
/// 第一条数据行是第 2 行（与常见编辑器/`less -N` 的行号一致，便于用户定位报错行）。
pub fn load_bars_csv(path: &Path, mode: CheckMode) -> Result<Vec<Bar>, DataError> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_path(path)
        .map_err(|e| DataError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::other(e.to_string()),
        })?;

    let mut bars = Vec::new();
    // 上一条"通过质检"的行的日期，用于严格递增判断。裁量决定：lenient 模式跳过坏行时，
    // 该游标不前移，避免坏行污染后续行的单调性判断（见项目说明第 12 条）。
    let mut prev_date: Option<NaiveDate> = None;

    for (idx, result) in rdr.records().enumerate() {
        let line = idx + 2; // 表头占第 1 行
        let record = match result {
            Ok(r) => r,
            Err(e) => {
                if mode == CheckMode::Lenient {
                    eprintln!("warning: {}:{line}: CSV 解析错误，已跳过: {e}", path.display());
                    continue;
                }
                return Err(DataError::Parse {
                    path: path.to_path_buf(),
                    line,
                    message: e.to_string(),
                });
            }
        };

        match parse_row(&record) {
            Ok(bar) => match check_bar(&bar, prev_date) {
                Ok(()) => {
                    prev_date = Some(bar.date);
                    bars.push(bar);
                }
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

    Ok(bars)
}

fn parse_row(record: &csv::StringRecord) -> Result<Bar, String> {
    let get = |i: usize, name: &str| -> Result<&str, String> {
        record.get(i).ok_or_else(|| format!("缺少字段 `{name}`"))
    };

    let date_s = get(0, "date")?;
    let date = NaiveDate::parse_from_str(date_s, "%Y-%m-%d")
        .map_err(|e| format!("日期 `{date_s}` 格式非法（期望 YYYY-MM-DD）: {e}"))?;

    let parse_f64 = |i: usize, name: &str| -> Result<f64, String> {
        let s = get(i, name)?;
        s.parse::<f64>()
            .map_err(|e| format!("字段 `{name}` 值 `{s}` 非法浮点数: {e}"))
    };

    let open = parse_f64(1, "open")?;
    let high = parse_f64(2, "high")?;
    let low = parse_f64(3, "low")?;
    let close = parse_f64(4, "close")?;
    let volume = parse_f64(5, "volume")?;
    let amount = parse_f64(6, "amount")?;

    Ok(Bar {
        date,
        open,
        high,
        low,
        close,
        volume,
        amount,
    })
}

fn check_bar(bar: &Bar, prev_date: Option<NaiveDate>) -> Result<(), String> {
    if let Some(pd) = prev_date
        && bar.date <= pd
    {
        return Err(format!(
            "日期未严格递增：{} 不晚于上一条通过质检的日期 {}",
            bar.date, pd
        ));
    }
    // 前复权价必须 > 0。真实数据源（腾讯 qfq 前复权）对高分红股可能产生负价格
    // （见 docs/PROCESSING.md D5），一串内部自洽的负价（low<=open<=high 全为负）
    // 能穿透下面的 OHLC 一致性检查，所以价格符号必须单独检查。
    let mut bad_fields = Vec::new();
    if bar.open <= 0.0 {
        bad_fields.push(format!("open={}", bar.open));
    }
    if bar.high <= 0.0 {
        bad_fields.push(format!("high={}", bar.high));
    }
    if bar.low <= 0.0 {
        bad_fields.push(format!("low={}", bar.low));
    }
    if bar.close <= 0.0 {
        bad_fields.push(format!("close={}", bar.close));
    }
    if !bad_fields.is_empty() {
        return Err(format!(
            "价格非正（前复权价必须 > 0）：{}",
            bad_fields.join(", ")
        ));
    }
    if !(bar.low <= bar.open && bar.open <= bar.high) {
        return Err(format!(
            "OHLC 不一致：low({}) <= open({}) <= high({}) 不成立",
            bar.low, bar.open, bar.high
        ));
    }
    if !(bar.low <= bar.close && bar.close <= bar.high) {
        return Err(format!(
            "OHLC 不一致：low({}) <= close({}) <= high({}) 不成立",
            bar.low, bar.close, bar.high
        ));
    }
    if bar.volume <= 0.0 {
        return Err(format!("成交量非正：volume={}", bar.volume));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use qb_testkit::write_bars_csv;
    use std::io::Write;

    fn tmp_path(name: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("qb-data-test-{}-{}", std::process::id(), name));
        p
    }

    #[test]
    fn loads_valid_csv() {
        let path = tmp_path("valid.csv");
        let bars = qb_testkit::random_walk_bars(20, 1, NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(), 10.0);
        write_bars_csv(&path, &bars).unwrap();
        let loaded = load_bars_csv(&path, CheckMode::Strict).unwrap();
        assert_eq!(loaded.len(), 20);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn strict_mode_reports_out_of_order_dates_with_line_number() {
        let path = tmp_path("unordered.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount").unwrap();
        writeln!(f, "2020-01-02,10,10,10,10,100,1000").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000").unwrap(); // 乱序：line 3
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(":3:"), "错误信息应包含行号 3，实际: {msg}");
        assert!(msg.contains("递增"), "错误信息应指出日期未递增，实际: {msg}");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn strict_mode_reports_ohlc_contradiction_with_line_number() {
        let path = tmp_path("bad_ohlc.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000").unwrap();
        // high(9) < open(10)：line 3
        writeln!(f, "2020-01-02,10,9,8,9,100,1000").unwrap();
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(":3:"), "错误信息应包含行号 3，实际: {msg}");
        assert!(msg.contains("OHLC"), "错误信息应指出 OHLC 不一致，实际: {msg}");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn lenient_mode_skips_bad_rows_without_poisoning_cursor() {
        let path = tmp_path("lenient.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000").unwrap();
        writeln!(f, "2020-01-02,10,9,8,9,100,1000").unwrap(); // 坏行：OHLC 矛盾，应跳过
        writeln!(f, "2020-01-03,10,10,10,10,100,1000").unwrap(); // 相对 01-01 仍是递增的
        drop(f);

        let bars = load_bars_csv(&path, CheckMode::Lenient).unwrap();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].date, NaiveDate::from_ymd_opt(2020, 1, 1).unwrap());
        assert_eq!(bars[1].date, NaiveDate::from_ymd_opt(2020, 1, 3).unwrap());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn negative_price_is_rejected_with_line_number() {
        let path = tmp_path("negative_price.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000").unwrap();
        // 前复权价出现负数（高分红股 qfq 复权可能产生，见 docs/PROCESSING.md D5）：line 3
        writeln!(f, "2020-01-02,-1,-0.5,-2,-1,100,1000").unwrap();
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(":3:"), "错误信息应包含行号 3，实际: {msg}");
        assert!(msg.contains("价格非正"), "错误信息应指出价格非正，实际: {msg}");
        assert!(msg.contains("open=-1"), "错误信息应包含具体字段值，实际: {msg}");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn zero_volume_is_rejected() {
        let path = tmp_path("zero_volume.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,0,0").unwrap();
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        assert!(err.to_string().contains("成交量非正"));
        std::fs::remove_file(&path).ok();
    }
}
