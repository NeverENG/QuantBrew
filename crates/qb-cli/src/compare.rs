//! `quantbrew compare`：两份报告并排对比 + Δ 列（SPEC-M22-增量.md §2）。
//!
//! 只读消费两份 JSON，按结构特征自动识别是 `run` 的 report.json 还是 `walkforward`
//! 的输出（不靠文件名——两种报告各自有独一无二的顶层字段组合，`detect_kind` 只认
//! 这个）。
//!
//! 刻意不经 `qb_report::Report`/`walkforward::WalkForwardReport` 的强类型
//! `Deserialize` 走：那样任何一份报告缺一个 struct 字段（哪怕只是没配 `[significance]`
//! 导致 `skip_serializing_if` 省略掉的字段）都会让整份文件反序列化直接失败——这跟本
//! 命令要的"老报告缺字段显示 `—`，不报错"（SPEC-M22-增量.md §2）正相反。这里改用
//! `serde_json::Value` 逐字段读取：字段不存在就是 `None`，天然对应到表格里的 `—`，
//! 不需要每加一个字段就去 `Metrics`/`WalkForwardReport` 补一次 `#[serde(default)]`。

use std::path::Path;

use anyhow::Context;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReportKind {
    Run,
    Walkforward,
}

fn kind_label(kind: ReportKind) -> &'static str {
    match kind {
        ReportKind::Run => "run 报告",
        ReportKind::Walkforward => "walkforward 输出",
    }
}

/// 结构特征识别：`run` 的 report.json 同时有 `strategy_metrics`/`benchmark_metrics`；
/// `walkforward` 的输出同时有 `oos_metrics`/`windows`。两种报告的顶层形状完全不同，
/// 不存在"两者都命中"的歧义情况。
fn detect_kind(v: &Value) -> Option<ReportKind> {
    if v.get("oos_metrics").is_some() && v.get("windows").is_some() {
        Some(ReportKind::Walkforward)
    } else if v.get("strategy_metrics").is_some() && v.get("benchmark_metrics").is_some() {
        Some(ReportKind::Run)
    } else {
        None
    }
}

/// `run` 报告的"主角"是 `strategy_metrics`（对基准 `benchmark_metrics` 求年化超额）；
/// `walkforward` 报告的"主角"是样本外 `oos_metrics`（对 `benchmark_oos_metrics` 求
/// 年化超额）——两种报告里"值得比较的那组数字"分别叫不同的名字，这里统一成
/// "primary/benchmark"一对，后面的指标抽取逻辑不需要区分 kind。
fn primary_and_benchmark(v: &Value, kind: ReportKind) -> (&Value, &Value) {
    static NULL: Value = Value::Null;
    let (primary_key, bench_key) = match kind {
        ReportKind::Run => ("strategy_metrics", "benchmark_metrics"),
        ReportKind::Walkforward => ("oos_metrics", "benchmark_oos_metrics"),
    };
    (
        v.get(primary_key).unwrap_or(&NULL),
        v.get(bench_key).unwrap_or(&NULL),
    )
}

fn f64_field(obj: &Value, key: &str) -> Option<f64> {
    obj.get(key).and_then(|v| v.as_f64())
}

/// `rejections_by_reason`（M16 起才有的字段，`qb_report::Metrics` 上有
/// `#[serde(default)]` 保底）：把全部拒单原因的计数加总成一个"合计"数字。整个 key
/// 缺失（老报告）时返回 `None`，渲染成 `—`——这正是 SPEC-M22-增量.md §2 点名的
/// "老版本报告缺 `rejections_by_reason` 等新字段时显示 `—`，不报错"那个具体例子。
fn rejections_total(obj: &Value) -> Option<f64> {
    obj.get("rejections_by_reason")
        .and_then(|v| v.as_object())
        .map(|m| m.values().filter_map(|x| x.as_f64()).sum::<f64>())
}

#[derive(Clone, Copy)]
enum FormatKind {
    /// 比例值 ×100、2 位小数、加 `%`（total_return/annualized_return/max_drawdown/
    /// turnover/年化超额都是"比例"口径）。
    Percent,
    /// 4 位小数，不换算（Sharpe、平均持仓这类"比率/计数平均值"）。
    Ratio,
    /// 2 位小数（费用这类金额）。
    Money,
    /// 整数（成交笔数、拒单合计）。
    Count,
}

struct MetricRow {
    label: &'static str,
    fmt: FormatKind,
    a: Option<f64>,
    b: Option<f64>,
}

/// SPEC-M22-增量.md §2 点的名指标，顺序照抄契约原文："总收益/年化/Sharpe/最大回撤/
/// 年化超额/费用/成交笔数/换手/平均持仓/拒单分类合计"。
fn build_rows(a: &Value, kind: ReportKind, b: &Value) -> Vec<MetricRow> {
    let (primary_a, bench_a) = primary_and_benchmark(a, kind);
    let (primary_b, bench_b) = primary_and_benchmark(b, kind);
    let excess = |primary: &Value, bench: &Value| -> Option<f64> {
        Some(f64_field(primary, "annualized_return")? - f64_field(bench, "annualized_return")?)
    };
    vec![
        MetricRow {
            label: "总收益",
            fmt: FormatKind::Percent,
            a: f64_field(primary_a, "total_return"),
            b: f64_field(primary_b, "total_return"),
        },
        MetricRow {
            label: "年化收益",
            fmt: FormatKind::Percent,
            a: f64_field(primary_a, "annualized_return"),
            b: f64_field(primary_b, "annualized_return"),
        },
        MetricRow {
            label: "Sharpe",
            fmt: FormatKind::Ratio,
            a: f64_field(primary_a, "sharpe"),
            b: f64_field(primary_b, "sharpe"),
        },
        MetricRow {
            label: "最大回撤",
            fmt: FormatKind::Percent,
            a: f64_field(primary_a, "max_drawdown"),
            b: f64_field(primary_b, "max_drawdown"),
        },
        MetricRow {
            label: "年化超额(vs基准)",
            fmt: FormatKind::Percent,
            a: excess(primary_a, bench_a),
            b: excess(primary_b, bench_b),
        },
        MetricRow {
            label: "总费用",
            fmt: FormatKind::Money,
            a: f64_field(primary_a, "total_fees"),
            b: f64_field(primary_b, "total_fees"),
        },
        MetricRow {
            label: "成交笔数",
            fmt: FormatKind::Count,
            a: f64_field(primary_a, "num_trades"),
            b: f64_field(primary_b, "num_trades"),
        },
        MetricRow {
            label: "换手率",
            fmt: FormatKind::Percent,
            a: f64_field(primary_a, "turnover"),
            b: f64_field(primary_b, "turnover"),
        },
        MetricRow {
            label: "平均持仓",
            fmt: FormatKind::Ratio,
            a: f64_field(primary_a, "avg_holdings"),
            b: f64_field(primary_b, "avg_holdings"),
        },
        MetricRow {
            label: "拒单分类合计",
            fmt: FormatKind::Count,
            a: rejections_total(primary_a),
            b: rejections_total(primary_b),
        },
    ]
}

/// 把 `-0.0` 归一成 `0.0`（IEEE754 里两者相等，但 `Display`/`{:.2}` 会保留符号位，
/// 渲染成让人费解的 `-0.00`）。既有报告里"理论上是 0 但浮点运算余出一个负零"的字段
/// （如空仓期间的换手率）确实会出现这种值——这是纯粹的展示归一化，不改变比较逻辑。
fn norm_zero(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

fn format_value(v: Option<f64>, fmt: FormatKind) -> String {
    match v {
        None => "—".to_string(),
        Some(x) => {
            let x = norm_zero(x);
            match fmt {
                FormatKind::Percent => format!("{:.2}%", x * 100.0),
                FormatKind::Ratio => format!("{x:.4}"),
                FormatKind::Money => format!("{x:.2}"),
                FormatKind::Count => format!("{x:.0}"),
            }
        }
    }
}

fn format_delta(a: Option<f64>, b: Option<f64>, fmt: FormatKind) -> String {
    match (a, b) {
        (Some(x), Some(y)) => {
            let d = norm_zero(y - x);
            match fmt {
                FormatKind::Percent => format!("{:+.2}pp", d * 100.0),
                FormatKind::Ratio => format!("{d:+.4}"),
                FormatKind::Money => format!("{d:+.2}"),
                FormatKind::Count => format!("{d:+.0}"),
            }
        }
        _ => "—".to_string(),
    }
}

/// 逐窗 `selected_grid_index` 一致性（仅 walkforward）：两份报告各自的 `windows`
/// 数组按下标对齐比较，返回 (一致窗数, 参与比较的窗数)。两份报告窗口数不同时，
/// 只比较较短那份能覆盖到的窗口——不是这个函数要断言的错误，只是如实统计。
fn window_consistency(a: &Value, b: &Value) -> Option<(usize, usize)> {
    let wa = a.get("windows")?.as_array()?;
    let wb = b.get("windows")?.as_array()?;
    let n = wa.len().min(wb.len());
    let mut matched = 0usize;
    for i in 0..n {
        let ia = wa[i].get("selected_grid_index").and_then(|v| v.as_u64());
        let ib = wb[i].get("selected_grid_index").and_then(|v| v.as_u64());
        if ia.is_some() && ia == ib {
            matched += 1;
        }
    }
    Some((matched, n))
}

fn render_table(
    kind: ReportKind,
    a_path: &Path,
    b_path: &Path,
    rows: &[MetricRow],
    window_consistency: Option<(usize, usize)>,
) -> String {
    let headers = ["指标", "A", "B", "Δ(B-A)"];
    let table_rows: Vec<[String; 4]> = rows
        .iter()
        .map(|r| {
            [
                r.label.to_string(),
                format_value(r.a, r.fmt),
                format_value(r.b, r.fmt),
                format_delta(r.a, r.b, r.fmt),
            ]
        })
        .collect();

    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in &table_rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    for w in &mut widths {
        *w += 2;
    }

    let mut out = String::new();
    out.push_str(&format!("类型: {}\n", kind_label(kind)));
    out.push_str(&format!("A: {}\n", a_path.display()));
    out.push_str(&format!("B: {}\n", b_path.display()));
    for (i, h) in headers.iter().enumerate() {
        out.push_str(&format!("{:<w$}", h, w = widths[i]));
    }
    out.push('\n');
    out.push_str(&"-".repeat(widths.iter().sum()));
    out.push('\n');
    for row in &table_rows {
        for (i, cell) in row.iter().enumerate() {
            out.push_str(&format!("{:<w$}", cell, w = widths[i]));
        }
        out.push('\n');
    }
    if let Some((matched, total)) = window_consistency {
        out.push_str(&format!(
            "\nwalkforward 选参一致性（selected_grid_index）：{matched}/{total} 窗一致\n"
        ));
    }
    out
}

#[derive(Debug, Serialize)]
struct CompareRowJson {
    metric: String,
    a: Option<f64>,
    b: Option<f64>,
    delta: Option<f64>,
}

#[derive(Debug, Serialize)]
struct WindowConsistencyJson {
    matched: usize,
    total: usize,
}

#[derive(Debug, Serialize)]
struct CompareOutput {
    kind: String,
    a_path: String,
    b_path: String,
    rows: Vec<CompareRowJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window_consistency: Option<WindowConsistencyJson>,
}

fn load_json(path: &Path) -> anyhow::Result<Value> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("读取 {} 失败", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("解析 {} 失败（不是合法 JSON）", path.display()))
}

pub fn compare_cmd(a_path: &Path, b_path: &Path, out: Option<&Path>) -> anyhow::Result<()> {
    let a = load_json(a_path)?;
    let b = load_json(b_path)?;

    let kind_a = detect_kind(&a).with_context(|| {
        format!(
            "无法识别报告类型: {}（既不含 strategy_metrics+benchmark_metrics 这一对 \
            run 报告特征字段，也不含 oos_metrics+windows 这一对 walkforward 特征字段）",
            a_path.display()
        )
    })?;
    let kind_b = detect_kind(&b).with_context(|| {
        format!(
            "无法识别报告类型: {}（既不含 strategy_metrics+benchmark_metrics，也不含 \
            oos_metrics+windows）",
            b_path.display()
        )
    })?;
    if kind_a != kind_b {
        anyhow::bail!(
            "两份报告类型不一致，无法对比：{} 是{}，{} 是{}",
            a_path.display(),
            kind_label(kind_a),
            b_path.display(),
            kind_label(kind_b)
        );
    }

    let rows = build_rows(&a, kind_a, &b);
    let wc = if kind_a == ReportKind::Walkforward {
        window_consistency(&a, &b)
    } else {
        None
    };

    println!("{}", render_table(kind_a, a_path, b_path, &rows, wc));

    if let Some(out_path) = out {
        let output = CompareOutput {
            kind: kind_label(kind_a).to_string(),
            a_path: a_path.display().to_string(),
            b_path: b_path.display().to_string(),
            rows: rows
                .iter()
                .map(|r| CompareRowJson {
                    metric: r.label.to_string(),
                    a: r.a,
                    b: r.b,
                    delta: match (r.a, r.b) {
                        (Some(x), Some(y)) => Some(y - x),
                        _ => None,
                    },
                })
                .collect(),
            window_consistency: wc.map(|(matched, total)| WindowConsistencyJson { matched, total }),
        };
        let json = serde_json::to_string_pretty(&output).context("序列化对比结果失败")?;
        std::fs::write(out_path, &json)
            .with_context(|| format!("写入 {} 失败", out_path.display()))?;
        println!("对比结果已写入: {}", out_path.display());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detects_run_report() {
        let v = json!({"strategy_metrics": {}, "benchmark_metrics": {}});
        assert_eq!(detect_kind(&v), Some(ReportKind::Run));
    }

    #[test]
    fn detects_walkforward_report() {
        let v = json!({"oos_metrics": {}, "windows": []});
        assert_eq!(detect_kind(&v), Some(ReportKind::Walkforward));
    }

    #[test]
    fn detects_neither() {
        let v = json!({"foo": "bar"});
        assert_eq!(detect_kind(&v), None);
    }

    #[test]
    fn missing_rejections_by_reason_yields_none_not_error() {
        let obj = json!({"total_return": 0.1});
        assert_eq!(rejections_total(&obj), None);
        assert_eq!(format_value(rejections_total(&obj), FormatKind::Count), "—");
    }

    #[test]
    fn present_rejections_by_reason_sums_all_reasons() {
        let obj = json!({"rejections_by_reason": {"Halt": 3, "BelowOneLot": 2}});
        assert_eq!(rejections_total(&obj), Some(5.0));
    }

    #[test]
    fn window_consistency_counts_matching_indices_only() {
        let a = json!({"windows": [{"selected_grid_index": 0}, {"selected_grid_index": 1}]});
        let b = json!({"windows": [{"selected_grid_index": 0}, {"selected_grid_index": 2}]});
        assert_eq!(window_consistency(&a, &b), Some((1, 2)));
    }

    #[test]
    fn window_consistency_handles_unequal_window_counts() {
        let a = json!({"windows": [{"selected_grid_index": 0}, {"selected_grid_index": 1}, {"selected_grid_index": 2}]});
        let b = json!({"windows": [{"selected_grid_index": 0}]});
        assert_eq!(window_consistency(&a, &b), Some((1, 1)));
    }

    #[test]
    fn format_value_is_deterministic_fixed_precision() {
        assert_eq!(format_value(Some(0.123456), FormatKind::Percent), "12.35%");
        assert_eq!(format_value(Some(1.23456), FormatKind::Ratio), "1.2346");
        assert_eq!(format_value(None, FormatKind::Ratio), "—");
    }

    #[test]
    fn render_table_is_deterministic_across_repeated_calls() {
        let a = json!({
            "strategy_metrics": {"total_return": 0.1, "annualized_return": 0.05, "sharpe": 1.2, "max_drawdown": 0.2, "total_fees": 100.0, "num_trades": 10, "turnover": 0.5, "avg_holdings": 3.0},
            "benchmark_metrics": {"annualized_return": 0.02}
        });
        let b = a.clone();
        let rows = build_rows(&a, ReportKind::Run, &b);
        let t1 = render_table(
            ReportKind::Run,
            Path::new("a.json"),
            Path::new("b.json"),
            &rows,
            None,
        );
        let t2 = render_table(
            ReportKind::Run,
            Path::new("a.json"),
            Path::new("b.json"),
            &rows,
            None,
        );
        assert_eq!(t1, t2);
    }

    #[test]
    fn negative_zero_is_normalized_to_plain_zero_in_display() {
        assert_eq!(format_value(Some(-0.0), FormatKind::Money), "0.00");
        assert_eq!(format_value(Some(-0.0), FormatKind::Percent), "0.00%");
        assert_eq!(
            format_delta(Some(0.0), Some(-0.0), FormatKind::Money),
            "+0.00",
            "0.0 - (-0.0) 的浮点减法结果本身就是 -0.0，展示时应该归一成 +0.00"
        );
    }
}
