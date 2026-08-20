//! qb-engine：事件循环、撮合、账户、市场规则（SPEC §4）。
//!
//! 引擎本身零业务智能：不知道具体市场/策略/数据源的名字，只做调度与插槽间搬运
//! （PRD §3 第 5 条"引擎即调度器"）。市场差异全部封装在注入的 `TradingRules`/
//! `CostModel` trait object 里。
//!
//! 同步事件循环，禁止 async（SPEC §0.1）；全程使用 BTreeMap/排序保证确定性（SPEC §0.2）。

pub mod cost;
pub mod exit;
pub mod overlay;
pub mod risk;
pub mod rules;
pub mod universe_exit;

pub use cost::{AShareCost, ImpactConfig};
pub use exit::{ExitConfig, ExitOverlay, ExitTrigger};
pub use risk::{ConcentrationConfig, DrawdownConfig, RiskConfig, RiskOverlay, VolTargetConfig};
pub use rules::{AShareRules, CryptoRules};
pub use universe_exit::UniverseExitOverlay;

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use overlay::{OverlayCtx, SignalOverlay, SignalOverlayEvent};
use qb_core::{
    Bar, CorporateEventRecord, CostModel, Ctx, EPS, ExitEvent, Fill, Order, Portfolio, Position,
    RebalanceAttribution, RebalanceWeightCheck, Rejection, RiskEvent, Side, Signal, Strategy,
    Symbol, TradingRules, UniverseExitEvent, Validated,
};
use qb_data::MarketData;

/// M25：年化转日化的交易日约定，跟 `qb_report` 里 Sharpe/年化收益等指标用的
/// 252 是同一个惯例常数（各自独立定义，两个 crate 之间没有依赖关系去共享同一个
/// 常量，但数值上刻意保持一致）。
const TRADING_DAYS_PER_YEAR: f64 = 252.0;

/// `Engine::run` 内部记账用：某一天的信号广播出的目标权重（`target_weight>0` 的那些
/// 条目），等到下一次循环迭代（T+1 开盘撮合完那批订单之后）才能算出对应的
/// `actual_weight_sum`，凑成一条 [`RebalanceWeightCheck`]（SPEC-M23-增量.md §4/§6）。
/// 不是 `pub`——纯粹是 `run()` 内部跨迭代传递状态的载体，不需要对外暴露。
struct PendingRebalanceTarget {
    date: NaiveDate,
    target_weight_sum: f64,
    symbols: BTreeSet<Symbol>,
}

/// 引擎的输出：权益曲线、逐笔成交、逐笔拒单、公司行为处理记录、风控干预记录、期末账户状态。
#[derive(Debug, Clone)]
pub struct EngineOutput {
    pub equity_curve: Vec<(NaiveDate, f64)>,
    /// 每日快照时刻的账户现金（SPEC-M5.5-打磨.md §2：账务守恒 property 测试要独立
    /// 核对"每日 cash >= 0"与"equity == cash + Σshares×close"，需要逐日 cash 快照，
    /// 不能只从期末 `final_portfolio.cash` 反推。纯粹是新增的可观测量，不参与任何
    /// 撮合/账务计算，不影响现有行为——`qb-cli` 目前不消费这个字段，`RunResult`/
    /// `report.json` 不受影响，零回归）。与 `equity_curve` 同一时刻、同序对齐。
    pub cash_curve: Vec<(NaiveDate, f64)>,
    /// 每日快照时刻持有的（份额 > 0 的）distinct 标的数（SPEC-M3-增量.md §3.4："平均
    /// 持仓标的数"要用到）。与 `equity_curve` 同一时刻、同一长度、同序对齐。
    pub holdings_curve: Vec<(NaiveDate, usize)>,
    pub fills: Vec<Fill>,
    pub rejections: Vec<Rejection>,
    pub corporate_events: Vec<CorporateEventRecord>,
    /// 风控叠加层的干预记录（SPEC-M5-增量.md §3）。不配 `[risk]` 时恒为空
    /// （`Engine::with_risk_config` 未被调用，`self.risk` 是 `None`，零回归）。
    pub risk_events: Vec<RiskEvent>,
    /// 止损/止盈插槽的干预记录（SPEC-M24-增量.md §3/§8）。不配 `[exit]` 时恒为空
    /// （`Engine::with_exit_config` 未被调用，`self.exit` 是 `None`，零回归）。
    pub exit_events: Vec<ExitEvent>,
    /// 强制清算插槽的干预记录（SPEC-M26-增量.md §3）。`self.data.exit_dates()` 为空
    /// （`files` 模式恒如此，`universe` 模式在真实退出确认归档接入前也恒如此）时
    /// `UniverseExitOverlay` 不会被装配，这个字段恒为空 `Vec`——零回归。
    pub universe_exit_events: Vec<UniverseExitEvent>,
    pub final_portfolio: Portfolio,
    /// 收盘后由最后一根 bar 的策略信号生成、但因为数据到这里截止而**从未被撮合**的
    /// 挂单（SPEC-M6-增量.md §2："明日计划订单"）。正常情况下每天循环都会在下一次
    /// 迭代的步骤 1 里把 `pending` 撮合掉；只有"数据恰好在这里截止"（`quantbrew paper
    /// step` 用 `slice_by_date_range` 把可见数据砍到 `as_of` 当天）时，最后一天新生成
    /// 的挂单才会以这个字段的形式被观测到。不配 `paper`（`quantbrew run`/`walkforward`）
    /// 时这个字段单纯被丢弃，不影响任何既有行为——纯粹的新增可观测量，零回归。
    pub pending_orders: Vec<Order>,
    /// SPEC-M9-增量.md §2：策略自己积累的因子归因记录（目前只有 `FactorCombo` 产出
    /// 非空数据，见 `qb_core::Strategy::attribution` 的文档）。跑完整段回测后只调用
    /// 一次 `strategy.attribution()`（不是每天都调，归因数据本来就是策略内部全程
    /// 累积的，这里只是取出来）。
    pub attribution: Vec<RebalanceAttribution>,
    /// SPEC-M23-增量.md §4/§6（协调者 2026-08-20 裁决）：每次再平衡的"目标权重合计 vs
    /// 实际成交后市值权重合计"对照量，见 [`RebalanceWeightCheck`] 的文档。对全部策略
    /// 统一生效（不区分 sizing_kind/策略种类）——引擎只看 `Signal.target_weight`。
    /// 最后一天新生成的、从未被撮合的信号（跟 `pending_orders` 同样的边界情形）不会
    /// 产出对应的记录，理由同 `pending_orders` 的文档：那批目标从未真正走到"实际成交
    /// 后"这一步，没有 `actual_weight_sum` 可算。
    pub rebalance_weight_checks: Vec<RebalanceWeightCheck>,
    /// M25（闲置现金收益建模）：全程累计的现金利息（元，绝对金额）。`cash_yield_annual_pct`
    /// 不配置（或配 0）时恒为 `0.0`——见 `Engine::with_cash_yield_annual_pct` 的文档，
    /// 这不是两条代码路径，是同一公式在利率为 0 时数学上恒零。
    pub total_cash_interest: f64,
}

pub struct Engine<'a> {
    data: &'a MarketData,
    rules: Box<dyn TradingRules>,
    cost_model: Box<dyn CostModel>,
    slippage_bps: f64,
    /// SPEC-M4-增量.md §5（"指标预热期"）：可选预热截止日。`None` = 现行为，全部既有
    /// 测试零回归。`Some(d)` 时，严格早于 `d` 的 bar 仍然正常喂给策略/算子（策略照常
    /// 被调用、内部状态照常更新），但当天产生的信号在**引擎层**被丢弃——不转换成订单、
    /// 不生成成交——而不是要求每个策略自己实现"忽略预热期"；这样任何策略都天然享受
    /// 预热，不需要策略层特判。权益/持仓曲线也只从 `d` 当天开始记录（`d` 当天必然是
    /// `initial_cash` + 空持仓，因为预热期从未真正交易过——这条不变量在
    /// `cash_yield_annual_pct<=0.0`（不启用 M25 计息，现状）时精确成立；启用计息后，
    /// `d` 不是预热日，计息在当天权益快照之前生效，所以第一条记录会是
    /// `initial_cash × (1+daily_rate)`，含 `d` 这一天的利息，不再是恰好等于
    /// `initial_cash`——见 `with_cash_yield_annual_pct` 文档与
    /// `cash_interest_does_not_accrue_during_warmup` 测试）。
    trade_start_date: Option<NaiveDate>,
    /// SPEC-M5-增量.md §3（风控叠加层）。`None` = 无叠加层，现行为，全部既有测试
    /// 零回归——见 `with_risk_config`。只存配置（`RiskConfig` 是 `Copy`），真正带
    /// 跨日状态的 `RiskOverlay` 在每次 `run()` 里现场构造一份局部变量，这样 `run`
    /// 不需要 `&mut self`，不影响既有调用点的可变性写法。
    risk: Option<RiskConfig>,
    /// SPEC-M24-增量.md §3/§8（止损/止盈退出插槽）。`None` = 无叠加层，现行为，全部
    /// 既有测试零回归——见 `with_exit_config`，跟 `risk` 字段同样的"只存配置、真正带
    /// 跨日状态的 `ExitOverlay` 在每次 `run()` 里现场构造一份局部变量"设计。
    exit: Option<ExitConfig>,
    /// M19（可选特性，触发原因：小票评估需要量化流动性风险）：冲击滑点配置。
    /// `Default`（`impact_k=0.0`）= 现状，恒不产生额外滑点——见 `ImpactConfig` 的
    /// 文档，这不是"有/无冲击滑点"两条分支，是同一公式在 `impact_k=0` 时数学上
    /// 恒零，`execute_order` 永远走同一行代码。
    impact: ImpactConfig,
    /// M25（闲置现金收益建模，用户裁决"可以优化"）：现金年化计息率（百分比，如 1.5
    /// 表示 1.5%）。跟 `impact`/`ImpactConfig` 同一种设计——无状态标量、`0.0` 时数学上
    /// 恒不产生利息，不是"有/无计息"两条分支，`run()` 里永远走同一行代码
    /// （`with_cash_yield_annual_pct` 的文档有完整语义说明）。
    cash_yield_annual_pct: f64,
}

impl<'a> Engine<'a> {
    pub fn new(
        data: &'a MarketData,
        rules: Box<dyn TradingRules>,
        cost_model: Box<dyn CostModel>,
        slippage_bps: f64,
    ) -> Self {
        Engine {
            data,
            rules,
            cost_model,
            slippage_bps,
            trade_start_date: None,
            risk: None,
            exit: None,
            impact: ImpactConfig::default(),
            cash_yield_annual_pct: 0.0,
        }
    }

    /// 设置预热截止日（SPEC-M4-增量.md §5）。建造者式方法，不改 `new` 的签名，保证
    /// 不调用这个方法的既有调用点（`quantbrew run`、M1~M3 的全部测试）行为不变。
    pub fn with_trade_start_date(mut self, date: NaiveDate) -> Self {
        self.trade_start_date = Some(date);
        self
    }

    /// 装配风控叠加层（SPEC-M5-增量.md §3）。建造者式方法，不改 `new` 的签名——不调用
    /// 这个方法的既有调用点行为完全不变（`self.risk` 恒为 `None`）。传入一个三项皆
    /// `None` 的 `RiskConfig`（`RiskConfig::is_empty()`）等价于不调用本方法：`run()`
    /// 里不会构造 `RiskOverlay` 实例，直接走跳过整段风控逻辑的分支，不是"构造了一个
    /// 恒等变换的 overlay 再跑一遍"——两者最终数值相同，但前者不产生任何多余开销/状态。
    pub fn with_risk_config(mut self, cfg: RiskConfig) -> Self {
        self.risk = if cfg.is_empty() { None } else { Some(cfg) };
        self
    }

    /// 装配止损/止盈退出插槽（SPEC-M24-增量.md §3/§8）。建造者式方法，跟
    /// `with_risk_config` 同样的门控：三类规则皆未配置的 `ExitConfig` 等价于不调用
    /// 本方法，`run()` 不会构造 `ExitOverlay` 实例，责任链里少一环，不是"构造了一个
    /// 恒等变换的 overlay 再跑一遍"。
    pub fn with_exit_config(mut self, cfg: ExitConfig) -> Self {
        self.exit = if cfg.is_empty() { None } else { Some(cfg) };
        self
    }

    /// 装配冲击滑点配置（M19）。建造者式方法，不改 `new` 的签名——不调用这个方法的
    /// 既有调用点 `self.impact` 恒为 `ImpactConfig::default()`（`impact_k=0.0`），
    /// `execute_order` 算出的 `impact_bps` 恒为 0，行为逐字节不变。
    pub fn with_impact_config(mut self, cfg: ImpactConfig) -> Self {
        self.impact = cfg;
        self
    }

    /// 装配闲置现金年化计息率（M25）。建造者式方法，跟 `with_impact_config` 同样的
    /// "无条件调用、数值上自然退化为无操作"设计：不调用这个方法的既有调用点
    /// `self.cash_yield_annual_pct` 恒为 `0.0`，`run()` 里算出的每日利息恒为 `0.0`，
    /// 行为逐字节不变。
    ///
    /// 语义（对齐 `qb-cli::config::EngineConfig::cash_yield_annual_pct` 的配置层文档）：
    /// `pct` 是年化百分比（如 `1.5` 表示年化 1.5%），每个交易日日终按
    /// `daily = cash × (pct/100) / 252`（252 交易日年化约定）计息，只对正现金计息，
    /// 利息累加进 `Portfolio.cash`。计息发生在撮合（步骤 1）与公司行动（步骤 0）
    /// 之后、当日权益计算（步骤 3）之前，保证当日 `equity_curve`/`cash_curve` 都已
    /// 包含这笔利息；预热期（`is_warmup`）内不计息——预热期的账户状态契约是"恒为
    /// `initial_cash`+空持仓"（见 `trade_start_date` 字段文档），计息会打破这条契约。
    pub fn with_cash_yield_annual_pct(mut self, pct: f64) -> Self {
        self.cash_yield_annual_pct = pct;
        self
    }

    /// 按日推进的同步循环（SPEC §4，SPEC-M2-增量.md v2 §3 新增第 0 步，
    /// SPEC-M4-增量.md §5 新增预热期语义）：
    /// 0. 开盘撮合之前处理当日公司行为事件（按开盘前持仓：现金分红入账 + 送转调整股数）；
    /// 1. 开盘撮合昨日挂单；2. 日终隔夜解锁；3. 收盘问策略要信号——若当日仍在预热期
    ///    （`date < trade_start_date`），信号在这里被丢弃，不生成 d+1 的挂单；
    /// 4. 快照权益曲线——预热期内的天不快照，曲线从 `trade_start_date` 当天开始。
    pub fn run(&self, strategy: &mut dyn Strategy, initial_cash: f64) -> EngineOutput {
        let mut portfolio = Portfolio::new(initial_cash);
        let mut pending: Vec<Order> = Vec::new();
        let mut fills = Vec::new();
        let mut rejections = Vec::new();
        let mut corporate_events = Vec::new();
        let mut risk_events = Vec::new();
        let mut exit_events = Vec::new();
        let mut universe_exit_events = Vec::new();
        // SPEC-M24-增量.md §3 + SPEC-M26-增量.md §3：责任链，链序固定为
        // [UniverseExitOverlay, RiskOverlay, ExitOverlay]（push 顺序即链序，是显式数据，
        // 不是运行时可配置项）。`Engine::run(&self, ...)` 不能把叠加层存在 `self` 上
        // （那需要 `&mut self`，会破坏全部既有调用点的可变性写法），所以链在每次
        // `run()` 调用里现场构造一份局部状态——状态跟着这次回测的生命周期走，链序跟着
        // 装配时的 push 顺序走，两者都不依赖运行时编排配置。
        //
        // `UniverseExitOverlay` 直接从 `self.data.exit_dates()` 构造、不经过任何
        // `with_*` 建造者方法/`Role` 门控（跟 `risk`/`exit` 两个可选策略性质的叠加层不
        // 同）：宇宙退出强制清算是"强制清算红线"，不是可以按角色（策略/基准）选择性
        // 关闭的风控策略——见 `qb_engine::universe_exit` 模块文档。`exit_dates()` 为空
        // （`files` 模式恒如此）时不构造这一环，零回归。
        let mut chain: Vec<Box<dyn SignalOverlay>> = Vec::new();
        if !self.data.exit_dates().is_empty() {
            chain.push(Box::new(UniverseExitOverlay::new(
                self.data.exit_dates().clone(),
            )));
        }
        if let Some(cfg) = self.risk {
            chain.push(Box::new(RiskOverlay::new(cfg)));
        }
        if let Some(cfg) = self.exit {
            chain.push(Box::new(ExitOverlay::new(cfg)));
        }
        let mut equity_curve = Vec::new();
        let mut cash_curve = Vec::new();
        let mut holdings_curve = Vec::new();
        let mut rebalance_weight_checks = Vec::new();
        let mut pending_weight_target: Option<PendingRebalanceTarget> = None;
        let mut total_cash_interest = 0.0;

        for &date in self.data.dates() {
            let is_warmup = self.trade_start_date.is_some_and(|tsd| date < tsd);
            let today_bars = self.data.bars_on(date);

            // --- 0. 公司行为：在开盘撮合之前，按"今日开盘前持仓"（即昨日收盘时的持仓，
            //     此刻还没有被本日任何挂单改动过）处理现金分红 + 送转（SPEC-M2 §3）。
            //     按品种排序处理，保证确定性；顺序对结果没有影响（互不干扰的现金加法/
            //     股数缩放），排序只是为了让报告里的 corporate_events 列表顺序也是确定的。
            let mut today_events = self.data.corporate_events_on(date).to_vec();
            today_events.sort_by(|a, b| a.symbol.cmp(&b.symbol));
            for ev in today_events {
                let Some(pos) = portfolio.positions.get_mut(&ev.symbol) else {
                    continue; // 没有持仓，现金分红为 0、送转也无股数可调；不产生记录。
                };
                let shares_before = pos.shares;
                if shares_before <= EPS {
                    continue;
                }
                let cash = shares_before * ev.cash_per_share;
                portfolio.cash += cash;

                let pos = portfolio
                    .positions
                    .get_mut(&ev.symbol)
                    .expect("持仓刚刚检查过存在");
                // 送转：股数按 share_ratio 放大，均价按同比例缩小（成本基础不变：
                // shares_before*avg_cost_before == shares_after*avg_cost_after），
                // sellable 同比例缩放——已经"昨日及以前买入、今日可卖"的份额，
                // 送转前后代表的仍是同一笔已持有权益，缩放后依旧全额可卖。
                let shares_after = shares_before * ev.share_ratio;
                pos.avg_cost /= ev.share_ratio;
                pos.shares = shares_after;
                pos.sellable *= ev.share_ratio;

                corporate_events.push(CorporateEventRecord {
                    symbol: ev.symbol,
                    date,
                    shares_before,
                    cash_per_share: ev.cash_per_share,
                    cash,
                    share_ratio: ev.share_ratio,
                    shares_after,
                });
            }

            // --- 1. 开盘撮合：处理昨日信号生成的挂单队列（按品种排序，保证确定性） ---
            let mut orders = std::mem::take(&mut pending);
            orders.sort_by(|a, b| a.symbol.cmp(&b.symbol));
            for order in orders {
                self.process_order(
                    order,
                    date,
                    &today_bars,
                    &mut portfolio,
                    &mut fills,
                    &mut rejections,
                );
            }

            // --- 2. 日终：所有持仓 sellable = shares（隔夜解锁） ---
            for pos in portfolio.positions.values_mut() {
                pos.sellable = pos.shares;
            }

            // --- 2.5 现金计息（M25，闲置现金收益建模）：必须在撮合（步骤 1）之后、
            //     权益计算（步骤 3）之前，保证当日 equity/cash_curve 已经含这笔利息
            //     （`with_cash_yield_annual_pct` 文档的契约）。预热期不计息——预热期
            //     账户状态恒为 `initial_cash`+空持仓这条契约（见 `trade_start_date`
            //     字段文档）不能被计息打破。只对正现金计息（负现金理论上不该发生，
            //     账务守恒 property 测试断言逐日 cash>=0，这里仍防御性地不产生负利息）。
            //     `cash_yield_annual_pct<=0.0` 时恒不计息，是同一公式的数学退化，不是
            //     单独的分支判断被跳过。
            if !is_warmup && self.cash_yield_annual_pct > 0.0 && portfolio.cash > 0.0 {
                let daily_rate = self.cash_yield_annual_pct / 100.0 / TRADING_DAYS_PER_YEAR;
                let interest = portfolio.cash * daily_rate;
                portfolio.cash += interest;
                total_cash_interest += interest;
            }

            // --- 3. 收盘：构造 Ctx，问策略要信号——策略/算子无论是否在预热期都正常调用
            //     （SPEC-M4 §5 第 1 条："之前的 bar 正常喂策略/算子"），只是预热期内
            //     产出的信号在这里被丢弃，不转换成订单——丢在引擎层，策略本身不需要
            //     知道"预热"这回事。
            let equity = compute_equity(&portfolio, &today_bars, self.data, date);

            // --- 3.0 SPEC-M23-增量.md §4/§6：先把"上一次再平衡"的目标兑现情况结算掉
            //     ——`pending_weight_target` 记的是上一个迭代（T-1 那天）广播出的目标
            //     权重合计，今天步骤 1 已经把它对应的挂单撮合完了，此刻的 `portfolio`/
            //     `equity` 正是"实际成交后"的账户状态，可以算 `actual_weight_sum` 了。
            //     必须在下面覆盖 `pending_weight_target`（今天自己的新目标）之前结算，
            //     否则会把上一轮的目标弄丢。
            if let Some(target) = pending_weight_target.take() {
                let actual_market_value: f64 = target
                    .symbols
                    .iter()
                    .filter_map(|s| portfolio.positions.get(s).map(|pos| (s, pos)))
                    .map(|(s, pos)| {
                        let price = today_bars.get(s).map(|b| b.close).unwrap_or(pos.avg_cost);
                        pos.shares * price
                    })
                    .sum();
                // `equity<=0` 在正常回测里不该发生（初始资金>0，账务守恒 property 测试
                // 断言逐日 cash>=0），这里仍防御性地不产生 Inf/NaN——跟本仓库"宁可退化
                // 也不产生非法浮点值"的一贯哲学一致（如 `factors::z_scores` 对零方差
                // 截面的处理）。
                let actual_weight_sum = if equity > 0.0 {
                    actual_market_value / equity
                } else {
                    0.0
                };
                rebalance_weight_checks.push(RebalanceWeightCheck {
                    date: target.date,
                    target_weight_sum: target.target_weight_sum,
                    actual_weight_sum,
                });
            }

            let ctx = Ctx {
                date,
                bars: &today_bars,
                portfolio: &portfolio,
                equity,
                min_tradable_shares: self.rules.min_tradable_shares(),
            };
            let signals = strategy.on_session_close(&ctx);
            if !is_warmup {
                // SPEC-M24-增量.md §3：责任链依次调用（链序 = `chain` 的构造顺序，
                // 见上面的装配代码），每一环拿到上一环调整后的信号。不配 `[risk]`/
                // `[exit]` 时 `chain` 是空 `Vec`，这个循环零次迭代，`signals` 原样
                // 传给 `signals_to_orders`——零回归。
                let today_corporate_events = self.data.corporate_events_on(date);
                let overlay_ctx = OverlayCtx {
                    date,
                    equity,
                    portfolio: &portfolio,
                    today_bars: &today_bars,
                    corporate_events: today_corporate_events,
                };
                let mut signals = signals;
                for overlay in chain.iter_mut() {
                    let (adjusted, events) = overlay.apply(&overlay_ctx, signals);
                    signals = adjusted;
                    for event in events {
                        match event {
                            SignalOverlayEvent::Risk(e) => risk_events.push(e),
                            SignalOverlayEvent::Exit(e) => exit_events.push(e),
                            SignalOverlayEvent::UniverseExit(e) => universe_exit_events.push(e),
                        }
                    }
                }

                // SPEC-M23-增量.md §4/§6：记下这批（风控调整后、真正会变成订单的）信号
                // 里 `target_weight>0` 的部分，供下一次迭代结算 `actual_weight_sum`（见
                // 上面 3.0 步）。`target_weight_sum<=0`（没有任何正权重信号——比如非
                // 再平衡日的空信号，或全清仓）时不产生记录，跟 `pending` 队列同样的
                // "今天没有新目标就不覆盖/清空"语义：`pending_weight_target` 直接设回
                // `None`，不会有下一轮的"上一次目标"可结算。
                let target_weight_sum: f64 = signals
                    .iter()
                    .filter(|s| s.target_weight > EPS)
                    .map(|s| s.target_weight)
                    .sum();
                pending_weight_target = if target_weight_sum > EPS {
                    Some(PendingRebalanceTarget {
                        date,
                        target_weight_sum,
                        symbols: signals
                            .iter()
                            .filter(|s| s.target_weight > EPS)
                            .map(|s| s.symbol.clone())
                            .collect(),
                    })
                } else {
                    None
                };

                let mut new_orders =
                    signals_to_orders(&signals, &portfolio, &today_bars, equity, date);
                new_orders.sort_by(|a, b| a.symbol.cmp(&b.symbol));
                pending = new_orders;
            }
            // is_warmup 时刻意不碰 `pending`：预热期从未进过这个分支，pending 全程为空，
            // 不需要显式清空。

            // --- 4. 快照：预热期内不记录，曲线从 trade_start_date 当天开始
            //     （SPEC-M4 §5 第 1 条："权益曲线自 trade_start_date 起以初始资金开始
            //     记录"——第一条记录必然是 initial_cash + 空持仓，因为预热期从未真正
            //     交易过，这里不需要特殊赋值，自然成立；这条不变量在不启用 M25 计息
            //     `cash_yield_annual_pct<=0.0` 时精确成立——启用计息后 trade_start_date
            //     当天已经不是预热日，上面步骤 2.5 的计息在这条快照之前生效，第一条
            //     记录会含当天一天的利息，见 `trade_start_date` 字段文档的补充说明）。
            if !is_warmup {
                equity_curve.push((date, equity));
                cash_curve.push((date, portfolio.cash));
                // positions 只保留 shares>0 的持仓（M1 起就有的不变量：卖光即从 map 移除，
                // 见 process_order 的 Sell 分支），所以这里直接数 map 长度即可，不需要再
                // 过滤一遍。
                holdings_curve.push((date, portfolio.positions.len()));
            }
        }

        EngineOutput {
            equity_curve,
            cash_curve,
            holdings_curve,
            fills,
            rejections,
            corporate_events,
            risk_events,
            exit_events,
            universe_exit_events,
            final_portfolio: portfolio,
            pending_orders: pending,
            attribution: strategy.attribution(),
            rebalance_weight_checks,
            total_cash_interest,
        }
    }

    fn process_order(
        &self,
        order: Order,
        date: NaiveDate,
        today_bars: &BTreeMap<qb_core::Symbol, Bar>,
        portfolio: &mut Portfolio,
        fills: &mut Vec<Fill>,
        rejections: &mut Vec<Rejection>,
    ) {
        // SPEC-M3-增量.md §3.2：某标的当日无 bar（停牌/未上市/已退市等）——挂单显式
        // 拒单，不做跨日续期（策略下一轮再平衡会重新评估、重新发信号，不需要引擎记住
        // "这单还欠着"）。这一条对买单和卖单一视同仁：持有停牌标的时想卖出也会在这里
        // 被拒，这正是"停牌股票不可卖出"的真实语义，不需要额外分支去特判卖单。
        let Some(today_bar) = today_bars.get(&order.symbol) else {
            rejections.push(Rejection {
                reason: format!("{} 当日无行情（停牌/无数据），无法撮合", order.symbol),
                reason_kind: qb_core::RejectReason::Halt,
                order,
                date,
            });
            return;
        };
        let prev_close = self
            .data
            .prev_close(&order.symbol, date)
            .unwrap_or(today_bar.open);
        let position = portfolio.positions.get(&order.symbol).copied();

        let validated = self
            .rules
            .validate(&order, position.as_ref(), prev_close, today_bar);
        let candidate = match validated {
            Validated::Reject(reason_kind, reason) => {
                rejections.push(Rejection {
                    order,
                    reason,
                    reason_kind,
                    date,
                });
                return;
            }
            Validated::Pass(o) => o,
            Validated::Adjusted(o, _reason) => o,
            // `_reason` 是给人看的调整说明，Fill 结构没有承载调整原因的字段（签名即契约，
            // 不能给 qb-core::Fill 加字段），这里不做持久化，只影响后续按 `o.shares` 成交。
        };

        // M19 冲击滑点：用 `candidate.shares`（校验/取整后，但**缩量前**）× 当天开盘价
        // 估算"订单金额"，不是用叠加滑点之后的成交价——两个理由：① 避免自指循环
        // （价格如果由自己决定的股数×自己算出来的价格构成，数学上不必要地绕一圈）；
        // ② `shrink_buy` 下面几行会在 `[0, candidate.shares]` 上对"现金不足要不要缩量"
        // 做二分搜索，这个搜索的正确性依赖"price 在搜索过程中是常数"——如果 price
        // 本身随搜索中途的候选股数变化，二分假设的单调性不再成立。用"意图中的委托
        // 规模"（缩量前）算冲击，是保守的（缩量之后实际吃掉的流动性更少，用更大的
        // 意图规模算出的冲击只会更高，不会低估），且price在整个撮合过程中保持不变。
        let order_notional_estimate = candidate.shares * today_bar.open;
        let impact_bps = self
            .impact
            .impact_bps(order_notional_estimate, today_bar.amount);
        let price = fill_price(
            today_bar.open,
            candidate.side,
            self.slippage_bps + impact_bps,
        );

        match candidate.side {
            Side::Buy => {
                let mut shares = candidate.shares;
                let mut fee = self.cost_model.fee(Side::Buy, shares * price);
                if shares * price + fee > portfolio.cash + EPS {
                    match self.shrink_buy(
                        &candidate,
                        position.as_ref(),
                        prev_close,
                        today_bar,
                        price,
                        portfolio.cash,
                    ) {
                        Some((s, f)) => {
                            shares = s;
                            fee = f;
                        }
                        None => {
                            rejections.push(Rejection {
                                order: candidate,
                                reason: "现金不足：按可用现金缩量后不足一手，拒单".to_string(),
                                reason_kind: qb_core::RejectReason::InsufficientCash,
                                date,
                            });
                            return;
                        }
                    }
                }
                let notional = shares * price;
                portfolio.cash -= notional + fee;
                let pos = portfolio
                    .positions
                    .entry(candidate.symbol.clone())
                    .or_insert(Position {
                        shares: 0.0,
                        avg_cost: 0.0,
                        sellable: 0.0,
                    });
                let new_shares = pos.shares + shares;
                pos.avg_cost = if new_shares > EPS {
                    (pos.avg_cost * pos.shares + price * shares) / new_shares
                } else {
                    0.0
                };
                pos.shares = new_shares;
                // sellable 不变：T+1，今日买入的份额今日不可卖（隔夜才在步骤 2 解锁）。
                fills.push(Fill {
                    symbol: candidate.symbol,
                    side: Side::Buy,
                    shares,
                    price,
                    fee,
                    date,
                });
            }
            Side::Sell => {
                let shares = candidate.shares;
                let notional = shares * price;
                let fee = self.cost_model.fee(Side::Sell, notional);
                portfolio.cash += notional - fee;
                if let Some(pos) = portfolio.positions.get_mut(&candidate.symbol) {
                    pos.shares -= shares;
                    pos.sellable = (pos.sellable - shares).max(0.0);
                }
                if let Some(pos) = portfolio.positions.get(&candidate.symbol)
                    && pos.shares <= EPS
                {
                    portfolio.positions.remove(&candidate.symbol);
                }
                fills.push(Fill {
                    symbol: candidate.symbol,
                    side: Side::Sell,
                    shares,
                    price,
                    fee,
                    date,
                });
            }
        }
    }

    /// 现金不足时的缩量：在 `[0, order.shares]` 上对候选股数做二分搜索，每个候选值都
    /// 重新交给 `TradingRules::validate` 做手数取整（因此本函数不需要知道具体市场的
    /// 手数常量），只负责找到"取整后仍不超过可用现金"的最大候选。O(log n) 而非逐手
    /// 递减，避免真实价位下上万次迭代（裁量决定，见项目说明第 2 条）。
    fn shrink_buy(
        &self,
        order: &Order,
        position: Option<&Position>,
        prev_close: f64,
        today_bar: &Bar,
        price: f64,
        cash: f64,
    ) -> Option<(f64, f64)> {
        let affordable = |shares: f64| -> (f64, f64) {
            let probe = Order {
                shares,
                ..order.clone()
            };
            let v = self.rules.validate(&probe, position, prev_close, today_bar);
            let rounded_shares = match v {
                Validated::Pass(o) | Validated::Adjusted(o, _) => o.shares,
                Validated::Reject(_, _) => 0.0,
            };
            let fee = self.cost_model.fee(Side::Buy, rounded_shares * price);
            (rounded_shares, fee)
        };

        let mut lo = 0.0_f64;
        let mut hi = order.shares;
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            let (rounded_shares, fee) = affordable(mid);
            let cost = rounded_shares * price + fee;
            if cost <= cash + EPS {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let (final_shares, final_fee) = affordable(lo);
        if final_shares > EPS && final_shares * price + final_fee <= cash + EPS {
            Some((final_shares, final_fee))
        } else {
            None
        }
    }
}

fn fill_price(open: f64, side: Side, slippage_bps: f64) -> f64 {
    let s = slippage_bps / 10_000.0;
    match side {
        Side::Buy => open * (1.0 + s),
        Side::Sell => open * (1.0 - s),
    }
}

/// equity = cash + Σ(shares × 当日**原始**收盘价)（SPEC-M2 §3：分红已经在步骤 0 显式
/// 计入 cash，不需要也不应该再用复权价"隐含"分红——公式形式与 M1 完全一样，只是
/// Bar.close 的语义从"前复权价"变成了"原始价"）。若某持仓当日无 bar（数据缺口），
/// 退化用该品种最近一次已知收盘价填充，避免权益出现无意义跳变（裁量决定，见项目
/// 说明第 6 条；M1/M2 的真实与合成测试数据都无缺口，不会触发这个分支）。
fn compute_equity(
    portfolio: &Portfolio,
    today_bars: &BTreeMap<qb_core::Symbol, Bar>,
    data: &MarketData,
    date: NaiveDate,
) -> f64 {
    let mut equity = portfolio.cash;
    for (symbol, pos) in &portfolio.positions {
        let price = today_bars
            .get(symbol)
            .map(|b| b.close)
            .or_else(|| {
                data.last_known_bar_on_or_before(symbol, date)
                    .map(|b| b.close)
            })
            .unwrap_or(pos.avg_cost);
        equity += pos.shares * price;
    }
    equity
}

/// 把策略信号（目标仓位权重）换算成 d+1 待撮合的订单。
/// 目标市值 = equity × weight，目标股数按 d 收盘价估算，与当前持仓的差额即为订单数量。
fn signals_to_orders(
    signals: &[Signal],
    portfolio: &Portfolio,
    today_bars: &BTreeMap<qb_core::Symbol, Bar>,
    equity: f64,
    date: NaiveDate,
) -> Vec<Order> {
    let mut orders = Vec::new();
    for sig in signals {
        let Some(bar) = today_bars.get(&sig.symbol) else {
            eprintln!(
                "warning: 策略在 {date} 对 {} 发出信号，但当日无行情，已忽略该信号",
                sig.symbol
            );
            continue;
        };
        if bar.close <= 0.0 {
            continue;
        }
        let target_notional = equity * sig.target_weight;
        let target_shares = target_notional / bar.close;
        let current_shares = portfolio
            .positions
            .get(&sig.symbol)
            .map(|p| p.shares)
            .unwrap_or(0.0);
        let diff = target_shares - current_shares;
        if diff.abs() < EPS {
            continue;
        }
        let side = if diff > 0.0 { Side::Buy } else { Side::Sell };
        orders.push(Order {
            symbol: sig.symbol.clone(),
            side,
            shares: diff.abs(),
            signal_date: date,
        });
    }
    orders
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_market_data() -> MarketData {
        MarketData::from_series(BTreeMap::new())
    }

    /// `RiskConfig::is_empty()` 真的被 `with_risk_config` 用来跳过构造 `RiskOverlay`
    /// （见该方法的文档注释）：传入一个三项皆 `None` 的配置，`self.risk` 应该保持
    /// `None`，跟完全不调用这个方法一样，不是"存了一份空配置"。
    #[test]
    fn with_risk_config_empty_leaves_risk_field_none() {
        let data = empty_market_data();
        let rules = Box::new(AShareRules::default());
        let cost = Box::new(AShareCost::default());
        let engine = Engine::new(&data, rules, cost, 0.0).with_risk_config(RiskConfig::default());
        assert!(
            engine.risk.is_none(),
            "空 RiskConfig 应该让 self.risk 保持 None，而不是 Some(空配置)"
        );
    }

    #[test]
    fn with_risk_config_non_empty_sets_risk_field() {
        let data = empty_market_data();
        let rules = Box::new(AShareRules::default());
        let cost = Box::new(AShareCost::default());
        let cfg = RiskConfig {
            concentration: Some(ConcentrationConfig {
                max_position_weight: 0.4,
            }),
            ..Default::default()
        };
        let engine = Engine::new(&data, rules, cost, 0.0).with_risk_config(cfg);
        assert!(engine.risk.is_some());
    }
}
