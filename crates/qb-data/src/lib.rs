//! qb-data：CSV 加载 + 质检 + 多品种按日期归并（SPEC §2，SPEC-M2-增量.md v2：v2 行情
//! schema、独立的公司行为事件文件、锚点质检）。
//!
//! 依赖方向：`qb-data -> qb-core`，不反向、不依赖 qb-engine/qb-strategies。

mod error;
mod events;
mod loader;
mod market_data;
mod sanity;
mod universe;

pub use error::DataError;
pub use events::load_events_csv;
pub use loader::{CheckMode, load_bars_csv};
pub use market_data::MarketData;
pub use sanity::{SanityConfig, check_sanity};
pub use universe::{
    PointInTimeUniverseAssembly, UniverseAssembly, load_point_in_time_universe_market_data,
    load_universe_market_data,
};

// `derive_events_path`/`check_symbol_files`/`CheckSummary` 已经是本模块（`lib.rs`）
// 自己定义的 `pub` 项，不需要额外 `pub use`——它们在 crate 根命名空间已经可见
// （`qb_data::derive_events_path` / `qb_data::check_symbol_files`）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use qb_core::Symbol;

/// 由行情 CSV 路径推导同目录下的公司行为事件文件路径：
/// `.../{symbol}_daily.csv` -> `.../{symbol}_events.csv`（SPEC-M2-增量.md v2 §1.2 的
/// 命名约定）。如果文件名不是 `..._daily.csv` 形态，退化为在同一文件名主干后加
/// `_events.csv` 后缀。`pub`：SPEC-M5.5-打磨.md §2 的 `quantbrew check` 扩展要用同一条
/// 推导规则去找 events 文件，不能自己在 qb-cli 里重新写一遍（"两处推导规则不小心分叉"
/// 是比"没有这个功能"更糟的错误）。
pub fn derive_events_path(bars_path: &Path) -> PathBuf {
    let dir = bars_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = bars_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = stem.strip_suffix("_daily").unwrap_or(&stem);
    dir.join(format!("{base}_events.csv"))
}

/// 按 `symbol -> csv 路径` 加载、质检、加载公司行为事件并归并为 [`MarketData`]。
///
/// 每个品种的处理顺序：
/// 1. `load_bars_csv`（逐行质检，含 adj_close > 0）；
/// 2. 按约定推导同目录下的 `{symbol}_events.csv` 并加载（文件不存在时视为"该品种无
///    公司行为"，返回空事件列表——裁量决定：数据契约要求"无事件的品种给只有表头的空
///    文件"，但内核对文件缺失采取宽容退化而非报错，便于数据侧尚未覆盖全部品种时内核
///    仍可用，见项目说明）；
/// 3. `warn_non_trading_ex_dates`（ex_date 不是交易日只警告，不阻断）；
/// 4. 若提供 `sanity` 配置，执行锚点质检。
///
/// `sanity` 为 `None` 时跳过锚点质检（SPEC 原文"配置可选"）。
pub fn load_market_data<P: AsRef<Path>>(
    files: &BTreeMap<Symbol, P>,
    mode: CheckMode,
    sanity: Option<&SanityConfig>,
) -> Result<MarketData, DataError> {
    let mut series = BTreeMap::new();
    let mut all_events = Vec::new();
    for (symbol, path) in files {
        let bars_path = path.as_ref();
        let bars = load_bars_csv(bars_path, mode)?;

        let events_path = derive_events_path(bars_path);
        let events = if events_path.exists() {
            let evs = load_events_csv(&events_path, symbol, mode)?;
            let trading_dates: BTreeSet<_> = bars.iter().map(|b| b.date).collect();
            events::warn_non_trading_ex_dates(symbol, &evs, &trading_dates);
            evs
        } else {
            eprintln!(
                "warning: {symbol} 未找到公司行为事件文件 {}，按无公司行为处理",
                events_path.display()
            );
            Vec::new()
        };

        if let Some(cfg) = sanity {
            check_sanity(symbol, &bars, cfg, mode)?;
        }

        all_events.extend(events);
        series.insert(symbol.clone(), bars);
    }
    Ok(MarketData::from_series(series).with_corporate_events(all_events))
}

/// `quantbrew check <csv_path>` 的质检结果摘要（SPEC-M5.5-打磨.md §2）。
#[derive(Debug, Clone)]
pub struct CheckSummary {
    pub bars_rows: usize,
    /// `None` = 没找到匹配的 events 文件（按无公司行为处理，不是错误）；
    /// `Some((path, rows))` = 找到了，`rows` 是通过质检的事件行数。
    pub events: Option<(PathBuf, usize)>,
}

/// `quantbrew check` 的核心：质检一个品种的行情 CSV，**同时**（若存在）质检同目录下
/// 按命名约定推导出的 events CSV，并做 daily↔events 交叉检查（事件日必须存在于行情
/// 日期轴——SPEC §2："覆盖 events.csv 与 daily↔events 交叉检查"）。
///
/// 走的是跟 `load_market_data` 完全同一套代码路径（`load_bars_csv` / `derive_events_path`
/// / `load_events_csv` / `warn_non_trading_ex_dates`），不是重新实现一遍质检逻辑——
/// SPEC 原文明确要求"输出与 run 前置质检同一套代码路径"，两边分叉是比没有这个命令
/// 更糟的结果（两套质检各查各的，用户会被不一致的结论误导）。
pub fn check_symbol_files(
    symbol: &Symbol,
    bars_path: &Path,
    mode: CheckMode,
) -> Result<CheckSummary, DataError> {
    let bars = load_bars_csv(bars_path, mode)?;

    let events_path = derive_events_path(bars_path);
    let events = if events_path.exists() {
        let evs = load_events_csv(&events_path, symbol, mode)?;
        let trading_dates: BTreeSet<_> = bars.iter().map(|b| b.date).collect();
        events::warn_non_trading_ex_dates(symbol, &evs, &trading_dates);
        Some((events_path, evs.len()))
    } else {
        None
    };

    Ok(CheckSummary {
        bars_rows: bars.len(),
        events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use qb_core::CorporateEvent;

    #[test]
    fn derives_events_path_from_daily_suffix() {
        let bars_path = Path::new("data/ashare/510300_daily.csv");
        assert_eq!(
            derive_events_path(bars_path),
            PathBuf::from("data/ashare/510300_events.csv")
        );
    }

    #[test]
    fn derives_events_path_falls_back_when_no_daily_suffix() {
        let bars_path = Path::new("data/ashare/SYN.csv");
        assert_eq!(
            derive_events_path(bars_path),
            PathBuf::from("data/ashare/SYN_events.csv")
        );
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "qb-data-load-market-data-test-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn load_market_data_picks_up_sibling_events_file() {
        let dir = tmp_dir("with-events");
        let bars_path = dir.join("DDD_daily.csv");
        let events_path = dir.join("DDD_events.csv");

        let bars =
            qb_testkit::random_walk_bars(10, 1, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
        qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();
        let ex_date = bars[3].date;
        let events = vec![CorporateEvent {
            symbol: Symbol::from("DDD"),
            ex_date,
            cash_per_share: 0.1,
            share_ratio: 1.0,
        }];
        qb_testkit::write_events_csv(&events_path, &events).unwrap();

        let mut files = BTreeMap::new();
        files.insert(Symbol::from("DDD"), bars_path.clone());
        let md = load_market_data(&files, CheckMode::Strict, None).unwrap();
        assert_eq!(md.corporate_events_on(ex_date).len(), 1);
        assert!((md.corporate_events_on(ex_date)[0].cash_per_share - 0.1).abs() < 1e-9);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_market_data_tolerates_missing_events_file() {
        let dir = tmp_dir("no-events");
        let bars_path = dir.join("EEE_daily.csv");
        let bars =
            qb_testkit::random_walk_bars(5, 2, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
        qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();
        // 故意不创建 EEE_events.csv。

        let mut files = BTreeMap::new();
        files.insert(Symbol::from("EEE"), bars_path.clone());
        let md = load_market_data(&files, CheckMode::Strict, None).unwrap();
        assert_eq!(md.dates().len(), 5);
        assert!(md.corporate_events_on(bars[0].date).is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    // --- SPEC-M5.5-打磨.md §2：`check_symbol_files`（`quantbrew check` 扩展）---

    #[test]
    fn check_symbol_files_reports_none_when_events_file_missing() {
        let dir = tmp_dir("check-no-events");
        let bars_path = dir.join("FFF_daily.csv");
        let bars =
            qb_testkit::random_walk_bars(8, 3, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
        qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();

        let summary =
            check_symbol_files(&Symbol::from("FFF"), &bars_path, CheckMode::Strict).unwrap();
        assert_eq!(summary.bars_rows, 8);
        assert!(
            summary.events.is_none(),
            "没有 events 文件时应该是 None，不是错误"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn check_symbol_files_reports_events_row_count_when_present() {
        let dir = tmp_dir("check-with-events");
        let bars_path = dir.join("GGG_daily.csv");
        let events_path = dir.join("GGG_events.csv");
        let bars =
            qb_testkit::random_walk_bars(8, 4, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
        qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();
        let events = vec![CorporateEvent {
            symbol: Symbol::from("GGG"),
            ex_date: bars[2].date,
            cash_per_share: 0.2,
            share_ratio: 1.0,
        }];
        qb_testkit::write_events_csv(&events_path, &events).unwrap();

        let summary =
            check_symbol_files(&Symbol::from("GGG"), &bars_path, CheckMode::Strict).unwrap();
        assert_eq!(summary.bars_rows, 8);
        let (path, rows) = summary.events.expect("应该找到 events 文件");
        assert_eq!(path, events_path);
        assert_eq!(rows, 1);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn check_symbol_files_propagates_events_quality_error_in_strict_mode() {
        // events.csv 里的负分红是硬性拒绝（跟 load_market_data 走的是同一条校验规则），
        // `quantbrew check` 也应该在 Strict 模式下把这个错误暴露出来，而不是悄悄忽略。
        let dir = tmp_dir("check-bad-events");
        let bars_path = dir.join("HHH_daily.csv");
        let events_path = dir.join("HHH_events.csv");
        let bars =
            qb_testkit::random_walk_bars(5, 5, NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 10.0);
        qb_testkit::write_bars_csv(&bars_path, &bars).unwrap();
        let mut f = std::fs::File::create(&events_path).unwrap();
        use std::io::Write as _;
        writeln!(f, "ex_date,cash_per_share,share_ratio").unwrap();
        writeln!(f, "2024-01-03,-0.5,1.0").unwrap();
        drop(f);

        let err =
            check_symbol_files(&Symbol::from("HHH"), &bars_path, CheckMode::Strict).unwrap_err();
        assert!(err.to_string().contains("负"), "应该报出负分红错误: {err}");

        std::fs::remove_dir_all(&dir).ok();
    }
}
