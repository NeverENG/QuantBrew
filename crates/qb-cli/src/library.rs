//! 策略库最小实现（SPEC-M3-增量.md §3.5-A）。
//!
//! 确定性边界（不能破，见 SPEC-M3-增量.md §3.5 要点 1）：
//! - `--out` 报告体本身逐字节确定性不变——`run_at` 只出现在 `index.jsonl` 和库内文件名里，
//!   不进报告体（`qb_report::Report` 没有任何时间戳字段，本模块也不修改它）。
//! - 不传 `--library` 时，本模块的任何函数都不会被调用，行为与不存在这个功能时完全一致。

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::config::StrategyConfig;

/// 数据集摘要：进 index.jsonl，不进报告体。
///
/// `universe` 是 SPEC-M26-增量.md §4 新增的可选字段（`#[serde(default)]`，additive）：
/// `files` 模式下恒为 `None`（`files` 字段照旧填 symbol->path 映射，逐字节零回归，
/// 旧的 index.jsonl 记录本来就没有这个 key，反序列化时按 `default` 补 `None`，读旧库
/// 不受影响）；`universe` 模式下 `files` 留空（5000+ 标的不适合逐个塞进 JSON），改填
/// 这个字段的摘要统计——`render_library_table` 靠这个字段的 `Some`/`None`（不是猜
/// `files`/`symbols` 是不是空）来决定"逐列展示"还是"摘要展示"。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataSummary {
    pub files: BTreeMap<String, PathBuf>,
    pub rows: usize,
    pub first_date: Option<NaiveDate>,
    pub last_date: Option<NaiveDate>,
    #[serde(default)]
    pub universe: Option<UniverseSummary>,
}

/// `mode = "universe"` 时的数据摘要（SPEC-M26-增量.md §4）：清单快照来源 + 三个
/// 交集统计数字，跟 `qb_data::UniverseAssembly` 的字段一一对应（这里单独定义而不是
/// 直接复用那个类型，是因为 `qb_data` 不该反向依赖 `qb-cli` 的序列化需求——`qb-cli`
/// 这层只负责把已经算好的统计数字誊抄进可序列化的展示结构）。
///
/// `history` 是 SPEC-M26-增量.md §8 阶段3 新增的可选字段（`#[serde(default)]`，
/// additive，旧 index.jsonl 记录反序列化时补 `None`，读旧库不受影响）：阶段1单快照
/// 路径下恒 `None`；阶段3 逐清单时点解析路径下 `Some`，携带"用了多少份清单/跨了
/// 多长时间"这份阶段1不存在的额外披露信息。`manifest_path`/`manifest_date`/
/// `manifest_symbol_count` 在阶段3 路径下填的是"最新一份清单"的等价值（跟阶段1同一
/// 组字段语义尽量对齐，方便 `render_library_table` 不用为两条路径分别写展示逻辑），
/// 但真正区分"这是不是逐清单时点解析"的判断依据是 `history.is_some()`，不是靠这三个
/// 字段的取值猜。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniverseSummary {
    pub manifest_path: PathBuf,
    pub manifest_date: NaiveDate,
    pub manifest_symbol_count: usize,
    pub matched_symbol_count: usize,
    pub missing_symbol_count: usize,
    #[serde(default)]
    pub history: Option<HistoryManifestSummary>,
}

/// `UniverseSummary::history`（SPEC-M26-增量.md §8 阶段3）：逐清单时点解析用了
/// 多少份清单、跨了多长时间、并集标的数是多少——阶段1单快照路径没有这几个数字
/// （阶段1只有单一一份快照，没有"多少份""跨多久"的概念）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryManifestSummary {
    pub history_manifest_dir: PathBuf,
    pub manifest_count: usize,
    pub earliest_manifest_date: NaiveDate,
    pub latest_manifest_date: NaiveDate,
    pub union_symbol_count: usize,
}

/// `index.jsonl` 里的一行记录（SPEC-M3-增量.md §3.5-A 给出的字段集合）。
/// 只记录 `[strategy]` 块（"策略库"存的是候选策略，不是基准——基准对比数字仍然完整地
/// 留在对应的 report.json 里，参见 `report_path`；裁量决定，见回报里的裁量决定清单）。
///
/// `symbols` 是补充字段（协调者反馈：对比表缺标的列，同参数不同标的的结果不加区分地
/// 并排会误导比较）。`data.files` 的 key 本来就是标的代码，但那是嵌在 map 里的，这里
/// 单独存一份排序后的 `Vec<String>`，让 index.jsonl 和对比表都能直接读，不用每次都从
/// `data.files` 反推。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexRecord {
    pub run_at: String,
    pub strategy: String,
    pub symbols: Vec<String>,
    /// M9-增量.md §3：从 `StrategyConfig` 整体序列化改成"只含 kind + 该配置实际用到
    /// 的相关字段"（`relevant_params_value`）——不再是完整的 `StrategyConfig`（那样
    /// 每加一个新策略的字段，历史上所有其它 kind 的这个字段都会以 `null` 形式出现
    /// 在这里，纯噪声，M8 报告里已经预警过这个问题）。旧库（v2 时代）写的历史条目
    /// 仍然是完整 struct 形状，`serde_json::Value` 两种形状都能原样反序列化，一样能
    /// 读——只是"以后新写的条目"改用更干净的形状，不追溯改写旧文件。
    pub params: serde_json::Value,
    pub data: DataSummary,
    pub metrics: qb_report::Metrics,
    pub report_path: PathBuf,
}

/// 把这次 `strategy` 结果写进 `<lib_dir>/index.jsonl`（追加一行）与
/// `<lib_dir>/reports/{strategy}_{fingerprint}_{run_at}.json`（完整 report.json，
/// 与 `--out` 会写出的内容字节相同）。
pub fn write_to_library(
    lib_dir: &Path,
    strat_cfg: &StrategyConfig,
    data_summary: DataSummary,
    metrics: qb_report::Metrics,
    report_json: &str,
) -> anyhow::Result<()> {
    let reports_dir = lib_dir.join("reports");
    std::fs::create_dir_all(&reports_dir)
        .with_context(|| format!("创建策略库目录 {} 失败", reports_dir.display()))?;

    let run_at = run_at_string();
    // M9-增量.md §3：指纹算法 v3——修复 M8 报告里预警的结构性漂移。v2（M7.5）哈希
    // 整个规范化 `StrategyConfig`，任何新策略往结构体加字段（哪怕这个字段跟当前
    // kind 完全无关），都会让*所有* kind 的指纹一起变（M8 亲身实证：加 entry_z/
    // exit_z 后，momentum_10.toml 的 cs_momentum 指纹从 1f83a16421 变到 b9c19db103，
    // 它自己一个字段都没变）。v3 只哈希"该 kind 相关的字段子集"（`relevant_params_value`，
    // 复用 `summarize_params` 的同一份 `PARAM_DISPLAY_ORDER` 登记表判定"哪些字段相关"
    // ——一处登记两处受益，见该函数文档）。指纹再变一次（v3，第二次授权变化）：
    // 同一份 momentum_10.toml，v2 指纹 -> v3 指纹会不同，但从此以后，新增其它策略
    // 家族不会再影响 cs_momentum 自己的指纹（`fingerprint_v3_is_unaffected_by_a_
    // simulated_future_field...` 测试锁死这一点）。
    let relevant = relevant_params_value(strat_cfg);
    let params_bytes =
        serde_json::to_vec(&relevant).context("序列化策略参数失败（用于计算指纹）")?;
    let fingerprint = short_fingerprint(&params_bytes);

    let report_filename = format!("{}_{}_{}.json", strat_cfg.kind, fingerprint, run_at);
    let report_path = reports_dir.join(&report_filename);
    std::fs::write(&report_path, report_json)
        .with_context(|| format!("写入策略库报告 {} 失败", report_path.display()))?;

    let symbols: Vec<String> = data_summary.files.keys().cloned().collect();
    let record = IndexRecord {
        run_at,
        strategy: strat_cfg.kind.clone(),
        symbols,
        params: relevant,
        data: data_summary,
        metrics,
        report_path: report_path.clone(),
    };
    let line = serde_json::to_string(&record).context("序列化 index.jsonl 记录失败")?;

    let index_path = lib_dir.join("index.jsonl");
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&index_path)
        .with_context(|| format!("打开策略库索引 {} 失败", index_path.display()))?;
    writeln!(f, "{line}").with_context(|| format!("追加写入 {} 失败", index_path.display()))?;

    println!(
        "已写入策略库：{}（索引：{}）",
        report_path.display(),
        index_path.display()
    );
    Ok(())
}

/// `quantbrew library <dir>`：读 `index.jsonl`，按策略分组输出对比表。
/// SPEC-M5.5-打磨.md §4（错误信息巡检）：`<dir>` 从没被 `quantbrew run --library <dir>`
/// 写过是高频误用场景（用户以为随便指一个目录就能看到"历史对比表"，但这个命令读的是
/// 那个目录下 `quantbrew run` 自己维护的 index.jsonl，不会去扫描目录里任意 CSV/JSON）；
/// 错误信息里显式点出这一点 + 下一步该跑哪条命令，而不是只把 OS 的
/// "文件不存在"原样透传出去。
pub fn library_cmd(dir: &Path) -> anyhow::Result<()> {
    let index_path = dir.join("index.jsonl");
    let content = std::fs::read_to_string(&index_path).with_context(|| {
        format!(
            "读取策略库索引 {} 失败——这个目录可能还没有被 `quantbrew run ... --library {}` 写过任何一次运行。\
            下一步：先用 `quantbrew run <config.toml> --library {}` 至少跑一次，再回来看对比表",
            index_path.display(),
            dir.display(),
            dir.display()
        )
    })?;

    let mut records = Vec::new();
    for (i, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let rec: IndexRecord = serde_json::from_str(line)
            .with_context(|| format!("解析 {}:{} 失败", index_path.display(), i + 1))?;
        records.push(rec);
    }

    if records.is_empty() {
        println!("策略库为空：{}", index_path.display());
        return Ok(());
    }

    // 按策略、再按 run_at 排序，保证同一策略的多次运行按时间顺序展示，且多次调用
    // `quantbrew library` 输出顺序稳定（不依赖文件系统遍历序之类的隐式顺序）。
    records.sort_by(|a, b| a.strategy.cmp(&b.strategy).then(a.run_at.cmp(&b.run_at)));

    println!("{}", render_library_table(&records));
    Ok(())
}

fn render_library_table(records: &[IndexRecord]) -> String {
    let headers = [
        "策略",
        "标的",
        "参数摘要",
        "总收益",
        "Sharpe",
        "最大回撤",
        "费用比",
        "数据范围",
        "时间",
    ];
    let rows: Vec<[String; 9]> = records
        .iter()
        .map(|r| {
            let date_range = match (r.data.first_date, r.data.last_date) {
                (Some(f), Some(l)) => format!("{f}~{l}"),
                _ => "N/A".to_string(),
            };
            // SPEC-M26-增量.md §4："universe 模式 5000+ 标的不逐列展示"——判断依据是
            // `r.data.universe` 是否 `Some`（结构化字段，不是靠 `r.symbols` 是不是空、
            // 或者数量是否超过某个阈值这类内容嗅探）。`files` 模式沿用原逻辑：symbols
            // 为空是异常情况（配置里 data.files 总要有至少一个），兜底成 "N/A"。
            let symbols = if let Some(u) = &r.data.universe {
                match &u.history {
                    // SPEC-M26-增量.md §8 阶段3：逐清单时点解析路径额外披露用了多少
                    // 份月度清单——跟阶段1单快照路径共用"N 只（清单目录）"这半句，不
                    // 是两套完全独立的措辞，方便一眼看出两条路径的关联。
                    Some(h) => format!(
                        "{} 只（清单目录，逐月时点重构 {} 份）",
                        u.matched_symbol_count, h.manifest_count
                    ),
                    None => format!("{} 只（清单目录）", u.matched_symbol_count),
                }
            } else if r.symbols.is_empty() {
                "N/A".to_string()
            } else {
                r.symbols.join(",")
            };
            [
                r.strategy.clone(),
                symbols,
                summarize_relevant_value(&r.params),
                format!("{:.2}%", r.metrics.total_return * 100.0),
                r.metrics
                    .sharpe
                    .map(|s| format!("{s:.3}"))
                    .unwrap_or_else(|| "N/A".to_string()),
                format!("{:.2}%", r.metrics.max_drawdown * 100.0),
                format!("{:.2}%", r.metrics.fee_ratio * 100.0),
                date_range,
                r.run_at.clone(),
            ]
        })
        .collect();

    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    for w in &mut widths {
        *w += 2;
    }

    let mut out = String::new();
    for (i, h) in headers.iter().enumerate() {
        out.push_str(&format!("{:<w$}", h, w = widths[i]));
    }
    out.push('\n');
    out.push_str(&"-".repeat(widths.iter().sum()));
    out.push('\n');
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            out.push_str(&format!("{:<w$}", cell, w = widths[i]));
        }
        out.push('\n');
    }
    out
}

/// 规范化序列化：把 `StrategyConfig` 转成 `serde_json::Value`（本 workspace 没有开
/// serde_json 的 `preserve_order` feature——见 `Cargo.toml`，`serde_json = { ...,
/// features = ["float_roundtrip"] }`——所以 `Value::Object` 底层是 `BTreeMap`，键
/// 天然按字典序排列）。这是策略指纹（`write_to_library` 里的 `fingerprint`）和
/// 参数摘要（`summarize_params`，下面）共用的基础设施：两者都不再依赖
/// `StrategyConfig` struct 字段声明顺序这个偶然实现细节（CLAUDE.md 禁令 3），
/// 重排 struct 字段不会变指纹、也不会变摘要文本。
pub(crate) fn canonical_params_value(p: &StrategyConfig) -> serde_json::Value {
    serde_json::to_value(p).expect("StrategyConfig 没有自定义 Serialize 实现，序列化不应失败")
}

/// 摘要里各字段的展示顺序（人工登记，不是从 struct 反射出来的）——这是"契约"而不是
/// "偶然实现细节"（CLAUDE.md 禁令 3 说的是后者，不禁止前者）：新增字段不登记在这里
/// 也不会丢，只是会排在下面"未登记字段"那段、按字母序追加，不会像旧版 match 分支
/// 那样忘记接就静默回落成 "kind=xxx"。顺序取自 M7.5 之前每个策略手写分支的既有顺序
/// （零回归要求：这次重构不改变任何一份现有 walk-forward 报告里 `*_params_summary`
/// 字段的字节内容）。
const PARAM_DISPLAY_ORDER: &[&str] = &[
    "factors",
    "fast",
    "slow",
    "lookback",
    "entry_z",
    "exit_z",
    "top_k",
    "rebalance_days",
    "weight",
    // SPEC-M29-增量.md §1：`fixed_weight` 唯一新增字段，排在末尾——新增，不影响任何
    // 既有 kind 的既有摘要（零回归）。`format_scalar` 已经支持渲染任意 object（无
    // `name` 字段时按 `{k=v,...}` 展示，见该函数），`targets: BTreeMap<String,f64>`
    // 序列化后天然是键按字典序排列的 JSON object，不需要专门代码。
    "targets",
];

/// 数组元素若是"含 `name` 字段的对象"（目前只有 `factors: Vec<FactorEntryConfig>`
/// 这一种情况），按 "name(其余字段缩写=值,...)" 渲染——`lookback`/`weight` 分别缩写
/// 成 `lb`/`w`，这是 `FactorEntryConfig`（SPEC-M5-增量.md §2）固定的展示缩写，不是
/// 新的"逐策略 `kind` 分支"：任何未来加进 `factors` 元素的新字段会用全名展示，不会
/// 像旧版那样因为没人记得改 match 分支而悄悄从摘要里消失。
fn abbreviate_key(k: &str) -> &str {
    match k {
        "lookback" => "lb",
        "weight" => "w",
        other => other,
    }
}

fn format_scalar(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => b.to_string(),
        // 走 `as_f64()` + Rust 的 `f64::to_string()`（不是 `serde_json::Number` 自己的
        // Display）：前者对整数值的浮点数省略尾随 `.0`（`1.0` -> `"1"`），后者不一定，
        // 跟旧版手写 `v.to_string()`（Rust f64 Display）的展示口径保持一致。
        serde_json::Value::Number(n) => n
            .as_f64()
            .map(|f| f.to_string())
            .unwrap_or_else(|| n.to_string()),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(format_scalar)
                .collect::<Vec<_>>()
                .join("+")
        ),
        serde_json::Value::Object(obj) => {
            if let Some(serde_json::Value::String(name)) = obj.get("name") {
                let rest: Vec<String> = obj
                    .iter()
                    .filter(|(k, v)| k.as_str() != "name" && !v.is_null())
                    .map(|(k, v)| format!("{}={}", abbreviate_key(k), format_scalar(v)))
                    .collect();
                format!("{name}({})", rest.join(","))
            } else {
                let rest: Vec<String> = obj
                    .iter()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, v)| format!("{k}={}", format_scalar(v)))
                    .collect();
                format!("{{{}}}", rest.join(","))
            }
        }
    }
}

/// 把一份"字段名 -> Value"的 map 按 `PARAM_DISPLAY_ORDER` 定序拼成 `"key=value,..."`
/// 字符串（非 null 的才拼进去；`"kind"` 一律跳过——摘要本身不展示 kind，那是对比表
/// 自己单独的一列）。`summarize_params`（喂 `canonical_params_value` 的全量 map，
/// 自己需要过滤 null）和 `summarize_relevant_value`（喂 `relevant_params_value` 已经
/// 过滤过的 map，多一次 null 检查是无害的双重保险）共用同一份逻辑——这也是
/// M9-增量.md §3 说的"一处登记两处受益"的落地：`PARAM_DISPLAY_ORDER` 同时驱动展示
/// 顺序和指纹的字段子集判定。
fn render_field_summary(obj: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut parts = Vec::new();
    for key in PARAM_DISPLAY_ORDER {
        if let Some(v) = obj.get(*key)
            && !v.is_null()
        {
            parts.push(format!("{key}={}", format_scalar(v)));
        }
    }
    // 未在 PARAM_DISPLAY_ORDER 里登记过展示顺序的字段（现在没有，给未来留口子）：
    // 按字母序追加在后面，保证"不丢失"优先于"顺序好看"。
    for (k, v) in obj.iter() {
        if k == "kind" || PARAM_DISPLAY_ORDER.contains(&k.as_str()) || v.is_null() {
            continue;
        }
        parts.push(format!("{k}={}", format_scalar(v)));
    }
    parts.join(",")
}

/// 供 `walkforward.rs` 复用（同一套"参数摘要"逻辑，网格里每一项也是 `StrategyConfig`）。
///
/// M7.5 架构巡检：删除了原来"逐策略 `match p.kind.as_str() { ... }`"的手写分支
/// （CLAUDE.md 禁令 4 的真实反例——SPEC-M5 加 `factor_combo` 时就得手动接一个新分支，
/// 忘记接的话会静默回落成没有信息量的 `"kind=xxx"`）。现在从 `canonical_params_value`
/// 的规范化序列化里按 `PARAM_DISPLAY_ORDER` 声明的顺序拼 `key=value`，新增字段不需要
/// 改这个函数，只是排序位置需要显式登记（否则按字母序追加在末尾，不会丢失）。
pub(crate) fn summarize_params(p: &StrategyConfig) -> String {
    let value = canonical_params_value(p);
    render_field_summary(
        value
            .as_object()
            .expect("StrategyConfig 序列化后一定是 JSON object"),
    )
}

/// `render_library_table` 用：`r.params` 现在是 `relevant_params_value` 存下来的
/// （已经过滤过的）`Value`，直接复用同一份渲染逻辑，不需要先转回 `StrategyConfig`。
fn summarize_relevant_value(v: &serde_json::Value) -> String {
    match v.as_object() {
        Some(obj) => render_field_summary(obj),
        None => String::new(),
    }
}

/// M9-增量.md §3：指纹 v3 + `index.jsonl` 的 `params` 存储共用的"相关字段子集"——只含
/// `kind` + 该配置实际非空的字段。复用 `PARAM_DISPLAY_ORDER` 判定"非空即相关"：这份
/// 登记表本就是"每个 kind 用哪些字段"的唯一权威来源（`summarize_params` 已经在用），
/// 这里只是多一个消费者，不是重新发明一遍"这个字段属于哪个 kind"的判断（那样才是
/// 真正的"逐 kind match"，CLAUDE.md 禁令 4 明确不要）。
///
/// 核心过滤逻辑拆成 [`relevant_fields_from_object`]，方便测试直接喂一个手工构造的
/// map（模拟"未来加了个新字段"），不需要真的改 `StrategyConfig` struct。
pub(crate) fn relevant_params_value(p: &StrategyConfig) -> serde_json::Value {
    let full = canonical_params_value(p);
    let obj = full
        .as_object()
        .expect("StrategyConfig 序列化后一定是 JSON object");
    relevant_fields_from_object(obj, &p.kind)
}

fn relevant_fields_from_object(
    obj: &serde_json::Map<String, serde_json::Value>,
    kind: &str,
) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    out.insert(
        "kind".to_string(),
        serde_json::Value::String(kind.to_string()),
    );
    for key in PARAM_DISPLAY_ORDER {
        if let Some(v) = obj.get(*key)
            && !v.is_null()
        {
            out.insert((*key).to_string(), v.clone());
        }
    }
    for (k, v) in obj.iter() {
        if k == "kind" || PARAM_DISPLAY_ORDER.contains(&k.as_str()) || v.is_null() {
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    serde_json::Value::Object(out)
}

/// 当前时间，格式化为文件名/JSON 字段两用的紧凑字符串（毫秒精度，UTC，无冒号）。
/// 用 `std::time::SystemTime` 读系统时钟、`chrono::DateTime::from_timestamp` 纯函数转换
/// ——不启用 chrono 的 `clock` feature（workspace 级别禁用，SPEC §0.2 禁止内核依赖系统
/// 时钟）；这里是 CLI 层的库记录元数据，不是内核账务，读一次系统时钟是正当的。
pub(crate) fn run_at_string() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let dt = chrono::DateTime::from_timestamp(now.as_secs() as i64, now.subsec_nanos())
        .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).expect("epoch 0 一定合法"));
    dt.format("%Y%m%dT%H%M%S%3fZ").to_string()
}

/// FNV-1a 64 位哈希（自实现，不引依赖，SPEC-M3-增量.md §3.5-A 要点 4）。
/// `pub(crate)`：SPEC-M14-增量.md 的 `evaluate` 命令复用它给推荐清单 JSON 算"清单
/// 指纹"（provenance 回链的一部分）——同一份哈希实现，不是分头各写一个。
pub(crate) fn fnv1a_hash(bytes: &[u8]) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET_BASIS;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// 取 FNV-1a 64 位哈希的十六进制表示，截断到 10 个字符（40 bit）作为"短哈希"——
/// 策略库是小规模场景（同一策略的少量参数组合），碰撞概率可忽略；截断纯粹是为了让
/// 文件名不至于因为一串 16 位全量哈希而显得笨重（裁量决定，见回报里的裁量决定清单）。
pub(crate) fn short_fingerprint(bytes: &[u8]) -> String {
    let hex = format!("{:016x}", fnv1a_hash(bytes));
    hex[..10].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_is_deterministic() {
        assert_eq!(fnv1a_hash(b"hello"), fnv1a_hash(b"hello"));
    }

    #[test]
    fn fnv1a_differs_for_different_input() {
        assert_ne!(fnv1a_hash(b"hello"), fnv1a_hash(b"world"));
    }

    #[test]
    fn fnv1a_matches_known_test_vector() {
        // FNV-1a 64 位标准测试向量：空字符串的哈希就是偏移基数本身。
        assert_eq!(fnv1a_hash(b""), 0xcbf29ce484222325);
        // "a" 的 FNV-1a 64 位哈希是一个广泛引用的已知值，用来确认常数和位运算顺序没写反。
        assert_eq!(fnv1a_hash(b"a"), 0xaf63dc4c8601ec8c);
    }

    #[test]
    fn short_fingerprint_is_10_hex_chars() {
        let fp = short_fingerprint(b"{\"kind\":\"sma_cross\"}");
        assert_eq!(fp.len(), 10);
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn run_at_string_is_filename_safe() {
        let s = run_at_string();
        assert!(!s.contains(':'), "文件名不能含冒号: {s}");
        assert!(s.ends_with('Z'));
    }

    fn sample_record(symbols: &[&str], run_at: &str, total_return: f64) -> IndexRecord {
        IndexRecord {
            run_at: run_at.to_string(),
            strategy: "sma_cross".to_string(),
            symbols: symbols.iter().map(|s| s.to_string()).collect(),
            params: relevant_params_value(&StrategyConfig {
                kind: "sma_cross".to_string(),
                fast: Some(20),
                slow: Some(60),
                weight: Some(0.95),
                lookback: None,
                top_k: None,
                rebalance_days: None,
                factors: None,
                entry_z: None,
                exit_z: None,
                rank_buffer: None,
                min_hold_days: None,
                sizing_kind: None,
                sizing_lookback: None,
                symbol: None,
                targets: None,
            }),
            data: DataSummary {
                files: symbols
                    .iter()
                    .map(|s| {
                        (
                            s.to_string(),
                            PathBuf::from(format!("data/ashare/{s}_daily.csv")),
                        )
                    })
                    .collect(),
                rows: 2823,
                first_date: NaiveDate::from_ymd_opt(2015, 1, 5),
                last_date: NaiveDate::from_ymd_opt(2026, 8, 14),
                universe: None,
            },
            metrics: qb_report::Metrics {
                total_return,
                annualized_return: 0.0,
                annualized_vol: 0.0,
                sharpe: None,
                max_drawdown: 0.0,
                max_drawdown_start: None,
                max_drawdown_end: None,
                calmar: None,
                num_trades: 0,
                total_fees: 0.0,
                fee_ratio: 0.0,
                win_rate: None,
                num_rebalances: 0,
                avg_holdings: 0.0,
                turnover: None,
                halt_rejections: 0,
                rejections_by_reason: std::collections::BTreeMap::new(),
                sortino: None,
                alpha: None,
                beta: None,
                monthly_returns: vec![],
                total_cash_interest: 0.0,
            },
            report_path: PathBuf::from("/tmp/report.json"),
        }
    }

    /// 协调者反馈的场景：同参数（fast=20,slow=60,weight=0.95）、不同标的（510300 vs
    /// 600519），两行结果如果只看"策略"列会长得一模一样、无法区分——加一个"标的"列
    /// 之后，表格必须能在文本里同时看到两个标的代码，且两行内容本身仍然可辨（收益率
    /// 不同）。这个测试直接断言表格渲染函数的输出，不依赖跑真实回测。
    #[test]
    fn comparison_table_distinguishes_same_params_different_symbols() {
        let records = vec![
            sample_record(&["510300"], "20260817T080047533Z", -0.2208),
            sample_record(&["600519"], "20260817T080047866Z", 3.9381),
        ];
        let table = render_library_table(&records);

        assert!(table.contains("标的"), "表头应包含“标的”列: {table}");
        assert!(table.contains("510300"), "应能看到 510300: {table}");
        assert!(table.contains("600519"), "应能看到 600519: {table}");

        // 两个标的应该分别出现在各自那一行里，不是随便出现在表格任意角落。
        let line_510300 = table.lines().find(|l| l.contains("510300")).unwrap();
        let line_600519 = table.lines().find(|l| l.contains("600519")).unwrap();
        assert!(
            line_510300.contains("-22.08%"),
            "510300 那一行应该是负收益: {line_510300}"
        );
        assert!(
            line_600519.contains("393.81%"),
            "600519 那一行应该是正收益: {line_600519}"
        );
    }

    #[test]
    fn comparison_table_joins_multiple_symbols_with_comma() {
        let records = vec![sample_record(
            &["510300", "600519"],
            "20260817T080047533Z",
            0.1,
        )];
        let table = render_library_table(&records);
        assert!(table.contains("510300,600519"), "多标的应逗号连接: {table}");
    }

    /// SPEC-M26-增量.md §4："universe 模式 5000+ 标的不逐列展示"——`comparison_table`
    /// 靠 `data.universe` 是不是 `Some` 来决定展示形态，不是靠 `symbols` 是否为空。
    #[test]
    fn universe_mode_record_shows_summarized_count_not_symbol_list() {
        let mut record = sample_record(&[], "20260821T000000000Z", 0.05);
        record.data.universe = Some(UniverseSummary {
            manifest_path: PathBuf::from("data/universe/2026-08-20.csv"),
            manifest_date: NaiveDate::from_ymd_opt(2026, 8, 20).unwrap(),
            manifest_symbol_count: 5243,
            matched_symbol_count: 15,
            missing_symbol_count: 5228,
            history: None,
        });
        let table = render_library_table(&[record]);
        let row = table
            .lines()
            .find(|l| l.contains("只（清单目录）"))
            .expect("应该有一行展示 universe 摘要计数");
        assert!(
            row.contains("15 只（清单目录）"),
            "universe 模式应该展示摘要计数，不是逐列标的或 N/A 兜底: {row}"
        );
    }

    #[test]
    fn cs_momentum_params_are_summarized_not_just_kind_name() {
        let p = StrategyConfig {
            kind: "cs_momentum".to_string(),
            fast: None,
            slow: None,
            weight: Some(0.95),
            lookback: Some(120),
            top_k: Some(3),
            rebalance_days: Some(20),
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        };
        let summary = summarize_params(&p);
        assert!(
            !summary.starts_with("kind="),
            "应该展开真实参数，不是回落成 kind=xxx: {summary}"
        );
        assert!(summary.contains("lookback=120"));
        assert!(summary.contains("top_k=3"));
        assert!(summary.contains("rebalance_days=20"));
        assert!(summary.contains("weight=0.95"));
    }

    /// SPEC-M23-增量.md §5："必须修正 `summarize_params` 纳入两个新字段（否则不同 sizer
    /// 的网格候选在摘要表里无法区分）"。`sizing_kind`/`sizing_lookback` 没有被登记进
    /// `PARAM_DISPLAY_ORDER`（跟 `rank_buffer`/`min_hold_days` 同样的既有先例——两者也
    /// 没有登记，见该常量的文档：未登记字段不会丢失，只是按字母序追加在末尾）；这条
    /// 测试钉住"确实没丢"这个事实本身，不是靠隐含假设。
    #[test]
    fn sizing_kind_and_lookback_are_summarized_when_present() {
        let p = StrategyConfig {
            kind: "cs_momentum".to_string(),
            fast: None,
            slow: None,
            weight: Some(0.95),
            lookback: Some(120),
            top_k: Some(3),
            rebalance_days: Some(20),
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: Some("inverse_volatility".to_string()),
            sizing_lookback: Some(60),
            symbol: None,
            targets: None,
        };
        let summary = summarize_params(&p);
        assert!(
            summary.contains("sizing_kind=inverse_volatility"),
            "{summary}"
        );
        assert!(summary.contains("sizing_lookback=60"), "{summary}");
    }

    #[test]
    fn equal_weight_hold_params_are_summarized() {
        let p = StrategyConfig {
            kind: "equal_weight_hold".to_string(),
            fast: None,
            slow: None,
            weight: Some(1.0),
            lookback: None,
            top_k: None,
            rebalance_days: None,
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        };
        assert_eq!(summarize_params(&p), "weight=1");
    }

    /// SPEC-M29-增量.md §1：`targets` 是 BTreeMap，序列化后键天然按字典序排列——
    /// "518880" < "AAA" < "BBB" 字典序（数字字符 < 大写字母），断言展示顺序确定、
    /// 不依赖插入顺序。
    #[test]
    fn fixed_weight_params_are_summarized() {
        let mut targets = BTreeMap::new();
        targets.insert("BBB".to_string(), 0.4);
        targets.insert("AAA".to_string(), 0.6);
        let p = StrategyConfig {
            kind: "fixed_weight".to_string(),
            fast: None,
            slow: None,
            weight: None,
            lookback: None,
            top_k: None,
            rebalance_days: Some(60),
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: Some(targets),
        };
        assert_eq!(
            summarize_params(&p),
            "rebalance_days=60,targets={AAA=0.6,BBB=0.4}"
        );
    }

    #[test]
    fn mean_reversion_params_are_summarized() {
        // SPEC-M8-增量.md §2 的示例配置顺序：lookback, entry_z, exit_z, weight。
        let p = StrategyConfig {
            kind: "mean_reversion".to_string(),
            fast: None,
            slow: None,
            weight: Some(0.95),
            lookback: Some(20),
            top_k: None,
            rebalance_days: None,
            factors: None,
            entry_z: Some(-2.0),
            exit_z: Some(0.0),
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        };
        assert_eq!(
            summarize_params(&p),
            "lookback=20,entry_z=-2,exit_z=0,weight=0.95"
        );
    }

    // --- SPEC-M9-增量.md §3：指纹 v3 ---

    fn cs_momentum_sample() -> StrategyConfig {
        StrategyConfig {
            kind: "cs_momentum".to_string(),
            fast: None,
            slow: None,
            weight: Some(0.95),
            lookback: Some(120),
            top_k: Some(3),
            rebalance_days: Some(20),
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        }
    }

    #[test]
    fn relevant_params_value_drops_fields_irrelevant_to_this_kind() {
        // cs_momentum 用不到 entry_z/exit_z/factors——`relevant_params_value` 应该
        // 完全不含这几个 key（不是含着但值为 null），JSON 序列化后不应该出现
        // 这几个字段名。
        let value = relevant_params_value(&cs_momentum_sample());
        let json = serde_json::to_string(&value).unwrap();
        assert!(
            !json.contains("entry_z"),
            "cs_momentum 不该带 entry_z 噪声: {json}"
        );
        assert!(
            !json.contains("exit_z"),
            "cs_momentum 不该带 exit_z 噪声: {json}"
        );
        assert!(
            !json.contains("factors"),
            "cs_momentum 不该带 factors 噪声: {json}"
        );
        assert!(json.contains("\"kind\":\"cs_momentum\""));
        assert!(json.contains("\"lookback\":120"));
    }

    #[test]
    fn fingerprint_v3_is_unaffected_by_a_simulated_future_field_that_is_null_for_this_kind() {
        // M9-增量.md §3 的锁死测试："给 struct 加一个假字段（测试内模拟），既有 kind
        // 指纹不变"。这正是 M8 报告里预警、v2（M7.5）会踩的坑：加 entry_z/exit_z 后
        // cs_momentum 的指纹从 1f83a16421 漂移到 b9c19db103，它自己一个字段都没变——
        // 唯一原因是 v2 哈希"整个规范化 struct"，新字段=null 也会改变哈希输入的字节。
        //
        // 没法真的往 Rust 的 StrategyConfig struct 里塞一个假字段（编译期固定字段
        // 集合），所以在 canonical JSON 这一层模拟：手工往 `canonical_params_value`
        // 的输出对象里额外插一个 `"totally_new_field_from_future_milestone": null`
        // （代表"未来某个新策略给 StrategyConfig 加的字段，对 cs_momentum 而言恒为
        // null"），验证 `relevant_fields_from_object`（`relevant_params_value` 的核心
        // 过滤逻辑）产出的指纹输入逐字节不变。
        let p = cs_momentum_sample();
        let base_obj = canonical_params_value(&p).as_object().unwrap().clone();

        let without_fake = relevant_fields_from_object(&base_obj, &p.kind);

        let mut obj_with_fake = base_obj;
        obj_with_fake.insert(
            "totally_new_field_from_future_milestone".to_string(),
            serde_json::Value::Null,
        );
        let with_fake = relevant_fields_from_object(&obj_with_fake, &p.kind);

        assert_eq!(
            serde_json::to_vec(&without_fake).unwrap(),
            serde_json::to_vec(&with_fake).unwrap(),
            "新增一个（对当前 kind 而言恒为 null 的）字段不应该改变指纹输入的字节"
        );
    }

    #[test]
    fn fingerprint_v3_changes_when_a_non_null_unlisted_field_is_actually_set() {
        // 对照组：上面那条测试证明"恒为 null 的假字段"不影响指纹，这里证明"真的有非
        // null 值的未知字段"依然会被计入（不是任何字段都被无脑吞掉）——两者合起来才是
        // 完整的行为规格："只过滤 null，不过滤有值的字段"。
        let p = cs_momentum_sample();
        let base_obj = canonical_params_value(&p).as_object().unwrap().clone();

        let without_fake = relevant_fields_from_object(&base_obj, &p.kind);

        let mut obj_with_value = base_obj;
        obj_with_value.insert(
            "a_field_with_a_real_value".to_string(),
            serde_json::json!(42),
        );
        let with_value = relevant_fields_from_object(&obj_with_value, &p.kind);

        assert_ne!(
            serde_json::to_vec(&without_fake).unwrap(),
            serde_json::to_vec(&with_value).unwrap(),
            "有实际非 null 值的未知字段应该被计入，不应该被静默丢弃"
        );
    }

    #[test]
    fn fingerprint_v3_differs_across_kinds_even_with_overlapping_field_values() {
        // buy_and_hold{weight=1.0} 跟 equal_weight_hold{weight=1.0} 除了 kind 之外
        // 字段值完全重叠——如果指纹忘了把 kind 本身编码进去，两者会撞在一起。
        let bah = StrategyConfig {
            kind: "buy_and_hold".to_string(),
            fast: None,
            slow: None,
            weight: Some(1.0),
            lookback: None,
            top_k: None,
            rebalance_days: None,
            factors: None,
            entry_z: None,
            exit_z: None,
            rank_buffer: None,
            min_hold_days: None,
            sizing_kind: None,
            sizing_lookback: None,
            symbol: None,
            targets: None,
        };
        let ewh = StrategyConfig {
            kind: "equal_weight_hold".to_string(),
            ..bah.clone()
        };
        let fp_bah = short_fingerprint(&serde_json::to_vec(&relevant_params_value(&bah)).unwrap());
        let fp_ewh = short_fingerprint(&serde_json::to_vec(&relevant_params_value(&ewh)).unwrap());
        assert_ne!(
            fp_bah, fp_ewh,
            "不同 kind 即使字段值完全重叠，指纹也不应该相同"
        );
    }

    #[test]
    fn fingerprint_v3_is_stable_across_repeated_calls() {
        let p = cs_momentum_sample();
        let fp1 = short_fingerprint(&serde_json::to_vec(&relevant_params_value(&p)).unwrap());
        let fp2 = short_fingerprint(&serde_json::to_vec(&relevant_params_value(&p)).unwrap());
        assert_eq!(fp1, fp2);
    }
}
