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

/// 读取单个品种的 CSV 行情文件并执行质检（SPEC §2，SPEC-M2-增量.md v2 §1.1 §2）。
///
/// CSV 表头（v2）：`date,open,high,low,close,volume,amount,adj_close`。行号约定：
/// 表头是第 1 行，第一条数据行是第 2 行（与常见编辑器/`less -N` 的行号一致，便于用户
/// 定位报错行）。注意：v2 不再对 `adj_close` 做"单调不减"检查——v1 草案曾经假设
/// adj_close 是"原始价 × 单调不减的因子"，但数据侦查证明腾讯复权是仿射口径
/// `adj = α×raw + β`，对应的 adj_close 序列本身并不保证单调关系，那个检查已随
/// factor 方案一起作废（见 SPEC-M2-增量.md v2 §0 引言）。公司行为事件改由独立的
/// `{symbol}_events.csv` 提供，见 [`crate::events`]。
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
    // 该游标不前移，避免坏行污染后续行的判断（见项目说明第 12 条）。
    let mut prev_date: Option<NaiveDate> = None;

    for (idx, result) in rdr.records().enumerate() {
        let line = idx + 2; // 表头占第 1 行
        let record = match result {
            Ok(r) => r,
            Err(e) => {
                if mode == CheckMode::Lenient {
                    eprintln!(
                        "warning: {}:{line}: CSV 解析错误，已跳过: {e}",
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
    // v2 新增列：SPEC-M2-增量.md v2 §1.1 明确表头新增 adj_close，作为必需列（无缺省值
    // 兜底）——数据侧应始终产出 v2 格式；旧版 7 列 CSV 在这里会因缺字段而报 Parse 错误，
    // 不会被静默按 close 处理掉。SPEC-M5.5-打磨.md §4 明确点名这一条："数据文件缺列
    // （旧 v1 格式）时的错误要明确指出这是 M2 之前的旧格式，用 scripts/ 管道重新生成"
    // ——所以这里不复用 `get`/`parse_f64` 的通用"缺少字段"措辞，单独给一条更具体、
    // 指名道姓的错误信息。
    if record.get(7).is_none() {
        return Err(
            "缺少字段 `adj_close`：这是 M2 之前的旧版数据格式（7 列，无复权价列），\
            不是本次质检坏了——用 scripts/ 目录下的数据处理管道（fetch_ashare.py 等）\
            重新生成 8 列的 v2 格式 CSV（表头需含 adj_close 列）"
                .to_string(),
        );
    }
    let adj_close = parse_f64(7, "adj_close")?;

    Ok(Bar {
        date,
        open,
        high,
        low,
        close,
        volume,
        amount,
        adj_close,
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
    // 原始价（bfq）必须 > 0。一串内部自洽的负价（low<=open<=high 全为负）能穿透下面的
    // OHLC 一致性检查，所以价格符号必须单独检查。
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
            "价格非正（原始价必须 > 0）：{}",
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
    // SPEC-M2-增量.md v2 §2：adj_close > 0。
    if bar.adj_close <= 0.0 {
        return Err(format!("adj_close 非正：adj_close={}", bar.adj_close));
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
        let bars =
            qb_testkit::random_walk_bars(20, 1, NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(), 10.0);
        write_bars_csv(&path, &bars).unwrap();
        let loaded = load_bars_csv(&path, CheckMode::Strict).unwrap();
        assert_eq!(loaded.len(), 20);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn strict_mode_reports_out_of_order_dates_with_line_number() {
        let path = tmp_path("unordered.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount,adj_close").unwrap();
        writeln!(f, "2020-01-02,10,10,10,10,100,1000,10").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000,10").unwrap(); // 乱序：line 3
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(":3:"), "错误信息应包含行号 3，实际: {msg}");
        assert!(
            msg.contains("递增"),
            "错误信息应指出日期未递增，实际: {msg}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn strict_mode_reports_ohlc_contradiction_with_line_number() {
        let path = tmp_path("bad_ohlc.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount,adj_close").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000,10").unwrap();
        // high(9) < open(10)：line 3
        writeln!(f, "2020-01-02,10,9,8,9,100,1000,9").unwrap();
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(":3:"), "错误信息应包含行号 3，实际: {msg}");
        assert!(
            msg.contains("OHLC"),
            "错误信息应指出 OHLC 不一致，实际: {msg}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn lenient_mode_skips_bad_rows_without_poisoning_cursor() {
        let path = tmp_path("lenient.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount,adj_close").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000,10").unwrap();
        writeln!(f, "2020-01-02,10,9,8,9,100,1000,9").unwrap(); // 坏行：OHLC 矛盾，应跳过
        writeln!(f, "2020-01-03,10,10,10,10,100,1000,10").unwrap(); // 相对 01-01 仍是递增的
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
        writeln!(f, "date,open,high,low,close,volume,amount,adj_close").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000,10").unwrap();
        // 原始价出现负数：line 3
        writeln!(f, "2020-01-02,-1,-0.5,-2,-1,100,1000,-1").unwrap();
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(":3:"), "错误信息应包含行号 3，实际: {msg}");
        assert!(
            msg.contains("价格非正"),
            "错误信息应指出价格非正，实际: {msg}"
        );
        assert!(
            msg.contains("open=-1"),
            "错误信息应包含具体字段值，实际: {msg}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn zero_volume_is_rejected() {
        let path = tmp_path("zero_volume.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount,adj_close").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,0,0,10").unwrap();
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        assert!(err.to_string().contains("成交量非正"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn missing_adj_close_column_is_a_clear_parse_error() {
        // 旧版 v1 (7 列) CSV：adj_close 缺失应该报清晰的"缺少字段"错误，而不是静默当作 close。
        let path = tmp_path("v1_no_adj_close.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000").unwrap();
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("adj_close"),
            "错误信息应指出缺少 adj_close 字段，实际: {msg}"
        );
        // SPEC-M5.5-打磨.md §4："数据文件缺列（旧 v1 格式）时的错误要明确指出这是
        // M2 之前的旧格式，用 scripts/ 管道重新生成"。
        assert!(
            msg.contains("M2 之前"),
            "错误信息应指出这是 M2 之前的旧格式，实际: {msg}"
        );
        assert!(
            msg.contains("scripts/"),
            "错误信息应指向 scripts/ 数据管道，实际: {msg}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn non_positive_adj_close_is_rejected() {
        let path = tmp_path("bad_adj_close.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "date,open,high,low,close,volume,amount,adj_close").unwrap();
        writeln!(f, "2020-01-01,10,10,10,10,100,1000,0.0").unwrap();
        drop(f);

        let err = load_bars_csv(&path, CheckMode::Strict).unwrap_err();
        assert!(err.to_string().contains("adj_close 非正"));
        std::fs::remove_file(&path).ok();
    }
}
