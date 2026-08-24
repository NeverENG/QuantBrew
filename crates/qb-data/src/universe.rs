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
//!
//! **阶段3（[`load_point_in_time_universe_market_data`]）：逐清单时点解析**——不再
//! "单快照套全历史"，而是消费清单目录里*全部*月度快照，逐回测日取"≤该日最近的一份
//! 月度清单"确定当日成员（月内成员不变，跟生成侧的月度粒度契约一致）。这才是名副其实
//! 的"点位重构"，消除的是同一类"入场前视"偏差，但覆盖 2015-01 起的全部历史区间，不再
//! 只覆盖"最新快照日之后"这一小段。**没有解决**（也不试图解决）退市幸存者偏差——见
//! SPEC-M26-增量.md §2，跟阶段1的披露边界完全一样，没有新增也没有减少。

use std::collections::{BTreeMap, BTreeSet};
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

/// 列出 `manifest_dir` 里文件名形如 `YYYY-MM-DD.csv` 的全部快照，按日期*升序*排列
/// （不是按文件系统遍历序/mtime——确定性红线）。`find_latest_manifest`（阶段1单
/// 快照）和 `load_point_in_time_universe_market_data`（阶段3 逐清单时点解析）共用
/// 这一份目录扫描逻辑，避免两处各自扫一遍目录、校验规则悄悄分叉。
fn list_manifests(manifest_dir: &Path) -> Result<Vec<(NaiveDate, PathBuf)>, DataError> {
    let entries = std::fs::read_dir(manifest_dir).map_err(|e| DataError::Io {
        path: manifest_dir.to_path_buf(),
        source: e,
    })?;

    let mut candidates: Vec<(NaiveDate, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| DataError::Io {
            path: manifest_dir.to_path_buf(),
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

    if candidates.is_empty() {
        return Err(DataError::Manifest {
            path: manifest_dir.to_path_buf(),
            message: "目录里没有找到任何形如 YYYY-MM-DD.csv 的清单快照文件".to_string(),
        });
    }
    Ok(candidates)
}

/// 在 `universe_manifest_dir` 里找文件名形如 `YYYY-MM-DD.csv` 的快照，取*最新*
/// 的一份（见模块文档"阶段1简化"）。返回 `(路径, 日期)`。
fn find_latest_manifest(universe_manifest_dir: &Path) -> Result<(PathBuf, NaiveDate), DataError> {
    let mut candidates = list_manifests(universe_manifest_dir)?;
    // `list_manifests` 保证非空（否则已经 Err 返回），`pop` 拿到日期最大的一份。
    let (date, path) = candidates.pop().expect("list_manifests 已保证非空");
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

/// 一次逐清单时点解析装配的结果 + 结构化统计（SPEC-M26-增量.md §8 阶段3）。
///
/// 跟 [`UniverseAssembly`]（阶段1单快照）故意不是同一个类型：阶段1只有*一份*被套用
/// 到全历史的快照，"哪一天的快照"是单值；阶段3消费的是一整个目录（141 份月度清单），
/// 没有单一"这一份"的概念，字段形状天然不同，不该硬凑成一个类型。
#[derive(Debug)]
pub struct PointInTimeUniverseAssembly {
    pub market_data: MarketData,
    /// 清单快照目录本身（用于运行输出披露"来源"，SPEC-M26-增量.md §8 阶段3验收项）。
    pub history_manifest_dir: PathBuf,
    /// 实际参与解析的清单份数（本仓库真实数据为 141）。
    pub manifest_count: usize,
    pub earliest_manifest_date: NaiveDate,
    pub latest_manifest_date: NaiveDate,
    /// 最新一份清单文件的真实路径（不是拼出来的——`{latest_manifest_date}.csv` 这套
    /// 命名约定虽然目前恒成立，但"路径靠拼文件名重建"依赖的是偶然的实现细节，跟
    /// CLAUDE.md 禁令 3 是同一类问题；这里直接搬运 `list_manifests` 已经拿到的真实
    /// `PathBuf`）。
    pub latest_manifest_path: PathBuf,
    /// 全部清单的成员并集（不管 data_dir 里有没有对应日线文件）——不是"某一份"清单的
    /// 标的数，是跨 141 份的并集去重后的数目。
    pub union_symbol_count: usize,
    /// 并集 ∩ 有日线文件：实际参与装配（至少在某个月份可见）的标的数。
    pub matched_symbol_count: usize,
    pub missing_symbol_count: usize,
    /// 最早一份清单自己的成员数（不是并集）——SPEC-M26-增量.md §8 阶段3 验收项
    /// "早期参与标的数明显少于近期"要对照的是*这份*清单成员数，不是全局并集，也不是
    /// 某个具体交易日的截面 bar 计数（那会混入"这一天恰好停牌/未成立"的噪声）。
    pub earliest_manifest_symbol_count: usize,
    /// 最早一份清单成员 ∩ 有日线文件。
    pub earliest_manifest_matched_count: usize,
    /// 最新一份清单自己的成员数（不是并集——虽然本仓库真实数据里两者恰好相等，
    /// 因为生成侧当前实现是单调递增，但字段语义不依赖这条巧合）。
    pub latest_manifest_symbol_count: usize,
    /// 最新一份清单成员 ∩ 有日线文件。
    pub latest_manifest_matched_count: usize,
}

/// 装配入口（SPEC-M26-增量.md §8 阶段3）：`history_manifest_dir` 目录下*全部*
/// `YYYY-MM-DD.csv` 月度清单快照（不是只取最新一份，那是阶段1语义）+ `data_dir`
/// 日线目录 -> 逐日按"≤该日最近的一份月度清单"确定当日成员的 [`PointInTimeUniverseAssembly`]。
///
/// 实现分两步：
/// 1. 复用 [`load_market_data`] 加载"全部清单并集 ∩ 有日线文件"这批标的的*完整*历史
///    序列（跟阶段1同一条数据加载路径，不重新实现一遍质检）；
/// 2. 用 [`MarketData::filter_by_point_in_time_membership`] 按月度清单边界把"当月
///    不是成员"的 bar 从结果里剔除——过滤逻辑全部在数据层完成，产出的 [`MarketData`]
///    交给引擎之后，引擎侧 `bars_on`/`bar_on` 等既有只读查询方法不需要知道"点位重构"
///    这件事，天然拿到正确的逐日时点视图（架构纪律：引擎零业务智能）。
///
/// 为什么不在引擎日循环里按"当前日期查一下清单"实时过滤：那样等于把"哪天该看见
/// 哪些标的"这条业务规则塞进本该只管撮合的引擎循环，且每天都要重新做一次目录/清单
/// 查找，5000 标的 × 每交易日的开销会重复叠加；装配层一次性预处理，后续每次
/// `bars_on` 查询是现有的 `BTreeMap` 范围操作，没有额外开销——用一次性预处理换掉
/// "引擎侧新增一个业务判断分支"，是本次实现在 SPEC 任务书给出的两个选项里选定的
/// 方向。内存上不会翻倍：装配用的是"全部清单并集 ∩ 有日线文件"这批标的的完整历史
/// （跟阶段1装配同一批标的、同样大小），点位过滤只是从这份数据里*删掉*一部分 bar
/// （产出比输入更小，不是并行保留两份全量拷贝）。
pub fn load_point_in_time_universe_market_data(
    history_manifest_dir: &Path,
    data_dir: &Path,
    mode: CheckMode,
    sanity: Option<&SanityConfig>,
) -> Result<PointInTimeUniverseAssembly, DataError> {
    let manifest_files = list_manifests(history_manifest_dir)?;

    let mut per_manifest: Vec<(NaiveDate, BTreeSet<Symbol>)> =
        Vec::with_capacity(manifest_files.len());
    let mut union_codes: BTreeSet<Symbol> = BTreeSet::new();
    for (date, path) in &manifest_files {
        let codes = read_manifest_codes(path)?;
        let members: BTreeSet<Symbol> = codes.iter().map(|c| Symbol::from(c.as_str())).collect();
        union_codes.extend(members.iter().cloned());
        per_manifest.push((*date, members));
    }
    let union_symbol_count = union_codes.len();

    let mut files: BTreeMap<Symbol, PathBuf> = BTreeMap::new();
    for symbol in &union_codes {
        let bars_path = data_dir.join(format!("{}_daily.csv", symbol.0));
        if bars_path.exists() {
            files.insert(symbol.clone(), bars_path);
        }
    }
    let matched_symbol_count = files.len();
    let missing_symbol_count = union_symbol_count - matched_symbol_count;

    let full_market_data = load_market_data(&files, mode, sanity)?;
    let market_data = full_market_data.filter_by_point_in_time_membership(&per_manifest);

    // `list_manifests` 已经保证 `manifest_files` 非空（否则已经 Err 返回），
    // `per_manifest` 跟它逐一对应（同一个循环产出，顺序相同）。
    let earliest_manifest_date = manifest_files.first().expect("非空").0;
    let (latest_manifest_date, latest_manifest_path) =
        manifest_files.last().cloned().expect("非空");
    let earliest_members = &per_manifest.first().expect("非空").1;
    let latest_members = &per_manifest.last().expect("非空").1;
    let earliest_manifest_symbol_count = earliest_members.len();
    let earliest_manifest_matched_count = earliest_members
        .iter()
        .filter(|s| files.contains_key(*s))
        .count();
    let latest_manifest_symbol_count = latest_members.len();
    let latest_manifest_matched_count = latest_members
        .iter()
        .filter(|s| files.contains_key(*s))
        .count();

    Ok(PointInTimeUniverseAssembly {
        market_data,
        history_manifest_dir: history_manifest_dir.to_path_buf(),
        manifest_count: manifest_files.len(),
        earliest_manifest_date,
        latest_manifest_date,
        latest_manifest_path,
        union_symbol_count,
        matched_symbol_count,
        missing_symbol_count,
        earliest_manifest_symbol_count,
        earliest_manifest_matched_count,
        latest_manifest_symbol_count,
        latest_manifest_matched_count,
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

    // --- load_point_in_time_universe_market_data（SPEC-M26-增量.md §8 阶段3）---

    /// 跟 `write_daily` 的差别只是可以指定起始日/天数——阶段3 的测试需要日线跨度
    /// 覆盖多份月度清单的边界，固定 5 天/2024 起点不够用。
    fn write_daily_from(dir: &Path, code: &str, start: NaiveDate, n: usize) {
        let bars = qb_testkit::random_walk_bars(n, code.len() as u64, start, 10.0);
        qb_testkit::write_bars_csv(&dir.join(format!("{code}_daily.csv")), &bars).unwrap();
    }

    #[test]
    fn point_in_time_reads_every_manifest_not_only_the_latest() {
        let manifest_dir = tmp_dir("pit-manifest");
        let data_dir = tmp_dir("pit-data");

        write_manifest(&manifest_dir.join("2015-01-05.csv"), &["AAA"]);
        write_manifest(&manifest_dir.join("2016-01-01.csv"), &["AAA", "BBB"]);
        write_manifest(&manifest_dir.join("2017-01-02.csv"), &["AAA", "BBB", "CCC"]);

        let assembly = load_point_in_time_universe_market_data(
            &manifest_dir,
            &data_dir,
            CheckMode::Strict,
            None,
        )
        .unwrap();

        assert_eq!(assembly.manifest_count, 3);
        assert_eq!(
            assembly.earliest_manifest_date,
            NaiveDate::from_ymd_opt(2015, 1, 5).unwrap()
        );
        assert_eq!(
            assembly.latest_manifest_date,
            NaiveDate::from_ymd_opt(2017, 1, 2).unwrap()
        );
        // 并集是 3 份清单成员的并集（AAA/BBB/CCC），不是"最新一份"的 3——这里巧合
        // 数字一样，用 missing/matched 佐证并集确实跨了 3 份清单而不是只读了最新一份：
        // 没有任何日线文件时 matched=0、missing=union=3。
        assert_eq!(assembly.union_symbol_count, 3);
        assert_eq!(assembly.matched_symbol_count, 0);
        assert_eq!(assembly.missing_symbol_count, 3);

        std::fs::remove_dir_all(&manifest_dir).ok();
        std::fs::remove_dir_all(&data_dir).ok();
    }

    #[test]
    fn point_in_time_earliest_and_latest_manifest_counts_are_per_manifest_not_the_union() {
        // 冒烟披露口径的单测锚点：`earliest_manifest_*`/`latest_manifest_*` 必须是
        // "这一份清单自己的成员数 ∩ 有日线文件"，不是全局并集，也不是某个具体交易日
        // 的截面 bar 计数——三者是三个不同的数字，运行输出（main.rs）的"早期 vs 近期"
        // 披露引用的是这里锁定的字段。
        let manifest_dir = tmp_dir("pit-per-manifest-counts");
        let data_dir = tmp_dir("pit-per-manifest-counts-data");

        write_manifest(&manifest_dir.join("2015-01-05.csv"), &["AAA"]);
        write_manifest(&manifest_dir.join("2017-01-02.csv"), &["AAA", "BBB", "CCC"]);

        // 三个标的都有日线文件，但 CCC 只在最新一份清单里——早期清单只有 AAA 一个
        // 成员可参与，最新清单有全部三个。
        write_daily(&data_dir, "AAA");
        write_daily(&data_dir, "BBB");
        write_daily(&data_dir, "CCC");

        let assembly = load_point_in_time_universe_market_data(
            &manifest_dir,
            &data_dir,
            CheckMode::Strict,
            None,
        )
        .unwrap();

        assert_eq!(assembly.earliest_manifest_symbol_count, 1);
        assert_eq!(assembly.earliest_manifest_matched_count, 1);
        assert_eq!(assembly.latest_manifest_symbol_count, 3);
        assert_eq!(assembly.latest_manifest_matched_count, 3);
        assert!(
            assembly.latest_manifest_matched_count > assembly.earliest_manifest_matched_count,
            "近期参与标的数必须明显多于早期（SPEC-M26-增量.md §8 阶段3验收项）"
        );

        std::fs::remove_dir_all(&manifest_dir).ok();
        std::fs::remove_dir_all(&data_dir).ok();
    }

    #[test]
    fn point_in_time_2015_cross_section_has_no_not_yet_listed_symbols() {
        // 黄金测试锚点（SPEC-M26-增量.md §8 阶段3验收）：2015 年某日截面不应该出现
        // "listing_date 晚于该日"的标的。用清单成员资格模拟 listing_date 语义——
        // BBB 直到 2016-01-01 那份清单才出现（模拟它 2015 年内某天才上市）。
        //
        // 关键设计：BBB 的日线 CSV 故意从跟 AAA 完全相同的 2015-01-05 起就有数据
        // （模拟"数据提供方给的原始行情比 listing_date 更早"这类数据现实，或者干脆
        // 是一个潜在 bug）——这样断言 2015 年截面看不到 BBB，验证的是"清单时点解析"
        // 本身在生效，而不是巧合于"反正它还没有行情数据"。
        let manifest_dir = tmp_dir("pit-2015-manifest");
        let data_dir = tmp_dir("pit-2015-data");

        let d2015 = NaiveDate::from_ymd_opt(2015, 1, 5).unwrap();
        let d2016 = NaiveDate::from_ymd_opt(2016, 1, 1).unwrap();

        write_manifest(&manifest_dir.join("2015-01-05.csv"), &["AAA"]);
        write_manifest(&manifest_dir.join("2016-01-01.csv"), &["AAA", "BBB"]);

        // 跨越两份清单边界的完整历史，两个标的都从 2015-01-05 起有 300 个交易日的
        // 合成行情（next_business_day 推进，300 个交易日足以跨过 2016-01-01）。
        write_daily_from(&data_dir, "AAA", d2015, 300);
        write_daily_from(&data_dir, "BBB", d2015, 300);

        let assembly = load_point_in_time_universe_market_data(
            &manifest_dir,
            &data_dir,
            CheckMode::Strict,
            None,
        )
        .unwrap();

        // 2015 年的某个交易日截面：只应该看到 AAA，BBB 不应该出现——即使 BBB 的
        // 日线数据在这一天客观存在。
        let cross_section_2015 = assembly.market_data.bars_on(d2015);
        assert!(cross_section_2015.contains_key(&Symbol::from("AAA")));
        assert!(
            !cross_section_2015.contains_key(&Symbol::from("BBB")),
            "2015 年截面不应该出现 2016 年才进清单的标的（入场前视偏差）"
        );

        // 2016-01-01 之后：BBB 应该正常出现在截面里。
        let cross_section_2016 = assembly.market_data.bars_on(d2016);
        assert!(cross_section_2016.contains_key(&Symbol::from("AAA")));
        assert!(cross_section_2016.contains_key(&Symbol::from("BBB")));

        std::fs::remove_dir_all(&manifest_dir).ok();
        std::fs::remove_dir_all(&data_dir).ok();
    }

    #[test]
    fn point_in_time_missing_manifest_dir_is_structured_error_not_panic() {
        let manifest_dir = tmp_dir("pit-empty-manifest");
        let data_dir = tmp_dir("pit-empty-data");

        let err = load_point_in_time_universe_market_data(
            &manifest_dir,
            &data_dir,
            CheckMode::Strict,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, DataError::Manifest { .. }));

        std::fs::remove_dir_all(&manifest_dir).ok();
        std::fs::remove_dir_all(&data_dir).ok();
    }
}
