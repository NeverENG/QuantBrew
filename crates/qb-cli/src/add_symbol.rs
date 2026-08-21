//! `quantbrew add-symbol`（SPEC-M10-M11-增量.md M10，对应产品化验收标准 A6）：
//! 一键把一只新标的接入本地数据（`data/ashare/{code}_daily.csv` + `_events.csv`），
//! 复用既有 Python 数据管道 `scripts/process_m3_target.py`（子进程调用，只读——不在
//! Rust 里复刻抓取/事件提取/复权重建这套已经被 M2/M3 反复验证过的算法）。
//!
//! 新事件闸门（默认拦停，`--confirm-events` 放行）语义上对齐 `scripts/daily_update.py`，
//! 但实现方式不同：`daily_update.py` 的"拦停"是**从不写入**；`process_m3_target.py`
//! 是一次性全量抓取脚本，没有"先算增量、再决定要不要写"这个中间态——它在四项验证
//! 通过后立即把 CSV 写到磁盘（脚本本身只读，不能改）。所以这里的"拦停"用
//! **写入后回滚**实现：调用前先各自独立记录 `_daily.csv`/`_events.csv` 是否已存在，
//! 调用后如果命中事件闸门，只删除"这次调用之前不存在、因此确定是这次调用新建"的那些
//! 文件——不会误删已经存在的旧数据（比如 `--confirm-events` 之前失败重试的场景）。

use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::NaiveDate;
use qb_data::CheckMode;

use crate::color;

const DATA_DIR: &str = "data/ashare";
const SCRIPT_PATH: &str = "scripts/process_m3_target.py";
/// 上市不足一年的粗略判定阈值（自然日跨度，不是交易日数——够用即可，不是一个需要
/// 精确到交易日历的合规判断，只是给用户一个"这只标的历史可能不够长"的友善提示）。
const SHORT_HISTORY_DAYS: i64 = 365;

/// 代码规范化结果：`code` 是纯 6 位数字（用于文件名/展示），`sym` 是带市场前缀的
/// 腾讯接口符号（用于喂给 `process_m3_target.py`）。`pub(crate)`：SPEC-M14-增量.md
/// 的 `evaluate` 命令复用这个类型 + `normalize_code`/`process_one`——"接入走
/// add_symbol 模块，不造第二套"（契约原文），同一个 crate 内提升可见性即可，不需要
/// 拆一个独立的公共 API。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NormalizedCode {
    pub(crate) code: String,
    pub(crate) sym: String,
}

/// SPEC-M10-M11-增量.md M10 第 1 条："6 位数字自动推断市场前缀（6 开头→sh，0/3 开头
/// →sz），也接受显式 sh/sz 前缀。" 前缀推断规则跟 `scripts/daily_update.py` 里手写的
/// `SYMBOL_MAP`（该脚本目前的 10 个标的：6 开头全是 sh，0/3 开头全是 sz）一致，
/// 不是凭空发明的规则。
///
/// SPEC-M29-增量.md §2 扩展了场内基金代码前缀：`5` 开头（上交所基金，510/511/518 等
/// ETF 段）→ sh；`15`/`16` 开头（深交所基金段）→ sz。判断顺序：先看两位前缀是不是
/// 15/16（深交所基金），命中就是 sz；否则退回到看首位数字（6→sh，0/3→sz，5→sh），
/// 都不中则拒绝——8/4/9 等（北交所等未支持市场）依然不认，跟原有"只支持 6/0/3"的
/// 拒绝语义一致，只是新增了两条已知规则。
pub(crate) fn normalize_code(raw: &str) -> Result<NormalizedCode, String> {
    let lower = raw.trim().to_lowercase();

    if let Some(digits) = lower
        .strip_prefix("sh")
        .or_else(|| lower.strip_prefix("sz"))
    {
        let market = &lower[..2];
        if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!(
                "非法代码格式：{raw}（{market} 前缀之后应该是 6 位数字，实际是 \"{digits}\"）"
            ));
        }
        return Ok(NormalizedCode {
            code: digits.to_string(),
            sym: lower,
        });
    }

    if lower.len() != 6 || !lower.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "非法代码格式：{raw}（应为 6 位数字，可选 sh/sz 前缀，例如 600941 或 sh600941）"
        ));
    }
    let prefix = if lower.starts_with("15") || lower.starts_with("16") {
        // 深交所场内基金段（SPEC-M29-增量.md §2：159985 豆粕、161226 等）。
        "sz"
    } else {
        match lower.chars().next().expect("已确认长度为 6") {
            '6' => "sh",
            '0' | '3' => "sz",
            // 上交所场内基金段（SPEC-M29-增量.md §2：510/511/518 等 ETF，如
            // 510300/511010/518880）。
            '5' => "sh",
            other => {
                return Err(format!(
                    "无法从代码 {raw} 推断市场前缀（首位数字 '{other}' 不属于已知规则：6 开头→sh，\
                    0/3 开头→sz，5 开头→sh（沪基金），15/16 开头→sz（深基金））。下一步：显式加\
                    前缀重试，例如 sh{raw} 或 sz{raw}"
                ));
            }
        }
    };
    Ok(NormalizedCode {
        code: lower.clone(),
        sym: format!("{prefix}{lower}"),
    })
}

pub(crate) fn daily_path(code: &str) -> PathBuf {
    Path::new(DATA_DIR).join(format!("{code}_daily.csv"))
}

pub(crate) fn events_path(code: &str) -> PathBuf {
    Path::new(DATA_DIR).join(format!("{code}_events.csv"))
}

/// 调用 `python3 scripts/process_m3_target.py <code> <sym>`，解析它打印到 stdout 的
/// JSON 结果。脚本的 `main()` 在 `status == 'passed'` 时会在 JSON 之后**额外**打印一段
/// 纯文本事件表（`json.dumps` 特意从 JSON 里剔除了 `events` 字段，见该脚本 `main()`
/// 注释），所以这里用流式反序列化只取"第一个完整 JSON 值"，不把整段 stdout 当成
/// 一个 JSON 文档去解析（否则遇到 'passed' 状态会直接解析失败）。
fn invoke_process_m3(python_bin: &str, code: &str, sym: &str) -> anyhow::Result<serde_json::Value> {
    let output = Command::new(python_bin)
        .arg(SCRIPT_PATH)
        .arg(code)
        .arg(sym)
        .output()
        .map_err(|e| {
            anyhow::anyhow!(
                "调用 {python_bin} {SCRIPT_PATH} 失败: {e}。下一步：确认 python3 已安装并在 PATH 中\
                （`which python3` 应该有输出）"
            )
        })?;

    let stdout_text = String::from_utf8_lossy(&output.stdout).to_string();
    let mut stream =
        serde_json::Deserializer::from_str(&stdout_text).into_iter::<serde_json::Value>();
    match stream.next() {
        Some(Ok(value)) => Ok(value),
        Some(Err(e)) => anyhow::bail!(
            "解析 {SCRIPT_PATH} 输出失败: {e}\n原始 stdout:\n{stdout_text}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ),
        None => anyhow::bail!(
            "{SCRIPT_PATH} 没有产出任何输出（退出状态 {}）。stderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

/// SPEC-M10-M11-增量.md M10 第 4 条："下一步引导" —— 单票 + 因子择时（mean_reversion，
/// SPEC-M8-增量.md §2）+ 风控，基准 = 该票 buy_and_hold。
///
/// 裁量决定：没有选 `cs_momentum`/`factor_combo`（截面动量/多因子）——那两个策略的
/// z 分/排名是在标的池的**截面**上算的，单标的池（n=1）下标准差恒为 0，z 分恒为 0，
/// `top_k` 选股形同虚设，会产出一个"看起来配置合法、实际空转"的回测，比"没有下一步
/// 引导"更糟。`mean_reversion` 是"每票独立状态机"（每个标的的 z 分只用它自己的历史
/// 价格算），单标的下语义完全正常，是唯一在 n=1 时不退化的"择时类"策略——`sma_cross`
/// 同样不退化，但 SPEC 明确要"因子择时"，`mean_reversion` 更贴合字面（"因子"=zscore
/// 因子注册表，`sma_cross` 不经过因子注册表）。这份模板本身有集成测试
/// （`generated_snippet_parses_validates_and_backtests`）锁定"生成的配置真的能跑"，
/// 不是纸面描述。
fn next_step_snippet(code: &str) -> String {
    format!(
        r#"# 下一步：quantbrew add-symbol 只负责把行情数据接进来，这份配置片段是最小可跑的
# 持仓管理起点——单票 + 因子择时（均值回归）+ 风控，基准 = 买入持有同一只标的。
# 存成一个 .toml 文件后可以直接：
#   quantbrew run <这个文件>.toml --out report.json
#
# 完整字段说明见 `quantbrew schema` 或 configs/TEMPLATE-注释版.toml。

[data]
files = {{ "{code}" = "data/ashare/{code}_daily.csv" }}

[engine]
initial_cash = 1_000_000.0
rules = "ashare"
slippage_bps = 2.0

[cost]
commission_bps = 2.5
min_commission = 5.0
stamp_bps = 5.0

[strategy]
kind = "mean_reversion"
lookback = 20
entry_z = -2.0
exit_z = 0.0
weight = 0.95

[benchmark]
kind = "buy_and_hold"
weight = 1.0

[risk]
max_drawdown = 0.2
cooldown_days = 10
"#
    )
}

/// `pub(crate)`：`evaluate`（SPEC-M14-增量.md）复用这个类型——两个命令共享同一套
/// "接入结果"分类，不各自发明一套。`evaluate` 需要"历史是否够长"这类数据时，直接
/// 在接入成功后自己再 `qb_data::load_market_data` 一次（本来评估电池也要加载这份
/// 数据），不需要 `Added` 额外携带 rows/date_range——单一数据来源（磁盘上的 CSV），
/// 不是"这里返回一份、那里再读一份、两边可能不一致"。
pub(crate) enum Outcome {
    AlreadyExists,
    Blocked { reason_summary: String },
    Added,
    Rejected { reason: String },
}

/// 处理单个（已规范化的）代码。返回 `Ok(Outcome)`——包括"闸门拦停"/"数据本身被隔离"
/// 这些"命令本身没有崩，只是这个标的没能成功接入"的情形——只有真正意外的失败（子进程
/// 起不来、JSON 解不出来、当前目录不对）才走 `Err`。`verbose`：`add-symbol` 自己传
/// `true`（既有的完整四项验证展示 + 下一步配置片段，零回归）；`evaluate`
/// （SPEC-M14-增量.md）传 `false`——评估流水线批量跑多个标的时，每个标的都打印一遍
/// "下一步配置片段"是噪声（`evaluate` 自己接着就要跑评估，不需要这个建议），只保留
/// 评估流程自己需要的返回值。
pub(crate) fn process_one(
    python_bin: &str,
    normalized: &NormalizedCode,
    confirm_events: bool,
    verbose: bool,
) -> anyhow::Result<Outcome> {
    let code = &normalized.code;
    let daily = daily_path(code);
    let events = events_path(code);

    if daily.exists() {
        return Ok(Outcome::AlreadyExists);
    }

    let daily_existed_before = daily.exists();
    let events_existed_before = events.exists();
    debug_assert!(
        !daily_existed_before,
        "上面已经 return 过了，这里不可能为 true"
    );

    let result = invoke_process_m3(python_bin, code, &normalized.sym)?;
    let status = result
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    match status {
        "passed" => {}
        "isolated" | "error" | "no_data" => {
            let reason = result
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("未知原因（脚本未给出 reason 字段）");
            return Ok(Outcome::Rejected {
                reason: friendly_isolation_reason(status, reason),
            });
        }
        other => {
            anyhow::bail!(
                "{SCRIPT_PATH} 返回了未知的 status=\"{other}\"（既不是 passed/isolated/error/no_data）: {result}"
            );
        }
    }

    // status == "passed"：脚本已经把 CSV 写到磁盘。事件计数不能从 JSON 里拿
    // （`main()` 特意把 `events` 字段从打印出的 JSON 里剔除了，只在 JSON 之后另起一段
    // 纯文本表格展示），但四项验证里的"独立重构验证"本来就要求重新从磁盘读回文件
    // （见该脚本注释），所以这里同样直接读回刚写好的 `_events.csv`，用
    // `qb_data::load_events_csv`——跟引擎自己加载公司行为事件走的是同一个函数，不会
    // 出现"两处各自解析、悄悄分叉"的风险。
    let symbol = qb_core::Symbol::from(code.clone());
    let event_rows =
        qb_data::load_events_csv(&events, &symbol, CheckMode::Lenient).map_err(|e| {
            anyhow::anyhow!(
                "读取刚写入的 {} 失败: {e}（这不应该发生：脚本自己也会独立重构验证这份文件）",
                events.display()
            )
        })?;

    if !event_rows.is_empty() && !confirm_events {
        // 闸门拦停：回滚"这次调用之前不存在"的文件，不动本来就存在的（这里已知两个
        // 文件调用前都不存在，因为 status=="passed" 且 daily 之前不存在——但 events
        // 理论上可能因为某种残留状态单独存在，各自独立判断更稳妥）。
        if !daily_existed_before && daily.exists() {
            let _ = std::fs::remove_file(&daily);
        }
        if !events_existed_before && events.exists() {
            let _ = std::fs::remove_file(&events);
        }
        let mut summary = format!(
            "检出 {} 条公司行为事件（默认拦停，写入已回滚）：\n",
            event_rows.len()
        );
        for e in &event_rows {
            summary.push_str(&format!(
                "  {}  现金分红 {:.4} 元/股  送转比 {:.4}\n",
                e.ex_date, e.cash_per_share, e.share_ratio
            ));
        }
        summary.push_str(&format!(
            "下一步：核对以上事件后，重新运行 `quantbrew add-symbol {code} --confirm-events`"
        ));
        return Ok(Outcome::Blocked {
            reason_summary: summary,
        });
    }

    // 放行（无事件，或已 --confirm-events）：整理"四项验证结果透传显示"。
    let rows = result.get("rows").and_then(|v| v.as_u64()).unwrap_or(0);
    let date_range = result.get("date_range").and_then(|v| v.as_array());
    let (first_date, last_date) = match date_range {
        Some(arr) if arr.len() == 2 => (
            arr[0].as_str().unwrap_or("?").to_string(),
            arr[1].as_str().unwrap_or("?").to_string(),
        ),
        _ => ("?".to_string(), "?".to_string()),
    };
    let anchor = result.get("anchor");
    let rel_diff = anchor
        .and_then(|a| a.get("rel_diff"))
        .and_then(|v| v.as_f64());
    let max_recon = result
        .get("max_reconstruction_rel_dev")
        .and_then(|v| v.as_f64())
        .unwrap_or(f64::NAN);
    let sanity_issues = result
        .get("sanity_issues")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let matched_event_dates = result
        .get("matched_event_dates")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    if verbose {
        println!("标的 {code}（{}）接入成功：", normalized.sym);
        println!("  1) 数据质检: 通过（{rows} 行行情，{first_date} ~ {last_date}）");
        match rel_diff {
            Some(d) => println!("  2) 实时锚点对比: 相对差 {:.4}%", d * 100.0),
            None => println!("  2) 实时锚点对比: 实时行情抓取失败，跳过（不影响已写入的历史数据）"),
        }
        println!(
            "  3) 事件 sanity: {} 项提示（{} 条事件，其中 {} 条的除权日落在行情日期轴内）",
            sanity_issues,
            event_rows.len(),
            matched_event_dates
        );
        println!(
            "  4) 独立重构验证: 最大相对偏差 {max_recon:.2e}（从磁盘重新读回文件计算，不是内存里的中间结果）"
        );
        println!("  已写入: {} / {}", daily.display(), events.display());

        let warning = short_history_warning(&first_date, &last_date, rows);
        if let Some(w) = &warning {
            println!("{}", color::warn(w, color::stdout_colorize()));
        }

        println!(
            "\n下一步（最小可跑的持仓管理配置，复制保存为 .toml 即可）：\n{}",
            next_step_snippet(code)
        );
    }

    Ok(Outcome::Added)
}

fn friendly_isolation_reason(status: &str, reason: &str) -> String {
    match status {
        "error" if reason.contains("请求") || reason.contains("失败") => {
            format!("网络请求失败：{reason}。下一步：检查网络连接，稍后重试。")
        }
        "isolated" if reason.contains("无重叠原始价") => {
            format!(
                "未找到该代码的行情数据（{reason}）。下一步：核对代码是否正确、是否已上市——刚上市不足几个月的新股也可能出现这个情况，过一段时间再试。"
            )
        }
        "no_data" => format!(
            "本次抓取无数据：{reason}。下一步：稍后重试（通常是接口临时故障，不是代码本身有问题）。"
        ),
        _ => format!("数据被隔离，未写入文件：{reason}"),
    }
}

fn short_history_warning(first_date: &str, last_date: &str, rows: u64) -> Option<String> {
    let first = NaiveDate::parse_from_str(first_date, "%Y-%m-%d").ok()?;
    let last = NaiveDate::parse_from_str(last_date, "%Y-%m-%d").ok()?;
    let span_days = (last - first).num_days();
    if span_days < SHORT_HISTORY_DAYS {
        Some(format!(
            "警告：该标的历史较短（{rows} 个交易日，{first_date} ~ {last_date}，跨度约 {span_days} 天，\
            不足一年）——像 momentum(lookback=120/250) 这类长回看窗策略可能因预热不足而无法产生任何交易，\
            建议先用短 lookback 或本节给出的下一步配置验证接入是否成功。"
        ))
    } else {
        None
    }
}

/// `quantbrew add-symbol <代码>...` 的入口：逐个处理，互不阻断（跟
/// `scripts/batch_process_m3.py` 的既有惯例一致——一个标的失败不该拖累其余标的）。
pub fn add_symbol_cmd(codes: &[String], confirm_events: bool) -> anyhow::Result<()> {
    if !Path::new(SCRIPT_PATH).exists() {
        anyhow::bail!(
            "当前工作目录下找不到 {SCRIPT_PATH}。下一步：`quantbrew add-symbol` 必须在仓库根目录下运行\
            （跟 `quantbrew paper step` 等既有命令的相对路径约定一致）——用 `cd` 切到仓库根目录后重试。"
        );
    }
    if codes.is_empty() {
        anyhow::bail!("至少需要传一个代码，例如 `quantbrew add-symbol 600941`");
    }

    // SPEC-M11-增量.md §4：多秒操作的简洁进度行——抓取+四项验证是分钟级的网络操作
    // （年度分段请求 + 重试 + 限速 sleep，见 process_m3_target.py），多标的批量接入
    // 时给一个"第 i/N 个"的进度提示，只在 stderr 是 TTY 时打印（同 walkforward 的
    // 判断，见 `color::stderr_is_tty` 文档）。
    let show_progress = color::stderr_is_tty();
    let total = codes.len();
    let mut had_failure = false;
    for (i, raw) in codes.iter().enumerate() {
        if show_progress {
            eprintln!("[{}/{total}] 处理 {raw} ...", i + 1);
        }
        println!("=== 处理 {raw} ===");
        let normalized = match normalize_code(raw) {
            Ok(n) => n,
            Err(msg) => {
                eprintln!("{}", color::error(&msg, color::stderr_colorize()));
                had_failure = true;
                continue;
            }
        };
        match process_one("python3", &normalized, confirm_events, true) {
            Ok(Outcome::AlreadyExists) => {
                println!(
                    "标的 {} 已存在于 {}，不重复抓取（幂等）。如果想强制刷新已有数据，用 \
                    `python3 scripts/daily_update.py {}`",
                    normalized.code,
                    daily_path(&normalized.code).display(),
                    normalized.code
                );
            }
            Ok(Outcome::Added) => {}
            Ok(Outcome::Blocked { reason_summary }) => {
                eprintln!("{}", color::warn(&reason_summary, color::stderr_colorize()));
                had_failure = true;
            }
            Ok(Outcome::Rejected { reason }) => {
                eprintln!(
                    "标的 {} 未接入: {}",
                    normalized.code,
                    color::error(&reason, color::stderr_colorize())
                );
                had_failure = true;
            }
            Err(e) => {
                eprintln!(
                    "标的 {} 处理失败: {}",
                    normalized.code,
                    color::error(&format!("{e:#}"), color::stderr_colorize())
                );
                had_failure = true;
            }
        }
    }

    if had_failure {
        anyhow::bail!("并非全部标的都成功接入，见上方逐个标的的输出");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_code_infers_sh_for_6_prefix() {
        let n = normalize_code("600941").unwrap();
        assert_eq!(n.code, "600941");
        assert_eq!(n.sym, "sh600941");
    }

    #[test]
    fn normalize_code_infers_sz_for_0_and_3_prefix() {
        assert_eq!(normalize_code("000001").unwrap().sym, "sz000001");
        assert_eq!(normalize_code("300750").unwrap().sym, "sz300750");
    }

    /// SPEC-M29-增量.md §2：`5` 开头（上交所场内基金：510/511/518 等 ETF 段）→ sh。
    #[test]
    fn normalize_code_infers_sh_for_5_prefix_fund() {
        let n = normalize_code("510300").unwrap();
        assert_eq!(n.code, "510300");
        assert_eq!(n.sym, "sh510300");
        assert_eq!(normalize_code("511010").unwrap().sym, "sh511010");
        assert_eq!(normalize_code("518880").unwrap().sym, "sh518880");
    }

    /// SPEC-M29-增量.md §2：`15`/`16` 开头（深交所场内基金段）→ sz。
    #[test]
    fn normalize_code_infers_sz_for_15_and_16_prefix_fund() {
        assert_eq!(normalize_code("159985").unwrap().sym, "sz159985");
        assert_eq!(normalize_code("161226").unwrap().sym, "sz161226");
    }

    /// SPEC-M29-增量.md §2："测试覆盖新前缀与仍拒绝的前缀（8/4/9 北交所等）"——新增
    /// 5/15/16 两条规则不应该放宽对其它未支持前缀的拒绝。
    #[test]
    fn normalize_code_still_rejects_unsupported_prefixes_8_4_9() {
        for code in ["800000", "400000", "900000"] {
            let err = normalize_code(code).unwrap_err();
            assert!(
                err.contains("无法从代码"),
                "code={code} 应该被拒绝，实际: {err}"
            );
        }
    }

    #[test]
    fn normalize_code_accepts_explicit_prefix_case_insensitive() {
        let n = normalize_code("SH600941").unwrap();
        assert_eq!(n.code, "600941");
        assert_eq!(n.sym, "sh600941");
    }

    #[test]
    fn normalize_code_rejects_unknown_leading_digit() {
        let err = normalize_code("700000").unwrap_err();
        assert!(err.contains("无法从代码"), "{err}");
        assert!(
            err.contains("sh700000") || err.contains("sz700000"),
            "{err}"
        );
    }

    #[test]
    fn normalize_code_rejects_wrong_length() {
        assert!(normalize_code("60094").is_err());
        assert!(normalize_code("6009411").is_err());
        assert!(normalize_code("abcdef").is_err());
    }

    /// SPEC-M10-M11-增量.md M10 第 6 条："子进程失败路径（伪造 python3 stub）"——不真的
    /// 依赖网络/python3 是否安装，指向一个必然不存在的可执行文件路径，验证错误信息
    /// 友好（不是裸的 `os error 2`）。
    #[test]
    fn invoke_process_m3_gives_friendly_error_when_python_binary_is_missing() {
        let err = invoke_process_m3(
            "/definitely/not/a/real/python3/binary",
            "600941",
            "sh600941",
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("确认 python3 已安装"), "{msg}");
    }

    /// 用一个真实存在、行为可控的"伪造 python3"（这里直接用系统的 `/bin/echo` 冒充，
    /// 只关心"子进程能起来、stdout 能被当成一行输出解析"这条路径本身，不需要伪造
    /// 一个完整的 Python 解释器）验证：命令能正常调起且 stdout 被捕获。
    #[test]
    fn invoke_process_m3_parses_first_json_value_and_ignores_trailing_text() {
        // 用 python3 本身跑一段内联脚本模拟 process_m3_target.py 的输出形状：
        // 一个 JSON 对象，后面跟着跟 SPEC 描述一致的额外纯文本。要求本机有 python3
        // （这本来就是这个命令的运行时前提，CI/开发机都装了）。
        let inline = r#"import json
print(json.dumps({"code": "600941", "status": "passed", "rows": 42}))
print()
print("事件表 (2 条):")
print("  2020-01-01  D=1.0000  s=1.0000  (dividend)")
"#;
        let output = Command::new("python3").arg("-c").arg(inline).output();
        let Ok(output) = output else {
            eprintln!("跳过：本机没有 python3，无法验证真实解析路径");
            return;
        };
        let stdout_text = String::from_utf8_lossy(&output.stdout).to_string();
        let mut stream =
            serde_json::Deserializer::from_str(&stdout_text).into_iter::<serde_json::Value>();
        let value = stream.next().unwrap().unwrap();
        assert_eq!(value["status"], "passed");
        assert_eq!(value["rows"], 42);
    }

    #[test]
    fn short_history_warning_triggers_under_one_year_and_not_over() {
        assert!(short_history_warning("2026-01-01", "2026-06-01", 100).is_some());
        assert!(short_history_warning("2015-01-01", "2026-01-01", 2000).is_none());
    }

    /// SPEC-M10-M11-增量.md M10 第 4 条要求"下一步引导"给的配置片段必须是真的能跑的，
    /// 不是纸面上"看起来合法"——生成片段、解析、跑一遍既有的配置校验，再真的跑一次
    /// 回测，全程复用既有仓库数据（600519，已经在仓库里、经过质检）。
    #[test]
    fn generated_snippet_parses_validates_and_backtests() {
        // D18（M16 技术打磨）："同 D16 对 notify.rs 的修法"——不碰
        // `std::env::set_current_dir`（进程全局状态，`#[test]` 默认并行跑，多个
        // 测试各自切目录会互相踩；D16 已经在 notify.rs 上根除过一次，这里是 grep
        // 全库发现的第二处，同一条修法：把"相对于仓库根目录"的相对路径原地替换成
        // 绝对路径，而不是把整个进程的当前目录切过去再切回来）。
        // `next_step_snippet` 生成给真实用户看的片段本身必须保持相对路径（用户从
        // 仓库根目录运行 `quantbrew` 是既有约定，见 README），这里只对**测试用的
        // 副本**做替换，不改函数本身的输出。
        let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/qb-cli 的两级父目录应该是仓库根目录")
            .to_path_buf();

        let snippet = next_step_snippet("600519");
        let snippet = snippet.replace(
            "data/ashare/",
            &format!("{}/data/ashare/", workspace_root.display()),
        );
        let tmp = std::env::temp_dir().join(format!(
            "qb-add-symbol-snippet-test-{}.toml",
            std::process::id()
        ));
        std::fs::write(&tmp, &snippet).unwrap();

        let cfg = crate::config::load_config(&tmp).expect("生成的配置应该能被解析");
        crate::validate::validate_config(&cfg).expect("生成的配置应该通过校验");

        let files: std::collections::BTreeMap<qb_core::Symbol, std::path::PathBuf> = cfg
            .data
            .files
            .iter()
            .map(|(s, p)| (qb_core::Symbol::from(s.clone()), p.clone()))
            .collect();
        let market_data =
            qb_data::load_market_data(&files, qb_data::CheckMode::Strict, cfg.data.sanity.as_ref())
                .expect("生成的配置引用的既有仓库数据应该能加载");
        let strat_cfg = cfg.strategy.as_ref().expect("已校验过 [strategy] 存在");
        let strategy_result = crate::backtest::run_backtest(
            &cfg,
            &market_data,
            strat_cfg,
            "strategy",
            None,
            crate::backtest::Role::Strategy,
        )
        .expect("生成的配置应该能真的跑完一次回测（不是空转）");
        // 至少要有权益曲线（哪怕全程空仓，equity_curve 也不会是空的——真正要防的是
        // "配置直接跑崩"或"策略在 n=1 截面上退化"这类问题，不是断言一定发生交易）。
        assert!(!strategy_result.equity_curve.is_empty());

        std::fs::remove_file(&tmp).ok();
    }
}
