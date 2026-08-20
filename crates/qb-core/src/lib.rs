//! qb-core: 领域类型与 trait 定义（SPEC-M1 §3）。
//!
//! 这是全 workspace 的地基 crate。签名即契约：`Symbol`/`Bar`/`Side`/`Order`/`Fill`/
//! `Rejection`/`Position`/`Portfolio`/`Signal`/`Ctx`/`Strategy`/`CostModel`/
//! `Validated`/`TradingRules` 的名字与字段均照抄 SPEC §3，不得改名。
//!
//! 本 crate 刻意保持零业务智能：不知道具体市场规则、不知道具体策略、不做任何 IO。

use std::collections::BTreeMap;
use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// 品种标识符。`#[serde(transparent)]` 使其在 JSON 中（含作为 BTreeMap key 时）
/// 直接序列化为普通字符串，而不是 `{"0": "..."}`。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Symbol(pub String);

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `f.pad(...)`，不是 `write!(f, "{}", self.0)`（SPEC-M17-增量.md 实测踩到的
        // 真实 bug：`quantbrew trades` 的回合表用 `{:<10}` 对齐 `Symbol` 列，结果完全
        // 不对齐——`write!(f, "{}", self.0)` 会新起一次默认格式化，不会把外层
        // `{:<10}` 的宽度/对齐/填充参数转发给内部的 `self.0`；`f.pad()` 是标准库文档
        // 推荐的"转发格式化标志给被包装值"的写法。只有调用方显式写了宽度/对齐参数
        // 时才会有实际差异——现有全部只用裸 `{}`（不带宽度）的调用点输出逐字节不变，
        // 这个改动是纯粹的新增能力，不是行为变更）。
        f.pad(&self.0)
    }
}

impl From<&str> for Symbol {
    fn from(s: &str) -> Self {
        Symbol(s.to_string())
    }
}

impl From<String> for Symbol {
    fn from(s: String) -> Self {
        Symbol(s)
    }
}

/// 一根日线 bar。SPEC-M2 v2 增量：OHLC 改为**不复权原始价**（腾讯 fqkline 空复权参数，
/// 真实世界发生的价格），新增 `adj_close`（后复权收盘价，腾讯 hfq 序列直存）承载
/// "分析用复权价"这条信息，二者语义分离：规则（涨跌停/整手/撮合）用本结构体自身的
/// open/close 等原始价字段；指标/信号用 `adj_close` 字段本身（不是方法——v1 草案
/// 曾经是"原始价 × 单一乘法因子"的 `Bar::adj_close()` 方法，但数据侦查证明腾讯复权是
/// 仿射口径 `adj = α×raw + β`，单一乘法因子表达不了，SPEC-M2 v2 改为直接存储复权价，
/// 见 docs/PROCESSING.md D5/D6/D8 与 SPEC-M2-增量.md v2）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub date: NaiveDate,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub amount: f64,
    /// 后复权收盘价（腾讯 hfq 直存），仅供指标/信号使用，不参与账务/撮合。
    pub adj_close: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Buy,
    Sell,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Side::Buy => write!(f, "buy"),
            Side::Sell => write!(f, "sell"),
        }
    }
}

/// 订单：由策略信号在 T 日收盘后生成，最早在 T+1 日开盘撮合。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Order {
    pub symbol: Symbol,
    pub side: Side,
    pub shares: f64,
    pub signal_date: NaiveDate,
}

/// 成交回报。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub symbol: Symbol,
    pub side: Side,
    pub shares: f64,
    pub price: f64,
    pub fee: f64,
    pub date: NaiveDate,
}

/// 拒单的结构化原因（M7.5 架构巡检，CLAUDE.md 禁令 1：语义不能靠字符串匹配承载——
/// 旧版 `qb_report::compute_metrics` 靠 `reason.contains("停牌")` 判定"是不是停牌拒单"，
/// 改一个字的措辞就会悄悄破坏这项统计而不报错。这里穷举拒单在引擎里真正走过的每一条
/// 独立分支（`qb-engine::rules::AShareRules::validate` 的 5 条 + `qb-engine` 撮合循环
/// 自己直接构造的 2 条），刻意不留一个"Other"兜底变体——留了兜底，未来新增拒单分支的人
/// 就有了"不用改这里也能编译过"的借口，穷举匹配（`match` 不带 `_`）本身就是防止遗漏的
/// 编译期检查。
///
/// `PartialOrd`/`Ord` 是 M16 技术打磨专项新增：`qb_report::Metrics::rejections_by_reason`
/// 要用本枚举当 `BTreeMap` key（SPEC §0.2 禁止 `HashMap`，key 必须能排序）；内存里
/// `BTreeMap` 的遍历序沿用变体声明顺序，纯粹为了让 `BTreeMap` 编译通过，没有
/// "哪种拒单更优先"的业务含义。`Serialize`/`Deserialize` 同批新增：只给这个新
/// `BTreeMap` 字段的 JSON 输出用，序列化成以变体名为 key 的对象，如
/// `{"BelowOneLot":0,"Halt":0,...}`——注意 JSON 里的 key 顺序是 `serde_json` 按变体名
/// 字符串重新排的字母序，不是这里的声明顺序（`serde_json::Value::Object` 底层也是
/// `BTreeMap`，见 `qb-cli/src/library.rs` 关于这一点的注释）；两种顺序各自确定性，
/// 不要混淆。`Rejection.reason_kind` 字段本身仍然 `#[serde(skip)]`，不受影响，
/// `report.json` 里 `Rejection` 的既有形状零变化。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RejectReason {
    /// 当日无 bar（停牌/未上市/已退市），无法撮合。
    Halt,
    /// 涨停/跌停：开盘价相对昨收的涨跌幅超过规则阈值。
    PriceLimit,
    /// T+1 可卖检查未通过：请求卖出量超过今日可卖（`Position.sellable`）。
    InsufficientSellable,
    /// 卖出但当前无持仓。
    NoPosition,
    /// 买入或卖出数量非正。
    NonPositiveShares,
    /// 取整到手数后为 0（买入不足一手；或卖出非清仓且不足一手）。
    BelowOneLot,
    /// 现金不足：按可用现金缩量后仍不足一手，拒单。
    InsufficientCash,
}

/// 供 `Rejection.reason_kind` 字段在（从未真正发生的）反序列化路径上占位用——见该
/// 字段的文档注释。选哪个变体纯属武断，不代表"默认拒单原因"这种概念，只是满足
/// `#[serde(skip, default = ...)]` 的语法要求。
fn default_reject_reason() -> RejectReason {
    RejectReason::Halt
}

/// 拒单记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rejection {
    pub order: Order,
    pub reason: String,
    /// 结构化拒单原因（M7.5 新增）。`#[serde(skip)]`：`Rejection` 会整体序列化进
    /// `report.json`（`Report.strategy_rejections`/`benchmark_rejections`），这个
    /// 字段只给 Rust 内部的统计逻辑（如 `qb_report::compute_metrics` 的
    /// `halt_rejections`）用，不改变既有 JSON 输出的形状——`reason: String` 仍然是
    /// 唯一对外可见、给人看的展示文本，两者各司其职，互不依赖。
    #[serde(skip, default = "default_reject_reason")]
    pub reason_kind: RejectReason,
    pub date: NaiveDate,
}

/// 单一品种持仓。`sellable` 是 T+1 规则的核心字段：今日可卖数量。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Position {
    pub shares: f64,
    pub avg_cost: f64,
    /// T+1: 今日可卖数量。买入当日不增加，隔夜（日终）解锁为 `shares`。
    pub sellable: f64,
}

/// 账户：现金 + 持仓集合。用 BTreeMap 保证遍历序确定（SPEC §0.2 禁止 HashMap 迭代序影响结果）。
/// `Default`（SPEC-M6-增量.md §2）：`RunResult`/测试里需要一个"零状态"占位
/// （`cash=0.0` 加空持仓），供不关心账户细节的测试用 `..Default::default()` 补齐
/// 新增字段，不代表真实回测会产生这个状态（真实构造永远走 `Portfolio::new(initial_cash)`）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Portfolio {
    pub cash: f64,
    pub positions: BTreeMap<Symbol, Position>,
}

impl Portfolio {
    pub fn new(initial_cash: f64) -> Self {
        Portfolio {
            cash: initial_cash,
            positions: BTreeMap::new(),
        }
    }
}

/// 策略产出：目标仓位权重（declarative）。0.0 = 清仓，0.5 = 五成仓。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    pub symbol: Symbol,
    pub target_weight: f64,
}

/// 数据层产出的公司行为事件（SPEC-M2 v2：从独立的 `{symbol}_events.csv` 加载，不再从
/// adj_factor 跳变反推——腾讯复权是仿射口径，单一乘法因子合成法已作废，见 qb-core 顶部
/// Bar 文档与 SPEC-M2-增量.md v2）。`ex_date` 是除权除息/送转日，引擎在该日开盘撮合之前，
/// 按当日开盘前持仓处理：现金分红入账 + 送转比例调整股数。纯分红事件 `share_ratio == 1.0`；
/// 纯送转事件 `cash_per_share == 0.0`；两者可以同时发生。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorporateEvent {
    pub symbol: Symbol,
    pub ex_date: NaiveDate,
    /// 每股现金分红（元/股，除权前股数口径）。
    pub cash_per_share: f64,
    /// 送转/拆分比：除权后股数 = 除权前股数 × share_ratio。纯分红事件为 1.0。
    pub share_ratio: f64,
}

/// 引擎实际执行的公司行为处理记录（报告用，见项目说明：SPEC-M2 只定义了 `CorporateEvent`
/// 这个数据层事件，本结构体是裁量新增的"引擎已处理"回执，比原始事件多了处理前后的
/// 股数与实际入账现金，供报告 JSON 的 `corporate_events` 数组使用）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorporateEventRecord {
    pub symbol: Symbol,
    pub date: NaiveDate,
    pub shares_before: f64,
    pub cash_per_share: f64,
    /// 实际入账现金 = shares_before × cash_per_share。
    pub cash: f64,
    pub share_ratio: f64,
    /// 送转调整后的股数 = shares_before × share_ratio。
    pub shares_after: f64,
}

/// 风控叠加层触发种类（SPEC-M5-增量.md §3）。M7.5 架构巡检记录的预警项（M16 技术
/// 打磨专项修复）：`RiskEvent.kind` 原本是裸 `String`，四个取值只靠文档注释里的一句
/// 话约束，编译器不检查、也没有防呆——跟 `RejectReason` 当年从字符串匹配改成枚举
/// 是同一类修法（CLAUDE.md 禁令 1：语义不能靠字符串承载）。
///
/// `#[serde(rename_all = "snake_case")]` 让四个变体名转 snake_case 之后，恰好就是
/// 改动前手写的四个字符串字面量（`ConcentrationClamp` -> `concentration_clamp`，
/// 以此类推）——`report.json` 里 `risk_events[].kind` 序列化结果逐字节不变，这是
/// "报告 JSON 零变化"这条红线真正被检查的地方（黄金测试的 JSON 断言）。`Display`
/// 手写实现产出同样的四个字符串，供任何用 `{}`/`.to_string()` 展示这个字段的地方
/// （目前没有这样的调用点，纯粹是为了"跟 JSON 序列化结果保持同一份事实"而不是让
/// 两边各自维护一份字符串)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskEventKind {
    ConcentrationClamp,
    VolTargetScale,
    DrawdownBreaker,
    DrawdownCooldown,
}

impl std::fmt::Display for RiskEventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            RiskEventKind::ConcentrationClamp => "concentration_clamp",
            RiskEventKind::VolTargetScale => "vol_target_scale",
            RiskEventKind::DrawdownBreaker => "drawdown_breaker",
            RiskEventKind::DrawdownCooldown => "drawdown_cooldown",
        };
        write!(f, "{s}")
    }
}

/// 风控叠加层（qb-engine，SPEC-M5-增量.md §3）的一次干预记录：日期 + 类型 + 人类可读的
/// 参数/前后权重摘要。放在 qb-core（而不是 qb-engine 自己私有）是因为 qb-report 要把它
/// 塞进报告 JSON 的 `risk_events` 数组——跟 `CorporateEventRecord`/`Rejection` 是同一种
/// "引擎产出的结构化记录，报告层直接消费"的模式，`detail` 用自由文本承载"参数 + 干预
/// 前后权重摘要"（跟 `Rejection.reason: String` 同样的裁量：不为每种风控类型单独定义
/// 强类型 payload，保持这三项风控互相独立、新增第四项时不用改这个结构体）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RiskEvent {
    pub date: NaiveDate,
    pub kind: RiskEventKind,
    pub detail: String,
}

/// 止损/止盈插槽（`ExitOverlay`，SPEC-M24-增量.md §8）的触发种类。跟 `RiskEventKind`
/// 同样的理由不留一个"Other"兜底变体（CLAUDE.md 禁令 1：语义不能靠字符串承载）——
/// `Cooldown` 不是"规则触发"本身，是 §5 再入场冷静期覆盖信号这个独立动作，单独列一种，
/// 不跟三条规则混在一起，保持"这条记录到底是为什么产生的"可以从 `kind` 本身读出来，
/// 不用去猜 `detail` 自由文本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitEventKind {
    /// 固定百分比止损（SPEC-M24-增量.md §8：`stop_loss_pct`）。
    StopLoss,
    /// 移动止盈（SPEC-M24-增量.md §8：`trailing_stop_pct`）。
    TrailingStop,
    /// 时间止损（SPEC-M24-增量.md §8：`time_stop_days`，达标线固定为 0）。
    TimeStop,
    /// 再入场冷静期（SPEC-M24-增量.md §5）：把策略对该标的的信号覆盖为 0。
    Cooldown,
}

impl std::fmt::Display for ExitEventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            ExitEventKind::StopLoss => "stop_loss",
            ExitEventKind::TrailingStop => "trailing_stop",
            ExitEventKind::TimeStop => "time_stop",
            ExitEventKind::Cooldown => "cooldown",
        };
        write!(f, "{s}")
    }
}

/// `ExitOverlay`（qb-engine，SPEC-M24-增量.md §3/§8）的一次干预记录：日期 + 标的 + 类型 +
/// 人类可读的详情。跟 [`RiskEvent`] 是同一种"引擎子系统产出结构化记录、报告层直接消费"
/// 的模式——刻意不复用 `RiskEvent`（这个插槽不是"风控"，是"止损/止盈"，语义不同的两个
/// 子系统各自有自己的记录类型，见 `qb_engine::overlay::SignalOverlayEvent` 如何在引擎内部
/// 把两者分流）。跟 `RiskEvent.detail`（自由文本里嵌标的名）不同，这里显式带 `symbol`
/// 字段：`ExitEvent` 天然是"每次只针对一个标的"的记录，不像回撤熔断那样一次覆盖一批标的，
/// 没有必要把标的塞进自由文本再让报告消费方去解析。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExitEvent {
    pub date: NaiveDate,
    pub symbol: Symbol,
    pub kind: ExitEventKind,
    pub detail: String,
}

/// `UniverseExitOverlay`（qb-engine，SPEC-M26-增量.md §3）干预记录的两种子类型——
/// 跟 `ExitEventKind` 拆 `StopLoss`/`TrailingStop`/`TimeStop`/`Cooldown` 四种一样，这里
/// 也不能只有一个"宇宙退出"笼统变体：`ForcedLiquidation`（正在强制清仓一个仍持有的
/// 头寸，覆盖窗口有限——最多到订单真正成交那天为止）和 `ReEntryBlocked`（拦截一次
/// 策略对已退出标的的重新买入尝试，永久冷静期下可能天天发生）是两件量级完全不同的
/// 事——如果合并成一种，"这次回测到底强制清算了几次"这个问题在"策略每天都想买回来"
/// 的场景下（如 `buy_and_hold`/`equal_weight_hold` 对 `ctx.bars` 里每个标的每天都发
/// 信号）就会被"多少次拦截重新入场"的计数完全淹没，两者必须能分别计数
/// （CLAUDE.md 禁令 1：不能靠 `detail` 字符串里的关键字事后区分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UniverseExitEventKind {
    /// 覆盖一个仍持有的头寸的目标权重为 0，触发/延续强制清仓。
    ForcedLiquidation,
    /// 拦截一次策略对已退出标的的正权重信号（不持有该标的时发生）。
    ReEntryBlocked,
}

impl std::fmt::Display for UniverseExitEventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            UniverseExitEventKind::ForcedLiquidation => "forced_liquidation",
            UniverseExitEventKind::ReEntryBlocked => "re_entry_blocked",
        };
        write!(f, "{s}")
    }
}

/// `UniverseExitOverlay`（qb-engine，SPEC-M26-增量.md §3）的一次干预记录：跟
/// [`ExitEvent`] 同一种"引擎子系统产出结构化记录、报告层直接消费"的模式，刻意不复用
/// `ExitEvent`——这个插槽不是"止损/止盈"，是"宇宙退出强制平仓"，触发来源（显式退出
/// 记录 vs 价格/时间条件）跟账务含义（区别于策略主动卖出）都不同，语义不同的子系统
/// 各自有自己的记录类型（见 `ExitEvent` 文档同一条理由）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniverseExitEvent {
    pub date: NaiveDate,
    pub symbol: Symbol,
    pub kind: UniverseExitEventKind,
    pub detail: String,
}

/// 一次再平衡里，一个入选标的的单个因子归因明细（SPEC-M9-增量.md §2）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FactorContribution {
    /// 因子权重 × 该因子在当日截面上的 z 分（即这个因子对综合分的实际贡献量，带符号）。
    pub weighted_contribution: f64,
    /// 该因子在当日截面上的 z 分（标准化后，均值 0 方差 1；未标准化前的原始因子分不
    /// 在这里——归因关心的是"对综合排名贡献了多少"，不是"原始读数是多少"）。
    pub z_score: f64,
}

/// 一次再平衡里，一个入选（`FactorCombo` 的 top_k 之一）标的的完整因子归因记录
/// （SPEC-M9-增量.md §2）。只有 `FactorCombo` 会产出非空的这份数据——其余策略没有
/// "多因子线性组合"这个概念，`Strategy::attribution()` 默认返回空。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RebalanceAttribution {
    pub date: NaiveDate,
    pub symbol: Symbol,
    /// 跟 `[[strategy.factors]]` 声明顺序一一对应的每个因子的贡献（`factor_name` 用
    /// 配置里的 `name` 字段，如 "momentum"/"reversal"）。
    pub factor_name: String,
    pub contribution: FactorContribution,
}

/// SPEC-M23-增量.md §4/§6（协调者 2026-08-20 裁决："§4 保留，§6 措辞修正为交易行为零
/// 回归"）：每次再平衡的"目标权重合计 vs 实际成交后市值权重合计"对照量。
///
/// `date` 是策略发出这批目标权重信号的那一天（引擎在 T+1 开盘撮合完那批订单之后，
/// 用当天收盘价/账户状态算出 `actual_weight_sum`，记录到这同一个 `date`——"这次
/// 再平衡"整体上属于信号被发出的那一天，不是执行日）。
///
/// 对全部策略统一生效，引擎只看 `Signal.target_weight`，不知道也不需要知道这批权重
/// 是哪个策略、用什么 sizing_kind 产生的——"等权 + 可负担性拒单"场景正是这项对照最
/// 有价值的场景：某些 winner 因为买不起一手被拒单，`target_weight_sum` 与
/// `actual_weight_sum` 之间的缺口就是"留在现金里的那部分"（SPEC §4："不回填，留
/// 现金"）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RebalanceWeightCheck {
    pub date: NaiveDate,
    /// 策略当天广播的信号里，`target_weight > 0` 的那些条目之和（"这次再平衡打算
    /// 达到的总仓位权重"）。
    pub target_weight_sum: f64,
    /// 由这批信号生成的订单在 T+1 开盘撮合完成之后，那批同一批标的的实际市值合计
    /// 占当日权益的比例（"实际达到的总仓位权重"）。跟 `target_weight_sum` 的差值
    /// 体现拒单/停牌/手数取整等原因造成的执行缺口。
    pub actual_weight_sum: f64,
}

/// 策略上下文：只读视图。策略拿不到未来数据——引擎只喂到当前 bar，这是架构级防前视保证。
pub struct Ctx<'a> {
    pub date: NaiveDate,
    /// 当日各品种 bar（只包含今天有行情的品种）。原始价，规则/账务用。
    pub bars: &'a BTreeMap<Symbol, Bar>,
    pub portfolio: &'a Portfolio,
    pub equity: f64,
    /// 新建一手所需的最少股数（SPEC-M21-增量.md §2.2），由引擎在构造 `Ctx` 时填入
    /// `rules.min_tradable_shares()`。只读——策略拿它算可负担性，不该也不能改它。
    pub min_tradable_shares: f64,
}

impl<'a> Ctx<'a> {
    /// 复权收盘价（SPEC-M2 §3）：指标/信号只应该看这个，不应该直接看 `bars[symbol].close`。
    pub fn adj_close(&self, symbol: &Symbol) -> Option<f64> {
        self.bars.get(symbol).map(|b| b.adj_close)
    }

    /// 当日成交额（SPEC-M27-增量.md §1.2：`AmihudIlliq` 因子首次用到 `Bar.amount`）——
    /// 跟 `adj_close` 同一种"只读投影"访问器，不是新概念，只是之前没有因子需要它。
    pub fn amount(&self, symbol: &Symbol) -> Option<f64> {
        self.bars.get(symbol).map(|b| b.amount)
    }
}

pub trait Strategy {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal>;
    fn name(&self) -> &str;

    /// 策略跑完整段回测之后，自己积累的"归因"记录（SPEC-M9-增量.md §2）——目前只有
    /// `FactorCombo` 会覆写这个方法返回非空数据。默认空实现（而不是把它做成必须实现的
    /// 方法）：这是给 `Strategy` trait 加的**新增可选能力**，不是修改既有方法的签名——
    /// 已有的 `SmaCross`/`CsMomentum`/... 等实现完全不用碰，编译器不会因为它们没实现
    /// 这个方法而报错（trait 默认方法），这是比"改 `on_session_close` 的签名塞一个
    /// 归因参数进去"侵入性小得多的扩展方式。
    fn attribution(&self) -> Vec<RebalanceAttribution> {
        Vec::new()
    }
}

pub trait CostModel {
    /// 返回该笔成交的费用（绝对额，非 bps）。
    fn fee(&self, side: Side, notional: f64) -> f64;
}

/// **签名分歧披露（M7.5 架构巡检）**：SPEC-M1-调度内核.md 原文写的是
/// `Reject(String)`（无结构化原因）。M7.5 派发明确要求清除
/// "`halt_rejections` 靠字符串匹配'停牌'判定"这个胶水点——`AShareRules::validate`
/// 是这 5 种拒单原因（涨跌停/T+1/无持仓/数量非正/不足一手）真正被区分出来的唯一
/// 地方，事后在 `qb-engine` 撮合循环里再从 `reason: String` 反推分类，就是把字符串
/// 匹配从"统计层"搬到"trait 边界"，换了个地方犯同一个错误，不是修复。唯一不靠字符串
/// 匹配就能拿到结构化原因的办法，是让产生原因的地方（这个 trait 的返回值）直接带上
/// 它。因此这里把 `Reject` 从 `Reject(String)` 改成 `Reject(RejectReason, String)`——
/// 这是本次巡检的既定清除对象之一，不是随意偏离契约；建议协调者据此更新
/// `docs/SPEC-M1-调度内核.md` 里的这一行签名（本次改动边界不含 `docs/`，无法自己改）。
#[derive(Debug, Clone, PartialEq)]
pub enum Validated {
    Pass(Order),
    Adjusted(Order, String),
    Reject(RejectReason, String),
}

/// 手数取整、T+1 可卖检查、涨跌停检查——仅此三项（trait 文档即责任边界）。
/// 现金是否充足不属于本 trait 的职责：`validate` 拿不到账户现金，
/// 现金不足的缩量/拒绝逻辑由 qb-engine 在调用本 trait 之后单独处理
/// （见 qb-engine::run 内的注释与裁量说明）。
pub trait TradingRules {
    /// `prev_close` 为昨收，`today_bar` 为成交日（T+1）的 bar。
    fn validate(
        &self,
        order: &Order,
        position: Option<&Position>,
        prev_close: f64,
        today_bar: &Bar,
    ) -> Validated;

    /// 新建一手所需的最少股数（SPEC-M21-增量.md §2.1）。默认 0.0 = 无手数粒度约束
    /// （现行为，未覆写实现零回归）。`AShareRules` 覆写返回 `lot_size`（100.0）——
    /// 策略层（`RankBufferSelector` 的调用方）用这个值 + `Ctx::equity` + 当日价格算出
    /// "新建仓位是否至少能买够一手"，据此决定候选是否可负担，而不是"选中即视为已持仓"。
    /// 参照 `Strategy::attribution()` 先例（SPEC-M9-增量.md §2）：给已有 trait 追加
    /// 可选能力，不修改既有方法签名。
    fn min_tradable_shares(&self) -> f64 {
        0.0
    }
}

/// 浮点份额/金额比较的容差。账务全流程用 f64（PRD §11 悬而未决项 2 留给未来定点数评审），
/// 此处集中舍入/容差规则，避免误差散落各处。
pub const EPS: f64 = 1e-6;

pub fn approx_zero(x: f64) -> bool {
    x.abs() < EPS
}

/// 结构化配置校验错误（SPEC-M3-增量.md §3.5-B）：字段名 + 非法值 + 合法范围，三者齐全，
/// 供 CLI 层直接展示给用户，也供 Agent 生成配置时定位问题。放在 qb-core 是因为
/// qb-strategies（策略参数校验）与 qb-cli（引擎/成本/数据参数校验）都要用同一个类型，
/// 而 qb-strategies 不能反向依赖 qb-cli——qb-core 是两者共同的地基。
///
/// 校验路径全部返回本类型，不再 panic：SPEC-M1/M2 时期 `SmaCross::new` 里的
/// `assert!(fast < slow)` 是本次增量要清除的唯一一处 panic 路径（见 qb-strategies）。
///
/// SPEC-M5.5-打磨.md §4（错误信息巡检）：错误信息必须包含"出错的东西/期望的样子/
/// 下一步建议"三段，缺一不可。前两段（`field`/`value`/`expected`）本来就是结构化字段，
/// 这里在 `Display` 里统一追加第三段"下一步建议"——这是唯一一处改动就能同时升级
/// 全部结构化配置错误（策略参数、风控参数、因子参数……几十个校验点）的地方，比在每个
/// 校验函数里各自补一遍建议文字更不容易漏、也不会几处措辞不一致。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "字段 `{field}` 非法：{value}（合法范围：{expected}）。下一步：运行 `quantbrew schema` 查看完整字段说明，或参考 configs/TEMPLATE-注释版.toml 里的示例"
)]
pub struct ConfigError {
    pub field: String,
    pub value: String,
    pub expected: String,
}

impl ConfigError {
    /// 给字段名加上前缀（如把 qb-strategies 报的 `weight` 改写成 `benchmark.weight`），
    /// 让最终报给用户的错误信息能定位到具体是 `[strategy]` 还是 `[benchmark]` 块。
    pub fn prefixed(mut self, prefix: &str) -> Self {
        self.field = format!("{prefix}.{}", self.field);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC-M17-增量.md 实测踩到的真实 bug（`quantbrew trades` 的回合表用 `{:<10}`
    /// 对齐标的列，结果完全不对齐）：`Display` 必须转发格式化标志（宽度/对齐/填充），
    /// 不能自己另起一次默认格式化。
    #[test]
    fn symbol_display_honors_width_and_alignment_format_flags() {
        let s = Symbol::from("600519");
        assert_eq!(format!("{s:<10}|"), "600519    |");
        assert_eq!(format!("{s:>10}|"), "    600519|");
        // 裸 `{}`（不带宽度）逐字节不变——这个修复只在调用方显式要求对齐时才生效。
        assert_eq!(format!("{s}"), "600519");
    }

    #[test]
    fn symbol_serializes_as_plain_string() {
        let s = Symbol::from("510300");
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, "\"510300\"");
    }

    #[test]
    fn symbol_works_as_btreemap_json_key() {
        let mut m: BTreeMap<Symbol, i32> = BTreeMap::new();
        m.insert(Symbol::from("510300"), 1);
        m.insert(Symbol::from("000001"), 2);
        let json = serde_json::to_string(&m).unwrap();
        // BTreeMap 保证按 key 排序输出，"000001" < "510300"。
        assert_eq!(json, r#"{"000001":2,"510300":1}"#);
    }

    #[test]
    fn side_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&Side::Buy).unwrap(), "\"buy\"");
        assert_eq!(serde_json::to_string(&Side::Sell).unwrap(), "\"sell\"");
    }
}
