//! 台账（SPEC-M6-增量.md §2）：`ledger_dir/ledger.jsonl`，逐日追加，一行一个 JSON 对象
//! （JSON Lines 惯例：append 只需要在文件末尾写一行，不需要重写整个文件；`--rebase`
//! 是唯一整体重写台账的路径，见 `write_ledger`）。

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;

use chrono::NaiveDate;
use qb_core::{CorporateEventRecord, Fill, Order, Position, RiskEvent, Symbol};
use serde::{Deserialize, Serialize};

/// 台账一行：SPEC-M6-增量.md §2 原文字段悉数保留（`date`/`equity`/`cash`/`positions`/
/// `fills_today`/`planned_orders`/`corporate_events_today`/`risk_events_today`/
/// `data_fingerprint`），额外加一个 `benchmark_equity`（裁量新增，见字段文档）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub date: NaiveDate,
    pub equity: f64,
    pub cash: f64,
    pub positions: BTreeMap<Symbol, Position>,
    pub fills_today: Vec<Fill>,
    pub planned_orders: Vec<Order>,
    pub corporate_events_today: Vec<CorporateEventRecord>,
    pub risk_events_today: Vec<RiskEvent>,
    pub data_fingerprint: String,
    /// 裁量新增字段（不在 SPEC-M6-增量.md §2 的原始字段清单里）：`[benchmark]` 当日权益。
    /// SPEC 明确要求 `status`/`step` 的快照输出包含"权益与基准对比"，本项目的架构原则
    /// 是"stateless rerun"——不额外引入第二份账本，`status` 只读 `ledger.jsonl`、不重跑
    /// 引擎（见 `quantbrew paper status` 的实现），所以基准权益需要在 `step` 写入台账时
    /// 一并存下来，供之后 `status` 直接读取展示，而不是每次 `status` 都重新跑一次基准
    /// 回测。`#[serde(default)]`：只是为了向前兼容（假设的）不含这个字段的旧台账行，
    /// 本项目当前写入的每一行都会填充它。
    #[serde(default)]
    pub benchmark_equity: Option<f64>,
    /// M19 D18 改进（`docs/PROCESSING.md` D18）：当日在 `symbols` 池子里、但在行情数据
    /// 里查不到 `date` 这一天 bar 的标的清单——"查不到"根源不区分（数据源滞后到货/
    /// 停牌/退市，见 `paper::mod::compute_stale_symbols` 的文档），只如实标注"这些
    /// 标的当天没有真实成交价可用，权益里用的是最近一次已知价格估值"。空 `Vec` =
    /// 当天横截面完整，绝大多数日子都是这个状态。`#[serde(default, ...)]`：向前兼容
    /// 已经写入的、不含这个字段的历史台账行（老行反序列化为空 `Vec`，语义上等价于
    /// "当时没有做这项检测"，不是"确认过完整"——两者在这个字段引入之前无法区分，
    /// 这是可接受的历史局限，不是本次改动要修的东西）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provisional_symbols: Vec<Symbol>,
}

/// 读取台账全部记录，按文件内出现顺序（应当已经是日期升序，因为只 append）返回。
/// 文件不存在时返回空 `Vec`（"还没有 step 过"是正常状态，不是错误）。
pub fn read_ledger(path: &Path) -> anyhow::Result<Vec<LedgerEntry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("读取台账 {} 失败: {e}", path.display()))?;
    let mut entries = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let entry: LedgerEntry = serde_json::from_str(line).map_err(|e| {
            anyhow::anyhow!(
                "解析台账 {} 第 {} 行失败: {e}。下一步：这行 JSON 可能被手工改坏了——\
                台账是 append-only 的机器写入文件，不建议手工编辑；如果确认数据本身已经\
                变化，用 `--rebase` 重建台账（旧台账会保留为 .bak）",
                path.display(),
                i + 1
            )
        })?;
        entries.push(entry);
    }
    Ok(entries)
}

/// 追加一条记录到台账末尾（不重写已有内容）。文件/父目录若不存在则创建。
pub fn append_entry(path: &Path, entry: &LedgerEntry) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| anyhow::anyhow!("创建台账目录 {} 失败: {e}", parent.display()))?;
    }
    let line =
        serde_json::to_string(entry).map_err(|e| anyhow::anyhow!("序列化台账记录失败: {e}"))?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| anyhow::anyhow!("打开台账 {} 失败: {e}", path.display()))?;
    writeln!(f, "{line}").map_err(|e| anyhow::anyhow!("写入台账 {} 失败: {e}", path.display()))?;
    Ok(())
}

/// 整体重写台账（仅 `--rebase` 用）：调用方负责先把旧文件备份成 `.bak`
/// （见 `paper/mod.rs` 的 `rebase_backup_path`），这里只管把 `entries` 按顺序整体写出，
/// 覆盖原文件。
pub fn write_ledger(path: &Path, entries: &[LedgerEntry]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| anyhow::anyhow!("创建台账目录 {} 失败: {e}", parent.display()))?;
    }
    let mut buf = String::new();
    for entry in entries {
        let line =
            serde_json::to_string(entry).map_err(|e| anyhow::anyhow!("序列化台账记录失败: {e}"))?;
        buf.push_str(&line);
        buf.push('\n');
    }
    std::fs::write(path, buf)
        .map_err(|e| anyhow::anyhow!("写入台账 {} 失败: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn sample_entry(date: NaiveDate) -> LedgerEntry {
        LedgerEntry {
            date,
            equity: 100_000.0,
            cash: 100_000.0,
            positions: BTreeMap::new(),
            fills_today: vec![],
            planned_orders: vec![],
            corporate_events_today: vec![],
            risk_events_today: vec![],
            data_fingerprint: "deadbeef".to_string(),
            benchmark_equity: Some(100_000.0),
            provisional_symbols: Vec::new(),
        }
    }

    fn tmp_path(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("qb-cli-ledger-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("ledger.jsonl")
    }

    #[test]
    fn read_ledger_returns_empty_vec_when_file_missing() {
        let path = tmp_path("missing")
            .parent()
            .unwrap()
            .join("does-not-exist.jsonl");
        let entries = read_ledger(&path).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn append_then_read_round_trips() {
        let path = tmp_path("roundtrip");
        append_entry(&path, &sample_entry(d(2024, 1, 1))).unwrap();
        append_entry(&path, &sample_entry(d(2024, 1, 2))).unwrap();

        let entries = read_ledger(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].date, d(2024, 1, 1));
        assert_eq!(entries[1].date, d(2024, 1, 2));

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn append_does_not_duplicate_or_disturb_existing_lines() {
        let path = tmp_path("append-only");
        append_entry(&path, &sample_entry(d(2024, 1, 1))).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        append_entry(&path, &sample_entry(d(2024, 1, 2))).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.starts_with(&before), "追加不应该改动已有的行");

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// SPEC-M6-增量.md §2 踩坑记录：serde_json 默认的浮点解析算法不保证逐位可逆——
    /// `218.54828160000002` 写出后读回来会变成 `218.5482816`（差 1 ULP），因为它跟
    /// Rust `str::parse::<f64>()` 用的不是同一个（正确取整的）算法。这对本项目是
    /// 致命的：`paper/reconcile.rs` 对 `fills_today` 等字段做的是**逐位精确**的
    /// `Vec` 相等比较，1 ULP 的 JSON 往返误差会被误判成"数据被改动过"的假分歧——
    /// 恰好是"静默漂移"这条红线本身要防的东西，只是方向反过来了（假警报，不是真的
    /// 放过了真分歧）。
    ///
    /// 修复是 workspace 根 `Cargo.toml` 给 `serde_json` 开 `float_roundtrip` feature
    /// （保证精确往返的解析算法），不是本文件的代码改动——所以这个测试的意义是**钉住
    /// 这个不可见的 workspace 级配置**：如果谁把那个 feature 删掉了，本测试会在这里
    /// 变红，而不是要等到某次真实台账对账时才发现（那时候排查起来会困难得多，因为
    /// 现象长得完全像"引擎不确定性 bug"）。
    #[test]
    fn ledger_round_trip_preserves_float_bit_pattern_exactly_float_roundtrip_feature() {
        let path = tmp_path("float-roundtrip");
        let mut entry = sample_entry(d(2024, 1, 1));
        entry.fills_today = vec![qb_core::Fill {
            symbol: Symbol::from("002594"),
            side: qb_core::Side::Sell,
            shares: 3200.0,
            price: 91.061784,
            // 这个具体数值不是随便选的：真实回放里 3200 股 × 91.061784 元 × (2.5bps
            // 佣金 + 5bps 印花税) 算出来恰好是这个值，且恰好是 serde_json 默认解析器
            // 会解析偏 1 ULP 的那类输入（见模块级文档注释）。
            fee: 218.54828160000002,
            date: d(2024, 1, 1),
        }];

        append_entry(&path, &entry).unwrap();
        let read_back = read_ledger(&path).unwrap();
        assert_eq!(read_back.len(), 1);
        assert_eq!(
            read_back[0], entry,
            "台账逐位往返失败——如果这里报错，先检查 workspace Cargo.toml 里 serde_json \
            的 `float_roundtrip` feature 是不是被误删了"
        );
        assert_eq!(
            read_back[0].fills_today[0].fee.to_bits(),
            218.54828160000002_f64.to_bits(),
            "fee 字段必须逐位精确往返，不能只是数值上「看起来一样」"
        );

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn write_ledger_overwrites_whole_file() {
        let path = tmp_path("overwrite");
        append_entry(&path, &sample_entry(d(2024, 1, 1))).unwrap();
        append_entry(&path, &sample_entry(d(2024, 1, 2))).unwrap();

        write_ledger(&path, &[sample_entry(d(2024, 5, 5))]).unwrap();
        let entries = read_ledger(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].date, d(2024, 5, 5));

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// M19 D18 改进：`provisional_symbols` 非空时逐位往返（`skip_serializing_if` 不该
    /// 吃掉真实内容，只应该在空 `Vec` 时省略这个 key）。
    #[test]
    fn provisional_symbols_round_trips_when_non_empty() {
        let path = tmp_path("provisional-roundtrip");
        let mut entry = sample_entry(d(2024, 1, 1));
        entry.provisional_symbols = vec![Symbol::from("601318"), Symbol::from("601988")];
        append_entry(&path, &entry).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            raw.contains("provisional_symbols"),
            "非空时字段必须真的写进 JSON：{raw}"
        );

        let read_back = read_ledger(&path).unwrap();
        assert_eq!(read_back[0].provisional_symbols, entry.provisional_symbols);

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// 向前兼容：M19 之前写入的台账行（完全没有 `provisional_symbols` 这个 key）必须
    /// 仍然能正常读回，反序列化为空 `Vec`（不是报错、不是 panic）——这是本字段选择
    /// `#[serde(default)]` 而不是必填字段的全部理由。
    #[test]
    fn reading_a_pre_m19_ledger_line_without_the_field_defaults_to_empty() {
        let path = tmp_path("pre-m19-compat");
        let old_style_line = serde_json::json!({
            "date": "2024-01-01",
            "equity": 100000.0,
            "cash": 100000.0,
            "positions": {},
            "fills_today": [],
            "planned_orders": [],
            "corporate_events_today": [],
            "risk_events_today": [],
            "data_fingerprint": "deadbeef",
            "benchmark_equity": 100000.0
        })
        .to_string();
        std::fs::write(&path, old_style_line + "\n").unwrap();

        let entries = read_ledger(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].provisional_symbols.is_empty());

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }
}
