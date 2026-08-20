//! 信号叠加层责任链（SPEC-M24-增量.md §3，协调者修订；SPEC-M26-增量.md §3 新增第三环）：
//! M9 的 `RiskOverlay` 是第一个信号叠加层，M24 新增的止损/止盈插槽（`ExitOverlay`）是
//! 第二个——按"第二个实现出现时抽象转正"的纪律，这里把此前隐式的"策略产出信号 -> 风控
//! -> 转订单"调用顺序形式化为显式责任链。M26 新增的强制清算插槽
//! （`UniverseExitOverlay`）是第三个，`Engine::run` 在每个非预热交易日按固定顺序
//! `[UniverseExit, Risk, Exit]` 依次调用每个叠加层的 [`SignalOverlay::apply`]——宇宙退出
//! 强制清算是"红线"（跟前视禁令同级），必须排在风控/止盈止损这两个可选策略性质的
//! 环节之前：一个已退出标的的信号必须先被清零，再谈"要不要因为集中度/波动率/止损
//! 再调整"没有意义。
//!
//! 链序是显式数据（`Engine::run` 里现场构造的 `Vec<Box<dyn SignalOverlay>>`，push
//! 顺序即链序），不是运行时可配置项——SPEC §3 明确禁止链的运行时动态编排/插拔配置，
//! 当前固定三环，第四个 `SignalOverlay` 出现时再评估要不要开放编排。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{
    Bar, CorporateEvent, ExitEvent, Portfolio, RiskEvent, Signal, Symbol, UniverseExitEvent,
};

/// 责任链每一环共享的只读上下文：字段集合是 `RiskOverlay`（M9 既有需要）与
/// `ExitOverlay`（本里程碑新增需要）两者真实需要的并集，不为假设中的未来叠加层
/// 预留任何用不上的字段（CLAUDE.md 精神：签名以实现时的最小真实需求为准）。
/// `RiskOverlay` 不看 `corporate_events`；`ExitOverlay` 不看 `equity`——各自只取
/// 自己需要的那部分，这是正常的、无害的信号浪费（跟 `qb_core::Ctx` 里
/// `min_tradable_shares` 不是每个策略都用一样）。
pub(crate) struct OverlayCtx<'a> {
    pub date: NaiveDate,
    pub equity: f64,
    pub portfolio: &'a Portfolio,
    pub today_bars: &'a BTreeMap<Symbol, Bar>,
    /// 当日公司行为事件（SPEC-M24-增量.md §2）：`ExitOverlay` 用它判断"今天是不是
    /// 除权日"（现金分红跳空陷阱的护栏）以及"送转比例"（entry_price/highest_price
    /// 锚点跟 `qb-engine::run` 步骤 0 对 `Position.avg_cost` 完全同构的比例同步，
    /// 见 `exit.rs` 文档）。直接从 `MarketData::corporate_events_on` 取，不复用
    /// `run()` 步骤 0 里已经消费掉的本地变量，让这两处 diff 保持独立、互不影响。
    pub corporate_events: &'a [CorporateEvent],
}

/// 责任链里任一叠加层产出的干预记录——两种叠加层各自的记录类型不同
/// （`RiskEvent`/`ExitEvent`，语义不同的子系统不共用一个类型，见 `qb_core::ExitEvent`
/// 文档），这个枚举只是"这一天责任链上产生过一条什么记录"的搬运载体，`Engine::run`
/// 收集完之后按变体拆回 `EngineOutput::risk_events`/`EngineOutput::exit_events` 两个
/// 独立字段——`pub(crate)`：只在引擎内部搬运用，不是对外契约的一部分。
pub(crate) enum SignalOverlayEvent {
    Risk(RiskEvent),
    Exit(ExitEvent),
    /// SPEC-M26-增量.md §3：`UniverseExitOverlay` 产出的强制清算/拦截重入记录。
    UniverseExit(UniverseExitEvent),
}

/// 信号叠加层（SPEC-M24-增量.md §3）：策略产出信号之后、转换成订单之前，依次对
/// 信号做只读上下文相关的调整。`&mut self`：叠加层普遍带跨日状态（`RiskOverlay` 的
/// 波动率窗口/回撤冷静期计数、`ExitOverlay` 的持仓锚点/冷静期计数），必须在一次
/// 回测生命周期内保持同一个实例、按日期顺序依次调用。
pub(crate) trait SignalOverlay {
    fn apply(
        &mut self,
        ctx: &OverlayCtx<'_>,
        signals: Vec<Signal>,
    ) -> (Vec<Signal>, Vec<SignalOverlayEvent>);
}
