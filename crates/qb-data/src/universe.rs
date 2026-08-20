//! Universe 装配（SPEC-M26-增量.md §4/§8 阶段1）：按 QuantScout 每日归档的清单快照
//! （`{universe_manifest_dir}/YYYY-MM-DD.csv`，表头 `code,name,market,board,listing_date`，
//! 参考 QuantScout 侧真实归档文件，只读不改）+ 本地日线目录
//! （`{data_dir}/{code}_daily.csv` 命名约定，跟 `load_market_data` 用的是同一条约定）
//! 装配一份 `MarketData`。
//!
//! **阶段1 简化（如实披露，不是"点位重构"）**：只取清单目录里*文件名最新*的一份快照
//! 作为"全期成员"——这份成员名单被应用到数据集的*整个*历史区间，不是"每个交易日
//! 各自当天的成员"。这天然带有"用当下的挂牌名单去套用到更早历史"的入场前视偏差
//! （SPEC §2 已经披露过的同一类偏差，未额外引入新偏差）；真正按 `listing_date` 做
//! 逐日时点重构是 SPEC §8 阶段3 的范围，不在这里做。调用方必须把 `manifest_path`
//! （实际选中的是哪一天的快照）显式展示给用户，不能悄悄选定。
//!
//! **交集语义**：清单里的代码，现实中多数在 `data_dir` 没有对应日线文件（本仓库
//! 目前只有少量标的的历史数据）。装配语义是"清单 ∩ 有日线文件"取交集，缺失数
//! 结构化返回（[`UniverseAssembly`] 的三个计数字段），不静默丢弃、不报错——这是
//! 现阶段数据现实，如实处理（任务说明原文）。
//!
//! 选快照用文件名排序（ISO 日期格式的字符串序 = 时间序），不依赖系统时钟/文件
//! mtime——确定性红线（CLAUDE.md）：给定同一份清单目录 + 数据目录，装配结果必须
//! 逐字节确定。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use qb_core::Symbol;

use crate::error::DataError;
use crate::load_market_data;
use crate::loader::CheckMode;
use crate::market_data::MarketData;
use crate::sanity::SanityConfig;

/// 一次 universe 装配的结果 + 结构化统计（SPEC-M26-增量.md §4：缺失数不静默）。
#[derive(Debug)]
pub struct UniverseAssembly {
    pub market_data: MarketData,
    /// 实际选中的清单快照文件路径（哪一天的归档）。
    pub manifest_path: PathBuf,
    /// 该快照对应的日期（从文件名 `YYYY-MM-DD.csv` 解析）。
    pub manifest_date: NaiveDate,
    /// 清单里的标的总数（不管 data_dir 里有没有对应日线文件）。
    pub manifest_symbol_count: usize,
    /// 清单 ∩ 有日线文件：实际参与装配的标的数。
    pub matched_symbol_count: usize,
    /// 清单里有、但 data_dir 找不到对应 `{code}_daily.csv` 的标的数。
    pub missing_symbol_count: usize,
}

/// 在 `universe_manifest_dir` 里找文件名形如 `YYYY-MM-DD.csv` 的快照，取*最新*
/// 的一份（见模块文档"阶段1简化"）。返回 `(路径, 日期)`。
fn find_latest_manifest(universe_manifest_dir: &Path) -> Result<(PathBuf, NaiveDate), DataError> {
    let entries = std::fs::read_dir(universe_manifest_dir).map_err(|e| DataError::Io {
        path: universe_manifest_dir.to_path_buf(),
        source: e,
    })?;

    let mut candidates: Vec<(NaiveDate, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| DataError::Io {
            path: universe_manifest_dir.to_path_buf(),
            source: e,
        })?;
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        if ext != "csv" {
            continue;
        }
        if let Ok(date) = NaiveDate::parse_from_str(stem, "%Y-%m-%d") {
            candidates.push((date, path));
        }
    }

    // 按日期排序（不是按文件系统遍历序/mtime）——确定性红线。
    candidates.sort_by_key(|(date, _)| *date);

    let (date, path) = candidates.pop().ok_or_else(|| DataError::Manifest {
        path: universe_manifest_dir.to_path_buf(),
        message: "目录里没有找到任何形如 YYYY-MM-DD.csv 的清单快照文件".to_string(),
    })?;
    Ok((path, date))
}

/// 读清单 CSV（表头必须含 `code` 列），返回按出现顺序去重后的代码列表（`Vec` 保序，
/// 但 `manifest_symbol_count` 用其长度，跟遍历序无关——重复代码在真实数据里不应该
/// 出现，这里不做特殊去重容忍，交给下游 `BTreeMap` 插入的天然去重）。
fn read_manifest_codes(manifest_path: &Path) -> Result<Vec<String>, DataError> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_path(manifest_path)
        .map_err(|e| DataError::Io {
            path: manifest_path.to_path_buf(),
            source: std::io::Error::other(e.to_string()),
        })?;

    let headers = rdr.headers().map_err(|e| DataError::Manifest {
        path: manifest_path.to_path_buf(),
        message: format!("读取表头失败: {e}"),
    })?;
    let code_idx = headers
        .iter()
        .position(|h| h == "code")
        .ok_or_else(|| DataError::Manifest {
            path: manifest_path.to_path_buf(),
            message:
                "表头缺少 `code` 列（QuantScout 归档约定：code,name,market,board,listing_date）"
                    .to_string(),
        })?;

    let mut codes = Vec::new();
    for (idx, result) in rdr.records().enumerate() {
        let line = idx + 2;
        let record = result.map_err(|e| DataError::Manifest {
            path: manifest_path.to_path_buf(),
            message: format!("第 {line} 行解析失败: {e}"),
        })?;
        let code = record.get(code_idx).unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        codes.push(code.to_string());
    }
    Ok(codes)
}

/// 装配入口：`universe_manifest_dir`（清单快照目录）+ `data_dir`（日线目录，
/// `{code}_daily.csv` 命名约定）-> [`UniverseAssembly`]。
///
/// 内部复用 [`load_market_data`]（不重新实现一遍质检/事件加载逻辑），只是喂给它的
/// `files` 是"清单 ∩ 有日线文件"的交集，而不是配置里手写的 `[data.files]`。
pub fn load_universe_market_data(
    universe_manifest_dir: &Path,
    data_dir: &Path,
    mode: CheckMode,
    sanity: Option<&SanityConfig>,
) -> Result<UniverseAssembly, DataError> {
    let (manifest_path, manifest_date) = find_latest_manifest(universe_manifest_dir)?;
    let codes = read_manifest_codes(&manifest_path)?;
    let manifest_symbol_count = codes.len();

    let mut files: BTreeMap<Symbol, PathBuf> = BTreeMap::new();
    for code in &codes {
        let bars_path = data_dir.join(format!("{code}_daily.csv"));
        if bars_path.exists() {
            files.insert(Symbol::from(code.as_str()), bars_path);
        }
    }
    let matched_symbol_count = files.len();
    let missing_symbol_count = manifest_symbol_count - matched_symbol_count;

    let market_data = load_market_data(&files, mode, sanity)?;

    Ok(UniverseAssembly {
        market_data,
        manifest_path,
        manifest_date,
        manifest_symbol_count,
        matched_symbol_count,
        missing_symbol_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn tmp_dir(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "qb-data-universe-test-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_manifest(path: &Path, codes: &[&str]) {
        let mut f = std::fs::File::create(path).unwrap();
        writeln!(f, "code,name,market,board,listing_date").unwrap();
        for c in codes {
            writeln!(f, "{c},名字{c},sz,主板,2020-01-01").unwrap();
        }
    }

    fn write_daily(dir: &Path, code: &str) {
        let bars = qb_testkit::random_walk_bars(
            5,
            code.len() as u64,
            NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            10.0,
        );
        qb_testkit::write_bars_csv(&dir.join(format!("{code}_daily.csv")), &bars).unwrap();
    }

    #[test]
    fn picks_latest_manifest_by_filename_and_reports_intersection_counts() {
        let manifest_dir = tmp_dir("manifest");
        let data_dir = tmp_dir("data");

        write_manifest(&manifest_dir.join("2020-01-01.csv"), &["AAA", "BBB", "CCC"]);
        // 更新的快照：AAA 退出、DDD 新增——应该选中这一份，不是 01-01 那份。
        write_manifest(&manifest_dir.join("2020-01-02.csv"), &["BBB", "CCC", "DDD"]);

        // 只给 BBB、DDD 准备日线文件；CCC 清单里有但没有日线文件。
        write_daily(&data_dir, "BBB");
        write_daily(&data_dir, "DDD");

        let assembly =
            load_universe_market_data(&manifest_dir, &data_dir, CheckMode::Strict, None).unwrap();

        assert_eq!(
            assembly.manifest_path,
            manifest_dir.join("2020-01-02.csv"),
            "必须选中文件名最新的快照"
        );
        assert_eq!(
            assembly.manifest_date,
            NaiveDate::from_ymd_opt(2020, 1, 2).unwrap()
        );
        assert_eq!(assembly.manifest_symbol_count, 3);
        assert_eq!(assembly.matched_symbol_count, 2);
        assert_eq!(assembly.missing_symbol_count, 1);

        let symbols: Vec<String> = assembly
            .market_data
            .symbols()
            .map(|s| s.0.clone())
            .collect();
        assert_eq!(symbols, vec!["BBB".to_string(), "DDD".to_string()]);

        std::fs::remove_dir_all(&manifest_dir).ok();
        std::fs::remove_dir_all(&data_dir).ok();
    }

    #[test]
    fn missing_manifest_dir_or_no_snapshots_is_a_structured_error_not_a_panic() {
        let manifest_dir = tmp_dir("empty-manifest");
        let data_dir = tmp_dir("empty-data");

        let err = load_universe_market_data(&manifest_dir, &data_dir, CheckMode::Strict, None)
            .unwrap_err();
        assert!(matches!(err, DataError::Manifest { .. }));

        std::fs::remove_dir_all(&manifest_dir).ok();
        std::fs::remove_dir_all(&data_dir).ok();
    }

    #[test]
    fn manifest_missing_code_column_is_a_structured_error() {
        let manifest_dir = tmp_dir("bad-header");
        let data_dir = tmp_dir("bad-header-data");
        let path = manifest_dir.join("2020-01-01.csv");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "symbol,name").unwrap();
        writeln!(f, "AAA,xxx").unwrap();
        drop(f);

        let err = load_universe_market_data(&manifest_dir, &data_dir, CheckMode::Strict, None)
            .unwrap_err();
        assert!(matches!(err, DataError::Manifest { .. }));

        std::fs::remove_dir_all(&manifest_dir).ok();
        std::fs::remove_dir_all(&data_dir).ok();
    }
}
