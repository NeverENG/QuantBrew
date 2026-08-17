# SPEC：QuantBrew M1 调度内核（实现契约）

本文件是实现 agent 的**唯一契约**。背景与设计动机见 `docs/PRD-量化内核.md`（尤其 §3 §4 §5）
和 `docs/P1-实验记录-barter.md`（Barter 的四个缺陷，本内核必须避免）。

## 0. 硬性约束

1. **同步事件循环**：撮合、账户更新与事件流在同一循环内同步完成，禁止 async/tokio。
   （P1 缺陷A 的教训：异步任务式撮合在虚拟时钟下丢成交。）
2. **确定性**：同输入逐位同输出。禁止 HashMap 迭代序影响结果（用 BTreeMap 或排序）、
   禁止系统时钟、禁止随机数。
3. **无前视**：策略在 T 日收盘后产生信号，订单最早在 T+1 日**开盘价**成交。
4. 费率一律用 **bps**（万分之一）为单位的整数/小数字段，字段名必须含 `_bps`。
5. Rust stable，2024 edition。依赖白名单：chrono, serde, serde_json, toml, csv,
   thiserror, anyhow, clap（derive）。不引入其他依赖。

## 1. Workspace 布局（仓库根）

```
Cargo.toml            # workspace，members = ["crates/*"]，与 vendor/ 互不相干
crates/
  qb-core/            # 类型与 trait，零外部依赖倾向（可用 chrono/serde/thiserror）
  qb-data/            # CSV 加载 + 质检 + 多品种按日期归并
  qb-engine/          # 事件循环、撮合、账户、市场规则
  qb-strategies/      # BuyAndHold、SmaCross
  qb-report/          # 绩效指标 + 终端表格 + JSON 输出
  qb-testkit/         # 合成数据 builder、黄金样例（dev-dependency 用）
  qb-cli/             # 二进制 `quantbrew`
configs/              # 示例 TOML
data/ashare/          # 真实数据（另一 agent 负责，格式见 §2）
```

依赖方向（违反即错误）：`qb-cli → {engine,strategies,report} → {data} → qb-core`；
testkit 只被 dev-dependencies 引用。

## 2. 数据契约（CSV，qb-data 负责读取与质检）

文件：`data/ashare/{symbol}_daily.csv`，UTF-8，表头：
```
date,open,high,low,close,volume,amount
2015-01-05,3.585,3.629,3.552,3.617,1204518300,4304964352.0
```
- date 升序、YYYY-MM-DD；价格为**前复权价**（复权已在数据侧完成，内核不再复权）。
- 质检（`quantbrew check` 与加载时执行）：date 严格递增；low ≤ open,close ≤ high；
  0 < volume；发现问题默认报错退出并输出行号，`--lenient` 降级为警告跳过该行。

## 3. qb-core：类型与 trait（签名即契约，实现 agent 不得改名）

```rust
pub struct Symbol(pub String);                       // Ord + Clone + Hash
pub struct Bar { pub date: NaiveDate, pub open: f64, pub high: f64,
                 pub low: f64, pub close: f64, pub volume: f64, pub amount: f64 }
pub enum Side { Buy, Sell }
pub struct Order { pub symbol: Symbol, pub side: Side, pub shares: f64,
                   pub signal_date: NaiveDate }
pub struct Fill  { pub symbol: Symbol, pub side: Side, pub shares: f64,
                   pub price: f64, pub fee: f64, pub date: NaiveDate }
pub struct Rejection { pub order: Order, pub reason: String, pub date: NaiveDate }
pub struct Position { pub shares: f64, pub avg_cost: f64,
                      pub sellable: f64 /* T+1: 今日可卖 */ }
pub struct Portfolio { pub cash: f64, pub positions: BTreeMap<Symbol, Position> }

/// 策略产出：目标仓位权重（declarative）。0.0=清仓，0.5=五成仓。
pub struct Signal { pub symbol: Symbol, pub target_weight: f64 }

/// 策略上下文：只读视图。策略拿不到未来数据（架构保证：引擎只喂到当前bar）。
pub struct Ctx<'a> {
    pub date: NaiveDate,
    pub bars: &'a BTreeMap<Symbol, Bar>,      // 当日各品种bar
    pub portfolio: &'a Portfolio,
    pub equity: f64,
}

pub trait Strategy {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal>;
    fn name(&self) -> &str;
}

pub trait CostModel {
    /// 返回该笔成交的费用（绝对额）
    fn fee(&self, side: Side, notional: f64) -> f64;
}

pub enum Validated { Pass(Order), Adjusted(Order, String), Reject(RejectReason, String) }
// M7.5 修订(2026-08-18)：拒单原因结构化为 RejectReason 枚举（7 变体），String 保留为
// 展示文本。理由：validate() 是拒因被区分的唯一位置，枚举必须诞生在此处；
// 下游统计一律走枚举，禁止字符串匹配（CLAUDE.md 零胶水禁令#1）。
pub trait TradingRules {
    /// 手数取整、T+1可卖检查、涨跌停检查（prev_close 为昨收，bar 为成交日bar）
    fn validate(&self, order: &Order, position: Option<&Position>,
                prev_close: f64, today_bar: &Bar) -> Validated;
}
```

## 4. qb-engine：调度语义（核心）

按日推进的同步循环：

```
for 每个交易日 d（来自数据归并后的日期轴）:
    1. 开盘撮合：处理昨日信号生成的挂单队列
       - 对每单：TradingRules::validate（昨收=d-1收盘，today_bar=d 的bar）
       - 通过/调整后 → 以 d 开盘价 ×(1±slippage_bps) 成交，CostModel 计费
       - 更新 Portfolio（Buy：扣现金加持仓，sellable 不变【T+1】；
         Sell：减持仓加现金）；产生 Fill 或 Rejection 记录
    2. 日终：所有持仓 sellable = shares（隔夜解锁）
    3. 收盘：构造 Ctx，调 Strategy::on_session_close 得 Vec<Signal>
       - Signal(target_weight) → 目标市值 = equity × weight → 目标股数
         （按 d 收盘价估算）→ 与当前持仓差额 → 生成 Order 入队，d+1 开盘处理
    4. 快照：equity = cash + Σ(shares × 当日收盘)，记录权益曲线点
```

- 涨跌停规则（AShareRules）：成交日开盘价相对昨收涨幅 ≥ +9.9% 时买单拒绝（涨停买不进），
  ≤ -9.9% 时卖单拒绝；ETF 同 10%。手数：买入向下取整到 100 股；卖出允许零股（清仓时）。
  现金不足 → Adjusted（按可用现金缩量）或 Reject（缩量后不足一手）。
- CryptoRules：全部 Pass（手数不取整）。规则实现选择由配置 `rules = "ashare" | "crypto"` 决定。
- AShareCost：佣金 `commission_bps`（默认 2.5，最低 `min_commission`=5 元）+
  卖出印花税 `stamp_bps`（默认 5，仅股票；ETF 配 0）。
- 滑点：`slippage_bps`（默认 0）买加卖减。

## 5. qb-strategies

- `BuyAndHold { weight: f64 }`：首个交易日 target_weight=weight，此后不再发信号。
- `SmaCross { fast: usize, slow: usize, weight: f64 }`：收盘价 SMA（增量实现，
  环形缓冲+滑动和），快>慢 → target_weight=weight；快≤慢 → 0.0。仅在状态翻转时发信号。

## 6. qb-report

指标（基于日频权益曲线）：总收益率、年化收益率（252 交易日）、年化波动、Sharpe
（rf=0）、最大回撤及起止日期、Calmar、交易次数、总费用、费用占初始资金比、胜率
（按平仓回合）。输出：
- 终端：对齐表格（策略 vs 基准 BuyAndHold 两列）
- `--out report.json`：全量结构化（含每日权益、每笔 Fill/Rejection）

## 7. qb-cli

```
quantbrew run <config.toml> [--out report.json]
quantbrew check <csv路径> [--lenient]
```

config.toml 示例（agent 需写出并放 configs/）：
```toml
[data]
files = { "510300" = "data/ashare/510300_daily.csv" }

[engine]
initial_cash = 1_000_000.0
rules = "ashare"
slippage_bps = 2.0

[cost]
commission_bps = 2.5
min_commission = 5.0
stamp_bps = 0.0        # ETF 无印花税

[strategy]
kind = "sma_cross"      # 或 "buy_and_hold"
fast = 20
slow = 60
weight = 0.95

[benchmark]
kind = "buy_and_hold"
weight = 1.0
```

## 8. 测试要求（不达标不算完成）

1. qb-data：质检用例（乱序日期、OHLC 矛盾各一例，必须报错并含行号）。
2. qb-engine 黄金测试：手工构造 5 根 bar 的合成数据 + 一个固定信号序列，
   **手算**出每日现金/持仓/权益/费用写进断言（注释附手算过程）。
   必须覆盖：T+1 开盘成交、涨停拒单、手数取整、卖出印花税。
3. SMA 数值测试：与朴素全量重算对照，1000 个随机游走点（固定种子的线性同余
   自实现，不引 rand）逐点一致。
4. 端到端：testkit 合成 300 根 bar 跑 SmaCross，两次运行报告 JSON 逐字节一致（确定性）。
5. `cargo test --workspace` 全绿；`cargo clippy --workspace` 无 error。

## 9. 明确不做（勿加）

Parquet、async、多线程、实盘、分钟线、参数扫描、Web。留 TODO 注释即可。
