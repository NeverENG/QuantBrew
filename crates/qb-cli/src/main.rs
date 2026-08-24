//! qb-cli：`quantbrew` 二进制薄壳（SPEC §7，SPEC-M3-增量.md §3.5 策略库+配置校验，
//! SPEC-M4-增量.md walk-forward 样本外验证）。CLI 无交互、幂等，错误信息清晰可定位。

mod add_symbol;
mod backtest;
mod color;
mod compare;
mod config;
mod evaluate;
mod experiment;
mod library;
mod notify;
mod paper;
mod schema;
mod set_override;
mod significance;
mod trades;
mod validate;
mod walkforward;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use chrono::NaiveDate;
use clap::{Parser, Subcommand};
use qb_core::Symbol;
use qb_data::CheckMode;

use library::DataSummary;

// SPEC-M5.5-打磨.md §1："`quantbrew --help` 与各子命令 `--help`：一句话说明 + 一条
// 真实示例命令（clap 的 after_help），中文。"下面每个 `after_help` 里的示例命令都是
// 真实可以直接跑的（用仓库自带的 configs/ 里的文件），不是虚构占位符——照抄能跑通，
// 这是"上手"这条维度的核心诉求。

#[derive(Parser)]
#[command(
    name = "quantbrew",
    // SPEC-M13-增量.md §1 步骤 7："完成自检：quantbrew --version"——部署脚本拿这个
    // 作为"编译产物是不是真的能跑"的最基本自检，之前没有 `version` 属性时 clap 根本
    // 不认识 `--version`/`-V`（`deploy.sh` 语法验证阶段跑出来的真实发现，不是纸面
    // 推测——见回报）。`version.workspace = true`（Cargo.toml 里 0.1.0）就是这里
    // 打印的版本号。
    version,
    about = "QuantBrew：A 股量化回测内核 CLI（确定性、可复现、不下真实订单）。",
    after_help = "常用顺序（从零到第一份报告，见仓库根 README.md）：
  quantbrew add-symbol 600941                          # 0. 想接入新标的先跑这个（可选）
  quantbrew check data/ashare/510300_daily.csv         # 1. 先质检数据
  quantbrew run configs/momentum_10.toml --out r.json  # 2. 跑一次回测
  quantbrew library ./my_library                       # 3. 看历史运行对比表
  quantbrew walkforward configs/momentum_10_walkforward.toml  # 4. 样本外验证
  quantbrew paper init configs/paper_10.toml            # 5. 建立 A 股模拟盘
  quantbrew paper step configs/paper_10.toml             #    每个交易日收盘后跑一次
  quantbrew paper status configs/paper_10.toml           #    查看当前持仓/权益/台账摘要

每个子命令都有自己的 --help（例如 `quantbrew run --help`），带一条可以直接复制运行的示例。"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 按配置跑一次回测，终端打印策略 vs 基准对比表。
    #[command(after_help = "示例：
  quantbrew run configs/momentum_10.toml --out report.json
  quantbrew run configs/momentum_10.toml --out report.json --library ./my_library
  quantbrew run configs/momentum_10.toml --set engine.initial_cash=50000 --out r.json

配置从哪抄：configs/ 目录下的既有文件都可以直接复制改造；配置字段/合法范围见
`quantbrew schema`（机读 JSON Schema）与仓库根 README.md（人读的字段速查表）。
`--set 点路径=值`（SPEC-M22-增量.md §1，可重复）：不用复制配置文件改一两个字段就跑，
如 `--set engine.initial_cash=50000`；点路径按 TOML 结构寻址，数组用下标（如
`walkforward.grid.0.lookback`，仅 `walkforward` 命令用得到）；值的类型由该字段在
TOML 里已有的类型决定。")]
    Run {
        /// 配置文件路径（TOML，字段见 `quantbrew schema` 或 README.md）。
        config: PathBuf,
        /// 把完整 report.json 写到这个路径（不传则只打印终端表格，不落盘）。
        #[arg(long)]
        out: Option<PathBuf>,
        /// 把这次运行追加进策略库（SPEC-M3-增量.md §3.5-A）；不传则行为与之前完全一致。
        #[arg(long)]
        library: Option<PathBuf>,
        /// 覆盖配置里的某个点路径（如 `engine.initial_cash=50000`），可重复
        /// （SPEC-M22-增量.md §1）。发生在 TOML 加载后、校验前；覆盖后的最终配置
        /// 参与后续的参数指纹/策略库记录。
        #[arg(long = "set", value_name = "点路径=值")]
        set: Vec<String>,
    },
    /// 单独质检一份行情 CSV（含同目录下的公司行为事件文件，若存在）。
    #[command(after_help = "示例：
  quantbrew check data/ashare/510300_daily.csv
  quantbrew check data/ashare/510300_daily.csv --lenient   # 坏行降级为警告并跳过

会自动按 `{symbol}_daily.csv` -> `{symbol}_events.csv` 的命名约定找同目录下的公司
行为事件文件一并质检（含事件日必须落在行情日期轴内的交叉检查）；找不到 events 文件
不算错误，只是提示「按无公司行为处理」。")]
    Check {
        /// 行情 CSV 路径（表头 `date,open,high,low,close,volume,amount,adj_close`）。
        csv_path: PathBuf,
        /// 质检失败的行降级为警告并跳过，而不是报错退出。
        #[arg(long)]
        lenient: bool,
    },
    /// 输出配置文件的 JSON Schema（供人/Agent 生成合法配置用）。
    #[command(after_help = "示例：
  quantbrew schema > schema.json

输出到 stdout，是一份手写并跟校验代码常量绑定测试过的 JSON Schema
（SPEC-M3-增量.md §3.5-B），不是从代码反射生成的——数字/枚举跟真实校验逻辑保证一致。")]
    Schema,
    /// 读策略库索引（`quantbrew run --library` 写入的），按策略分组输出对比表。
    #[command(after_help = "示例：
  quantbrew run configs/momentum_10.toml --library ./my_library
  quantbrew library ./my_library

`<dir>` 必须是已经用 `quantbrew run ... --library <dir>` 写过至少一次的目录
（内部有 index.jsonl + reports/ 子目录）；对一个从没写过的空目录跑这个命令会报错，
不是这个命令本身坏了。")]
    Library {
        /// 策略库目录（`quantbrew run --library <dir>` 写入的那个目录）。
        dir: PathBuf,
    },
    /// walk-forward 样本外验证：滚动训练窗选参、测试窗验证，报告过拟合缺口与参数稳定性。
    #[command(after_help = "示例：
  quantbrew walkforward configs/momentum_10_walkforward.toml --out wf.json
  quantbrew walkforward configs/momentum_10_walkforward.toml --set engine.initial_cash=100000

配置需要 [walkforward] 块（train_days/test_days/warmup_days/metric/grid），不是
[strategy] 块——候选参数全部来自 grid 数组，见 configs/momentum_10_walkforward.toml
或 configs/TEMPLATE-注释版.toml 里的完整示例。`--set 点路径=值`（可重复）同 `run`，
见 `quantbrew run --help`。")]
    Walkforward {
        /// 配置文件路径（需要 `[walkforward]` 块，见上面的示例）。
        config: PathBuf,
        /// 把完整 walk-forward 报告 JSON 写到这个路径。
        #[arg(long)]
        out: Option<PathBuf>,
        /// 覆盖配置里的某个点路径，可重复（同 `run --set`，SPEC-M22-增量.md §1）。
        #[arg(long = "set", value_name = "点路径=值")]
        set: Vec<String>,
    },
    /// A股模拟盘（Paper Trading，每日重放模式，SPEC-M6-增量.md）：init/step/status。
    #[command(after_help = "示例（完整流程）：
  quantbrew paper init configs/paper_10.toml
  quantbrew paper step configs/paper_10.toml
  quantbrew paper status configs/paper_10.toml

配置需要 [paper] 块（inception_date + ledger_dir），其余（[strategy]/[benchmark]/
[risk]）跟 `quantbrew run` 完全同一套配置，见 configs/paper_10.toml 或
configs/TEMPLATE-注释版.toml。日常用法：每个交易日收盘后（建议数据更新之后，见
scripts/paper_daily.sh）跑一次 `quantbrew paper step <config>`，不传 --as-of 时
默认取数据里最新的一天；--as-of 主要用于回放历史/演示，正常生产场景不需要传。")]
    Paper {
        #[command(subcommand)]
        action: PaperAction,
    },
    /// 一键接入新标的（SPEC-M10-M11-增量.md M10）：抓取 -> 分层事件提取 -> 四项验证 ->
    /// 写 data/ashare/{code}_daily.csv + _events.csv，调用既有 Python 数据管道
    /// （scripts/process_m3_target.py，只读调用，不复刻抓取逻辑）。
    #[command(after_help = "示例：
  quantbrew add-symbol 600941
  quantbrew add-symbol 600941 300750           # 一次可多只，逐个处理，互不影响
  quantbrew add-symbol 600941 --confirm-events # 检出公司行为事件后放行写入

代码规范化：6 位数字自动推断市场前缀（6 开头→sh，0/3 开头→sz），也接受显式 sh/sz
前缀（如 sh600941）。必须在仓库根目录下运行（脚本路径 scripts/process_m3_target.py
是相对路径，同 `quantbrew paper step` 等既有约定）。

新事件闸门语义与 scripts/daily_update.py 相同：抓到的历史里如果有公司行为事件
（分红/送转），默认不写入（打印检出的事件表，退出码非 0），只有显式加
--confirm-events 才放行——初次接入一个标的时，人工确认一次抽取到的事件是否合理，
比事后错账更便宜。")]
    AddSymbol {
        /// 股票/ETF 代码：6 位数字（自动推断 sh/sz 前缀）或显式 sh/sz 前缀，可传多个。
        codes: Vec<String>,
        /// 放行本次检出的新公司行为事件（默认拦停，语义同 `daily_update.py`）。
        #[arg(long)]
        confirm_events: bool,
    },
    /// webhook 通知配置管理（SPEC-M13-增量.md §2）：不用手改 scripts/notify_config.json。
    #[command(after_help = "示例：
  quantbrew notify set --type feishu --url https://open.feishu.cn/open-apis/bot/v2/hook/xxx
  quantbrew notify set --type dingtalk --url https://oapi.dingtalk.com/robot/send?access_token=xxx --secret SECxxx
  quantbrew notify show
  quantbrew notify test
  quantbrew notify off --yes

写入 scripts/notify_config.json（权限自动设为 600），字段形状跟 scripts/paper_notify.py
的读取约定一致。url/secret 任何时候都不会完整出现在终端输出里：show 只显示 url 最后
8 位，secret 全打码。")]
    Notify {
        #[command(subcommand)]
        action: NotifyAction,
    },
    /// 侦察→内核评估流水线（SPEC-M14-增量.md）：读 QuantScout 推荐清单，逐个标的
    /// 接入 + 标准评估电池 + 裁决表。
    #[command(after_help = "示例：
  quantbrew evaluate recommendations.json --top 3
  quantbrew evaluate recommendations.json --top 3 --confirm-events --library ./my_library

输入是 QuantScout 产出的推荐清单 JSON（结构见其 docs/PRD-选股侦察.md §0：
{as_of, candidates: [{symbol, score, reasons}]}），只读那份文件，不依赖 QuantScout
的代码。评估电池对每个候选跑同一套标准流程：buy_and_hold 基准 + mean_reversion
(lookback=20,entry_z=-2.0,exit_z=0.0,weight=0.95) 的 walk-forward
（train=504/test=126,网格 lookback∈{10,20,40}）+ 显著性检验，判级规则/阈值见
README「侦察→内核评估流水线」一节。单标的失败/待确认事件/历史不足都不会中断整批，
终端裁决表 + evaluations/{as_of}_{清单指纹}.json 归档里都会如实体现。")]
    Evaluate {
        /// QuantScout 推荐清单 JSON 路径。
        recommendations: PathBuf,
        /// 评估清单里的前 N 个候选（按清单原始顺序，不是按 score 重新排序）。
        #[arg(long, default_value_t = evaluate::DEFAULT_TOP)]
        top: usize,
        /// 放行接入阶段检出的新公司行为事件（语义同 `add-symbol --confirm-events`）。
        #[arg(long)]
        confirm_events: bool,
        /// 同时把每个候选的评估结果写入策略库（同 `run --library`）。
        #[arg(long)]
        library: Option<PathBuf>,
    },
    /// 交易历史与逐笔分析（SPEC-M17-增量.md）：交易流水表 + 回合（round trip）配对。
    #[command(after_help = "示例：
  quantbrew trades report.json
  quantbrew trades report.json --symbol 600519 --last 50
  quantbrew trades --paper configs/paper_10.toml --json

两种数据源二选一：<report.json>（`quantbrew run --out` 写出的报告文件）或
--paper <paper.toml>（读模拟盘台账 ledger 全史成交）。回合配对与胜率口径见 README
「交易历史与逐笔分析」一节——跟 `run` 报告表里的胜率数字是同一套算法，不是另算
一遍碰巧对上。report.json 数据源没有独立的现价来源，期末仍持仓的回合浮盈显示
N/A（不是伪造成 0）；--paper 数据源会额外加载一次行情取最新收盘价来估浮盈。")]
    Trades {
        /// 回测报告 JSON 路径（跟 --paper 二选一）。
        report: Option<PathBuf>,
        /// 模拟盘配置路径，读 ledger 全史（跟位置参数 <report.json> 二选一）。
        #[arg(long)]
        paper: Option<PathBuf>,
        /// 只看某个标的的交易流水/回合。
        #[arg(long)]
        symbol: Option<String>,
        /// 交易流水表只显示最新 N 笔（默认 20；传 0 显示全部）；不影响回合分析段。
        #[arg(long, default_value_t = 20)]
        last: usize,
        /// 输出全量回合结构的 JSON（供未来 UI/分析消费），忽略 --last 截尾。
        #[arg(long)]
        json: bool,
    },
    /// 两份报告并排对比 + Δ 列（SPEC-M22-增量.md §2）：自动识别 run report.json
    /// 还是 walkforward 输出。
    #[command(after_help = "示例：
  quantbrew compare a.json b.json                  # 两份 run 的 report.json
  quantbrew compare wf_a.json wf_b.json            # 两份 walkforward 输出
  quantbrew compare a.json b.json --out diff.json  # 额外落一份结构化对比 JSON

按结构特征自动识别输入类型（不靠文件名）：同时含 `strategy_metrics`/
`benchmark_metrics` 视为 `run` 报告，同时含 `oos_metrics`/`windows` 视为
`walkforward` 输出。两份输入类型必须一致，否则报错。老版本报告缺 `rejections_by_reason`
等新字段时对应格子显示 `—`，不报错。只读消费两份 JSON，不修改它们；不传 `--out`
则只打印终端表格，不落盘。")]
    Compare {
        /// 第一份报告 JSON 路径。
        a: PathBuf,
        /// 第二份报告 JSON 路径（跟 a 必须是同一种报告：都是 run 或都是 walkforward）。
        b: PathBuf,
        /// 把结构化对比结果写到这个路径（供 agent 消费），不传则只打印终端表格。
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 实验台（SPEC-M31-增量.md）：自动化假设验证的标准插座——人类假设与 Agent 假设
    /// 走同一入口，编排既有 walk-forward/显著性能力，指纹注册表防重复验证。
    #[command(after_help = "示例：
  quantbrew experiment configs/experiment_amihud_gate2.toml --out verdict.json
  quantbrew experiment configs/experiment_amihud_gate2.toml --out verdict.json \\
    --force-rerun --reason \"数据已更新到最新一天，重新过一次证据关\"

假设规格（TOML）字段形状跟 `quantbrew run`/`walkforward` 的配置完全一样（[data]/
[engine]/[cost]/[benchmark]/[walkforward]/[significance]，[significance] 在这里是
必填的），额外多一个顶层 `kind = \"factor_gate\" | \"param_scan\" | \"strategy_gate\"`。
`walkforward.grid` 网格上限 10 项（factor_gate/strategy_gate 恰好 1 项，param_scan
2~10 项）。指纹（假设规格+数据集）命中注册表（experiments/registry.jsonl）直接返回
归档判决（cached:true），不重跑；--force-rerun 必须带 --reason，留痕入账。")]
    Experiment {
        /// 假设规格 TOML 路径（`[kind]` + 完整 walk-forward 配置形状，见上面示例）。
        hypothesis: PathBuf,
        /// 把判决 JSON 写到这个路径。
        #[arg(long)]
        out: PathBuf,
        /// 强制重跑（即使指纹命中已有归档判决），必须配合 --reason。
        #[arg(long)]
        force_rerun: bool,
        /// `--force-rerun` 的理由（留痕入 experiments/registry.jsonl）。
        #[arg(long)]
        reason: Option<String>,
        /// 数据截止日（默认=假设规格加载出的数据里最新的一天）；同时是数据集指纹的
        /// 截止参数——替代系统时钟时间戳，见 `experiment` 模块文档"时间戳确定性处理"。
        #[arg(long)]
        as_of: Option<NaiveDate>,
    },
}

#[derive(Subcommand)]
enum NotifyAction {
    /// 写入/覆盖通知配置（单一渠道）。
    Set {
        /// 渠道类型：feishu | dingtalk | bark | generic。
        #[arg(long)]
        r#type: String,
        /// webhook 地址（必须以 http:// 或 https:// 开头）。
        #[arg(long)]
        url: String,
        /// 可选：签名密钥（飞书/钉钉的"加签"）。
        #[arg(long)]
        secret: Option<String>,
    },
    /// 显示当前配置（url/secret 已打码）。
    Show,
    /// 发一条真实测试消息（子进程调用 scripts/paper_notify.py）。
    Test,
    /// 删除配置文件（需要 --yes 才会真的删除，否则只预览）。
    Off {
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum PaperAction {
    /// 建立模拟盘：校验配置、创建台账目录（幂等，不清空已有台账）。
    Init {
        /// 配置文件路径（需要 `[paper]` 块）。
        config: PathBuf,
        /// 不支持——`paper` 是持续记账台账，临时覆盖配置会让台账与配置文件脱节形成
        /// 静默漂移（SPEC-M22-增量.md §1）。接受这个参数只是为了在误用时给出清楚的
        /// 结构化错误，而不是 clap 自己那句不带理由的"unexpected argument"。
        #[arg(long = "set", hide = true, value_name = "点路径=值")]
        set: Vec<String>,
    },
    /// 执行一次"收盘重跑 + 对账 + 追加台账"（SPEC-M6-增量.md §0 步骤 2~4）。
    Step {
        /// 配置文件路径（需要 `[paper]` 块）。
        config: PathBuf,
        /// 把可见数据截止到这一天（默认=数据里最新的一天）。主要用于回放历史/演示——
        /// 正常每日运行不需要传这个参数。
        #[arg(long)]
        as_of: Option<NaiveDate>,
        /// 数据指纹变化（历史数据被上游修改过）时，显式重建整份台账（旧台账保留为
        /// `ledger.jsonl.bak`）。不是数据变化导致的对账失败，不要用这个参数掩盖问题。
        #[arg(long)]
        rebase: bool,
        /// 不支持，同 `paper init --set`，见其文档。
        #[arg(long = "set", hide = true, value_name = "点路径=值")]
        set: Vec<String>,
    },
    /// 打印当前持仓/权益/待执行订单/历史摘要（纯读台账，不重跑引擎）。
    Status {
        /// 配置文件路径（需要 `[paper]` 块）。
        config: PathBuf,
        /// 不支持，同 `paper init --set`，见其文档。
        #[arg(long = "set", hide = true, value_name = "点路径=值")]
        set: Vec<String>,
    },
}

/// `quantbrew paper` 的三个子动作明确不支持 `--set`（SPEC-M22-增量.md §1）：台账是
/// 持续记账，临时覆盖配置会让台账与配置文件脱节，形成静默漂移，属违反对账纪律的
/// 使用方式。三个子命令仍然在 clap 层接受这个参数（`hide = true`，不出现在
/// `--help` 里），只是为了能在这里给出结构化、说明理由的拒绝——而不是让 clap 自己
/// 报一句不带上下文的"unexpected argument '--set'"。
fn reject_set_on_paper(set: &[String]) -> anyhow::Result<()> {
    if set.is_empty() {
        return Ok(());
    }
    Err(qb_core::ConfigError {
        field: "--set".to_string(),
        value: set.join(", "),
        expected: "`quantbrew paper` 不支持 --set：台账是持续记账，临时覆盖配置会让\
            台账与配置文件脱节、形成静默漂移，属违反对账纪律的使用方式；如果确实需要\
            不同的参数，改配置文件本身，让台账如实反映所用的配置。--set 仅 `run`/\
            `walkforward` 支持"
            .to_string(),
    }
    .into())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Run {
            config,
            out,
            library,
            set,
        } => run_cmd(&config, out.as_deref(), library.as_deref(), &set),
        Command::Check { csv_path, lenient } => check_cmd(&csv_path, lenient),
        Command::Schema => schema_cmd(),
        Command::Library { dir } => library::library_cmd(&dir),
        Command::Walkforward { config, out, set } => {
            walkforward::walkforward_cmd(&config, out.as_deref(), &set)
        }
        Command::Paper { action } => match action {
            PaperAction::Init { config, set } => {
                reject_set_on_paper(&set).and_then(|()| paper::init_cmd(&config))
            }
            PaperAction::Step {
                config,
                as_of,
                rebase,
                set,
            } => reject_set_on_paper(&set).and_then(|()| paper::step_cmd(&config, as_of, rebase)),
            PaperAction::Status { config, set } => {
                reject_set_on_paper(&set).and_then(|()| paper::status_cmd(&config))
            }
        },
        Command::AddSymbol {
            codes,
            confirm_events,
        } => add_symbol::add_symbol_cmd(&codes, confirm_events),
        // `Path::new(".")`：跟改造前的相对路径行为完全一致（生产运行约定 CWD=仓库
        // 根目录，同 `add-symbol`/`paper` 等既有命令）；测试侧不再需要
        // `set_current_dir`，直接传临时目录，见 crates/qb-cli/src/notify.rs 模块
        // 文档。
        Command::Notify { action } => match action {
            NotifyAction::Set {
                r#type,
                url,
                secret,
            } => notify::set_cmd(Path::new("."), &r#type, &url, secret.as_deref()),
            NotifyAction::Show => notify::show_cmd(Path::new(".")),
            NotifyAction::Test => notify::test_cmd(Path::new(".")),
            NotifyAction::Off { yes } => notify::off_cmd(Path::new("."), yes),
        },
        Command::Evaluate {
            recommendations,
            top,
            confirm_events,
            library,
        } => evaluate::evaluate_cmd(&recommendations, top, confirm_events, library.as_deref()),
        Command::Trades {
            report,
            paper,
            symbol,
            last,
            json,
        } => trades::trades_cmd(
            report.as_deref(),
            paper.as_deref(),
            symbol.as_deref(),
            last,
            json,
        ),
        Command::Compare { a, b, out } => compare::compare_cmd(&a, &b, out.as_deref()),
        Command::Experiment {
            hypothesis,
            out,
            force_rerun,
            reason,
            as_of,
        } => experiment::experiment_cmd(
            Path::new("."),
            &hypothesis,
            &out,
            force_rerun,
            reason.as_deref(),
            as_of,
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // `{:#}` 把 anyhow 的 context 链打平成一行链式说明，比默认 Debug 更清晰。
            // SPEC-M11-增量.md §1："错误红"——同 `run` 报告表一样，只在 stderr 真的是
            // TTY 且没设 NO_COLOR 时上色（`color::stderr_colorize()`，不是 stdout 的
            // 判断，见该函数文档：两个流要独立探测）。
            eprintln!(
                "{}",
                color::error(&format!("Error: {e:#}"), color::stderr_colorize())
            );
            ExitCode::FAILURE
        }
    }
}

/// SPEC-M5.5-打磨.md §2："`quantbrew check` 扩展到 events.csv 与 daily↔events 交叉
/// 检查"。`symbol` 只用于展示/事件记录里的品种字段——从文件名推导（`510300_daily.csv`
/// -> `510300`），不要求用户额外传参数，跟 `quantbrew run` 从 `data.files` 的 key
/// 拿到的品种名是同一套约定（`{symbol}_daily.csv`/`{symbol}_events.csv`）。
fn check_cmd(csv_path: &std::path::Path, lenient: bool) -> anyhow::Result<()> {
    let mode = if lenient {
        CheckMode::Lenient
    } else {
        CheckMode::Strict
    };
    let symbol = symbol_from_bars_path(csv_path);
    let summary = qb_data::check_symbol_files(&symbol, csv_path, mode)
        .with_context(|| format!("质检 {} 失败", csv_path.display()))?;
    println!(
        "OK: {} 行行情通过质检: {}",
        summary.bars_rows,
        csv_path.display()
    );
    match summary.events {
        Some((events_path, rows)) => {
            println!(
                "OK: {rows} 行公司行为事件通过质检（含 daily↔events 交叉检查）: {}",
                events_path.display()
            );
        }
        None => {
            let events_path = qb_data::derive_events_path(csv_path);
            println!(
                "提示: 未找到公司行为事件文件 {}（按 `{{symbol}}_events.csv` 命名约定推导），视为无公司行为——如果这个品种确实有分红/送转历史，检查文件名是否匹配约定",
                events_path.display()
            );
        }
    }
    Ok(())
}

/// 从行情 CSV 路径推导品种代码：`510300_daily.csv` -> `510300`（去掉 `_daily` 后缀）；
/// 不是这个命名形态时退化为整个文件名主干（跟 `qb_data::derive_events_path` 的
/// stem 处理是同一条规则，但这里只是要一个"看起来对"的展示用符号，不要求跟数据侧
/// 严格一致——`quantbrew check` 本来就是单文件独立质检，不需要 `data.files` 里的
/// 权威品种名）。
fn symbol_from_bars_path(path: &std::path::Path) -> Symbol {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let name = stem.strip_suffix("_daily").unwrap_or(&stem);
    Symbol::from(name)
}

fn schema_cmd() -> anyhow::Result<()> {
    println!("{}", schema::SCHEMA_JSON);
    Ok(())
}

fn run_cmd(
    config_path: &std::path::Path,
    out: Option<&std::path::Path>,
    library: Option<&std::path::Path>,
    set: &[String],
) -> anyhow::Result<()> {
    let cfg = config::load_config_with_overrides(config_path, set)
        .with_context(|| format!("加载配置 {} 失败", config_path.display()))?;

    // 加载期校验（SPEC-M3-增量.md §3.5-B）：在碰任何数据/引擎之前，先确认整份配置本身
    // 合法。校验失败返回结构化 ConfigError（含字段名/非法值/合法范围），这里用 anyhow
    // 的 `{:#}` 展示给用户，但类型本身在库层面依然是结构化的（qb_core::ConfigError）。
    validate::validate_config(&cfg)
        .with_context(|| format!("配置校验失败: {}", config_path.display()))?;

    // SPEC-M26-增量.md §4/§8 阶段1：`data.mode` 决定市场数据怎么装配。`Files`
    // （缺省）走现状逻辑，逐字节零回归；`Universe` 按清单目录 + 日线目录动态装配，
    // 并额外为"对照A（基准）"单独装配一份只含 `UNIVERSE_DEFAULT_BENCHMARK_SYMBOL`
    // 这一个标的的市场数据（见下方 `benchmark_market_data` 的构造注释——不能让
    // 基准策略在全宇宙市场数据上跑）。
    let (market_data, universe_summary): (qb_data::MarketData, Option<library::UniverseSummary>) =
        match cfg.data.mode {
            config::DataMode::Files => {
                let files: BTreeMap<Symbol, PathBuf> = cfg
                    .data
                    .files
                    .iter()
                    .map(|(sym, path)| (Symbol::from(sym.clone()), path.clone()))
                    .collect();

                let md =
                    qb_data::load_market_data(&files, CheckMode::Strict, cfg.data.sanity.as_ref())
                        .with_context(|| {
                            let paths: Vec<String> =
                                files.values().map(|p| p.display().to_string()).collect();
                            format!(
                                "加载行情数据失败（配置 {} 中声明的数据文件: {}）。\
                    下一步：确认这些路径存在、且是相对于当前工作目录（不是配置文件所在目录）——\
                    可以先用 `quantbrew check <路径>` 单独质检某一个文件，缩小问题范围",
                                config_path.display(),
                                paths.join(", ")
                            )
                        })?;
                (md, None)
            }
            config::DataMode::Universe => {
                // `validate_config` 已经确认 data_dir 必填、universe_manifest_dir/
                // history_manifest_dir 二选一恰好一个。
                let data_dir = cfg
                    .data
                    .data_dir
                    .as_ref()
                    .expect("validate_config 已确认 universe 模式下 data_dir 存在");

                match cfg.data.history_manifest_dir.as_ref() {
                    // SPEC-M26-增量.md §8 阶段3：逐清单时点解析——消费清单目录里
                    // *全部*月度快照，逐回测日取"≤该日最近的一份月度清单"确定当日
                    // 成员，不再"单快照套全历史"。
                    Some(history_dir) => {
                        let assembly = qb_data::load_point_in_time_universe_market_data(
                            history_dir,
                            data_dir,
                            CheckMode::Strict,
                            cfg.data.sanity.as_ref(),
                        )
                        .with_context(|| {
                            format!(
                                "universe 逐清单时点解析装配失败（清单目录 {}，日线目录 {}）",
                                history_dir.display(),
                                data_dir.display()
                            )
                        })?;

                        // SPEC-M26-增量.md §2/§8 阶段3 披露要求：措辞必须明确"逐月
                        // 时点重构"而不是"单快照套全历史"，且必须重申退市幸存者偏差
                        // 依然是 0 消除——两条披露缺一不可。
                        println!(
                            "宇宙装配：逐月时点重构（{} 份清单，{}~{}，来源 {}） | 清单标的并集 {} | \
                            有日线文件 {} | 实际参与 {} | 缺失 {}",
                            assembly.manifest_count,
                            assembly.earliest_manifest_date,
                            assembly.latest_manifest_date,
                            assembly.history_manifest_dir.display(),
                            assembly.union_symbol_count,
                            assembly.matched_symbol_count,
                            assembly.matched_symbol_count,
                            assembly.missing_symbol_count,
                        );
                        println!(
                            "注意：每个回测日取≤该日最近一份月度清单确定当日成员（月内成员不变），\
                            仅消除入场前视偏差；退市幸存者偏差仍为 0 消除（数据源结构性限制，\
                            详见 SPEC-M26-增量.md §2）。"
                        );

                        // SPEC-M26-增量.md §8 阶段3 验收项：早期清单成员数应明显少于
                        // 近期（同一批日线数据，随着更多标的过了各自的 listing_date
                        // 陆续进入清单）。用"这份清单自己的成员数 ∩ 有日线文件"对照，
                        // 不是某一个具体交易日的截面 bar 计数——后者会混入"这一天恰好
                        // 停牌/未成立"的噪声，不是纯粹的清单口径。
                        println!(
                            "早期 vs 近期清单成员数（并集 ∩ 有日线文件共 {} 只可参与，不同月份清单各自口径）：\
                            {} 只 ∩ 有日线文件 {} 只（{}） → {} 只 ∩ 有日线文件 {} 只（{}）",
                            assembly.matched_symbol_count,
                            assembly.earliest_manifest_symbol_count,
                            assembly.earliest_manifest_matched_count,
                            assembly.earliest_manifest_date,
                            assembly.latest_manifest_symbol_count,
                            assembly.latest_manifest_matched_count,
                            assembly.latest_manifest_date,
                        );

                        let summary = library::UniverseSummary {
                            manifest_path: assembly.latest_manifest_path.clone(),
                            manifest_date: assembly.latest_manifest_date,
                            manifest_symbol_count: assembly.union_symbol_count,
                            matched_symbol_count: assembly.matched_symbol_count,
                            missing_symbol_count: assembly.missing_symbol_count,
                            history: Some(library::HistoryManifestSummary {
                                history_manifest_dir: assembly.history_manifest_dir.clone(),
                                manifest_count: assembly.manifest_count,
                                earliest_manifest_date: assembly.earliest_manifest_date,
                                latest_manifest_date: assembly.latest_manifest_date,
                                union_symbol_count: assembly.union_symbol_count,
                            }),
                        };
                        (assembly.market_data, Some(summary))
                    }
                    None => {
                        let manifest_dir = cfg.data.universe_manifest_dir.as_ref().expect(
                            "validate_config 已确认二选一时至少 universe_manifest_dir 存在",
                        );

                        let assembly = qb_data::load_universe_market_data(
                            manifest_dir,
                            data_dir,
                            CheckMode::Strict,
                            cfg.data.sanity.as_ref(),
                        )
                        .with_context(|| {
                            format!(
                                "universe 装配失败（清单目录 {}，日线目录 {}）",
                                manifest_dir.display(),
                                data_dir.display()
                            )
                        })?;

                        // SPEC-M26-增量.md §2/§4 披露要求：装配用的是哪一天的清单快照、
                        // 缺失了多少标的，必须显式打印，不能悄悄选定（阶段1简化：只取*文件名
                        // 最新*的一份快照当"全期成员"，对更早的历史区间存在入场前视偏差——
                        // 时点重构是 SPEC §8 阶段3 的范围，这里如实披露而不是佯装已解决）。
                        println!(
                            "宇宙装配：清单快照 {}（{}） | 清单标的 {} | 有日线文件 {} | 实际参与 {} | 缺失 {}",
                            assembly.manifest_path.display(),
                            assembly.manifest_date,
                            assembly.manifest_symbol_count,
                            assembly.matched_symbol_count,
                            assembly.matched_symbol_count,
                            assembly.missing_symbol_count,
                        );
                        println!(
                            "注意：本次快照被套用到数据集的整个历史区间（阶段1简化，非逐日时点重构），\
                            对更早的历史存在入场前视偏差，不代表幸存者偏差已解决（详见 SPEC-M26-增量.md §2）。"
                        );

                        let summary = library::UniverseSummary {
                            manifest_path: assembly.manifest_path.clone(),
                            manifest_date: assembly.manifest_date,
                            manifest_symbol_count: assembly.manifest_symbol_count,
                            matched_symbol_count: assembly.matched_symbol_count,
                            missing_symbol_count: assembly.missing_symbol_count,
                            history: None,
                        };
                        (assembly.market_data, Some(summary))
                    }
                }
            }
        };

    if market_data.dates().is_empty() {
        anyhow::bail!(
            "行情数据为空（配置 {} 未产出任何交易日）",
            config_path.display()
        );
    }

    // SPEC-M26-增量.md §5：universe 模式下对照A（基准）改用宽基指数 ETF
    // （`config::UNIVERSE_DEFAULT_BENCHMARK_SYMBOL`）买入持有，且**不**在全宇宙市场
    // 数据上跑——`BuyAndHold`/`EqualWeightHold` 这类策略对 `ctx.bars` 里出现的*每个*
    // 标的都会发信号（SPEC §6 澄清的既有语义），复用全宇宙市场数据会让基准变成"买光
    // 整个市场"而不是"买这一个基准"。所以基准要单独装配一份只含这一个标的的市场
    // 数据。`files` 模式原先沿用现状：基准与策略共用同一份市场数据（`None` 分支）；
    // #26 amihud 复测任务书第一步扩展：files 模式下 `[benchmark].symbol` 设置时，同样单独
    // 装配一份只含这一个标的的市场数据（`validate::validate_benchmark_symbol` 已经
    // 确认过这个标的在 `data.files` 里、且 `benchmark.kind == "buy_and_hold"`）。
    // 未设置 `symbol` 时 = 现状零回归（`None` 分支，跟 universe 模式引入之前完全一样）。
    let universe_benchmark_data: Option<qb_data::MarketData> = match cfg.data.mode {
        config::DataMode::Files => match &cfg.benchmark.symbol {
            None => None,
            Some(sym) => {
                let files: BTreeMap<Symbol, PathBuf> = cfg
                    .data
                    .files
                    .iter()
                    .map(|(s, p)| (Symbol::from(s.clone()), p.clone()))
                    .collect();
                println!(
                    "对照A基准：{sym} 买入持有（files 模式单标的基准，#26 amihud 复测任务书第一步；\
                    单独装配、不复用策略侧的多标的市场数据）。"
                );
                Some(backtest::load_single_symbol_market_data(
                    &files,
                    sym,
                    cfg.data.sanity.as_ref(),
                )?)
            }
        },
        config::DataMode::Universe => {
            let data_dir = cfg
                .data
                .data_dir
                .as_ref()
                .expect("validate_config 已确认 universe 模式下 data_dir 存在");
            let mut files = BTreeMap::new();
            files.insert(
                Symbol::from(config::UNIVERSE_DEFAULT_BENCHMARK_SYMBOL),
                data_dir.join(format!(
                    "{}_daily.csv",
                    config::UNIVERSE_DEFAULT_BENCHMARK_SYMBOL
                )),
            );
            println!(
                "对照A基准：{} 买入持有（universe 模式默认，SPEC-M26-增量.md §5；不是 files 模式的 EqualWeightHold(N)，\
                单独装配、不在全宇宙市场数据上跑）。",
                config::UNIVERSE_DEFAULT_BENCHMARK_SYMBOL
            );
            let md = qb_data::load_market_data(&files, CheckMode::Strict, cfg.data.sanity.as_ref())
                .with_context(|| {
                    format!(
                        "universe 模式对照A基准数据加载失败（标的 {}，日线目录 {}）",
                        config::UNIVERSE_DEFAULT_BENCHMARK_SYMBOL,
                        data_dir.display()
                    )
                })?;
            Some(md)
        }
    };
    let benchmark_market_data: &qb_data::MarketData =
        universe_benchmark_data.as_ref().unwrap_or(&market_data);

    // 已经在 validate_config 里确认过 cfg.strategy.is_some()，这里 expect 不是新增的
    // 失败面，只是把"肯定存在"这件事在类型上表达出来。
    let strat_cfg = cfg
        .strategy
        .as_ref()
        .expect("validate_config 已确认 [strategy] 存在");
    let strategy_result = backtest::run_backtest(
        &cfg,
        &market_data,
        strat_cfg,
        "strategy",
        None,
        backtest::Role::Strategy,
    )?;
    let benchmark_result = backtest::run_backtest(
        &cfg,
        benchmark_market_data,
        &cfg.benchmark,
        "benchmark",
        None,
        backtest::Role::Benchmark,
    )?;

    let report = qb_report::build_report(&strategy_result, &benchmark_result);
    // SPEC-M11-增量.md §1/§3/§5：着色只在 stdout 真的是 TTY 且没设 NO_COLOR 时才发生
    // （`color::stdout_colorize()` 是这条判断唯一的入口）；黑盒测试用 `Command::output()`
    // 走管道，这里永远落到 `render_table`（不着色）分支，逐字节等于 M9 基线。
    let table = if color::stdout_colorize() {
        qb_report::render_table_colored(&report)
    } else {
        qb_report::render_table(&report)
    };
    println!("{table}");

    // SPEC-M7-增量.md §1：`[significance]` 整段可选，缺省时这一段完全跳过——不计算、
    // 不打印、JSON 里也不会多出这个 key（零回归：不配置时 report.json 逐字节不变，
    // 见下面 `report_value` 的构造方式——只有 `Some` 分支才会插入 "significance" 键）。
    // "全部落在 qb-cli"（SPEC 原文）：`qb_report::Report` 本身不新增任何字段/类型，
    // 这里用 `serde_json::Value` 合并而不是改 `Report` 的 Rust 结构体形状。
    let significance_json = cfg.significance.as_ref().and_then(|sig_cfg| {
        let strategy_returns = qb_report::daily_returns_of(&strategy_result.equity_curve, strategy_result.initial_cash);
        let benchmark_returns = qb_report::daily_returns_of(&benchmark_result.equity_curve, benchmark_result.initial_cash);
        if strategy_returns.len() != benchmark_returns.len() {
            eprintln!("warning: 策略/基准日收益率序列长度不一致，跳过显著性检验（少见，通常意味着两者的交易日轴没对齐）");
            return None;
        }
        let daily_excess: Vec<f64> = strategy_returns.iter().zip(benchmark_returns.iter()).map(|(s, b)| s - b).collect();
        let ci = significance::bootstrap_ci(&daily_excess, sig_cfg.bootstrap_samples, sig_cfg.bootstrap_seed)?;
        println!("{}", significance::render_bootstrap_section(&ci));
        serde_json::to_value(&ci).ok()
    });

    // report.json 的序列化只做一次，`--out` 和 `--library` 共用同一份字节，保证两处
    // 写出的内容逐字节相同（SPEC-M3-增量.md §3.5 要点 1：确定性边界不能破）。
    let report_json = if let Some(sig_json) = significance_json {
        let mut value = serde_json::to_value(&report).context("序列化报告 JSON 失败")?;
        value["significance"] = sig_json;
        serde_json::to_string_pretty(&value).context("序列化报告 JSON 失败")?
    } else {
        serde_json::to_string_pretty(&report).context("序列化报告 JSON 失败")?
    };

    if let Some(out_path) = out {
        std::fs::write(out_path, &report_json)
            .with_context(|| format!("写入报告文件 {} 失败", out_path.display()))?;
        println!("报告已写入: {}", out_path.display());
    }

    if let Some(lib_dir) = library {
        let dates = market_data.dates();
        // SPEC-M26-增量.md §4：universe 模式下 `files` 留空（不逐个标的塞进
        // index.jsonl），改填 `universe` 摘要；`files` 模式沿用现状（`universe: None`）。
        let data_summary = match &universe_summary {
            None => DataSummary {
                files: cfg.data.files.clone(),
                rows: dates.len(),
                first_date: dates.first().copied(),
                last_date: dates.last().copied(),
                universe: None,
            },
            Some(u) => DataSummary {
                files: BTreeMap::new(),
                rows: dates.len(),
                first_date: dates.first().copied(),
                last_date: dates.last().copied(),
                universe: Some(u.clone()),
            },
        };
        library::write_to_library(
            lib_dir,
            strat_cfg,
            data_summary,
            report.strategy_metrics.clone(),
            &report_json,
        )?;
    }

    Ok(())
}
