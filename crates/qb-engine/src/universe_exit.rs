//! 强制清算插槽（`UniverseExitOverlay`，SPEC-M26-增量.md §3）：责任链
//! （`crate::overlay`）里链序最前的一环——先于 `RiskOverlay`/`ExitOverlay`，因为这是
//! "强制清算红线"（跟前视禁令同级），不是可选的风控/止盈止损策略，不应该受
//! `[risk]`/`[exit]` 的 `apply_to_benchmark` 之类的角色门控影响。`Engine::run` 直接从
//! `self.data.exit_dates()`（qb-data 装配层携带的显式退出记录）构造这一环，不经过任何
//! `Role`/建造者式 `with_*` 门控——见 `crate::lib` 里的装配代码。
//!
//! ## 触发来源（红线）
//! 触发信号只能来自显式宇宙退出记录（`exit_dates: &BTreeMap<Symbol, NaiveDate>`），
//! **禁止**任何"连续 N 天无 bar 即判退市"式的隐式推断——000858 有过 96 天真实停牌
//! 后复牌的真实案例，这条禁令是本插槽存在的前提，不是可选项。本模块不读
//! `ctx.today_bars` 之外的任何"缺席"信息来判断退出，只读 `exit_dates` 这一张表。
//!
//! ## 机制：同构 `ExitOverlay`，走既有 T+1 管线
//! 触发日（`exit_date <= ctx.date`）起，对仍持有该标的的头寸每日合成
//! `target_weight=0` 覆盖信号，走跟常规再平衡完全相同的
//! `signals_to_orders -> process_order` 管线——T+1 开盘撮合，成交价用该次撮合当天的
//! 开盘价（`fill_price`），不是专门计算的"最后已知价"：如果撮合当天恰好是标的仍有
//! 行情的最后几天之一（合成验收数据的现实情形），这天的开盘价自然就约等于
//! "最后已知价"，不需要引擎另开一条特殊结算通道去达成这个等式（SPEC §3 用"自然由
//! 撮合层实现"这个措辞描述的正是这件事）。已知局限：如果一个标的在退出确认之前已经
//! 连续多日无 bar、退出确认之后也再没有任何 bar，这个覆盖信号会像 M26 之前的现状
//! 一样永远无法转换成真实成交（`signals_to_orders` 遇到当日无 bar 直接跳过、根本不
//! 生成订单）——这是 SPEC 接受的既有退化情形（见 SPEC §3 与本里程碑的设计讨论），
//! 不是本插槽要修的 bug；本插槽修的是"退出之后禁止再被建仓"与"退出当天/退出后仍有
//! 行情时能被正常清算掉"这两件事。
//!
//! ## 永久冷静期：无状态即永久
//! 跟 `ExitOverlay::exit_cooldown_days` 需要一个倒计时状态不同，宇宙退出的冷静期是
//! "永久"——`exit_date <= ctx.date` 这个判断本身随着 `ctx.date` 单调推进后恒真，不需要
//! 任何跨日状态去记"还剩几天"。`UniverseExitOverlay` 因此是无状态的（`exit_dates`
//! 本身在一次回测生命周期内不变），`&mut self` 只是满足 `SignalOverlay` trait 签名。
//!
//! ## 事件分两种记（CLAUDE.md 禁令 1：不能用 detail 字符串事后区分）
//! - `ForcedLiquidation`：标的当前仍持有，覆盖为 0 是在真正推动清仓（有限窗口——
//!   最多到订单实际成交那天为止，或如上文局限所述可能永远悬而不决）。
//! - `ReEntryBlocked`：标的当前不持有，覆盖为 0 是在拦截一次重新买入尝试（永久冷静期
//!   下，`buy_and_hold`/`equal_weight_hold` 这类对 `ctx.bars` 里每个标的每天都发信号
//!   的策略会天天触发这一种）。
//!
//! 两种量级完全不同，混在一个变体里会让"这次回测到底强制清算了几次"在后一种场景下
//! 被完全淹没，故各自独立计数。
//!
//! ## 链序安全性
//! 本插槽必须在 `RiskOverlay`/`ExitOverlay` 之前运行：后两者都只会把权重"往下"调
//! （`RiskOverlay` 的集中度钳制/波动率缩放只缩小已有的正权重，回撤熔断合成的是
//! `target_weight=0`；`ExitOverlay` 也只合成 `target_weight=0`），没有任何路径会把
//! 一个已经被本插槽覆盖为 0 的信号重新拉回正值——放在链首不会被后续环节"复活"。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{EPS, Signal, Symbol, UniverseExitEvent, UniverseExitEventKind};

use crate::overlay::{OverlayCtx, SignalOverlay, SignalOverlayEvent};

/// `UniverseExitOverlay`：只持有一张退出日表，无跨日可变状态（见模块文档"永久冷静期"
/// 一节）。
#[derive(Debug, Clone)]
pub struct UniverseExitOverlay {
    exit_dates: BTreeMap<Symbol, NaiveDate>,
}

impl UniverseExitOverlay {
    pub fn new(exit_dates: BTreeMap<Symbol, NaiveDate>) -> Self {
        UniverseExitOverlay { exit_dates }
    }

    fn apply_universe_exit(
        &mut self,
        ctx: &OverlayCtx<'_>,
        mut signals: Vec<Signal>,
    ) -> (Vec<Signal>, Vec<UniverseExitEvent>) {
        let mut events = Vec::new();

        // --- 1. 逐条检查策略今天实际发出的信号：目标标的已退出且目标权重为正
        //     （策略想买入或维持仓位）——强制覆盖为 0。区分"当前是否持有"决定事件
        //     种类（见模块文档）。信号本来就是 0（策略自己也判断该退出/不参与）或
        //     标的未退出——原样放行，不产生事件（`ExitOverlay`/`RiskOverlay` 同一条
        //     "只有真的覆盖了什么才记录"的裁量）。
        for sig in signals.iter_mut() {
            let Some(exit_date) = self.exit_dates.get(&sig.symbol) else {
                continue;
            };
            if *exit_date > ctx.date || sig.target_weight <= EPS {
                continue;
            }
            let is_held = ctx
                .portfolio
                .positions
                .get(&sig.symbol)
                .is_some_and(|p| p.shares > EPS);
            let kind = if is_held {
                UniverseExitEventKind::ForcedLiquidation
            } else {
                UniverseExitEventKind::ReEntryBlocked
            };
            events.push(UniverseExitEvent {
                date: ctx.date,
                symbol: sig.symbol.clone(),
                kind,
                detail: format!(
                    "退出日 {exit_date}（<= {}），覆盖目标权重 {:.4} -> 0",
                    ctx.date, sig.target_weight
                ),
            });
            sig.target_weight = 0.0;
        }

        // --- 2. 已退出且仍持有、但策略今天对它保持沉默（信号列表里压根没有这个
        //     标的）的头寸——追加一条 0 权重信号，保证 `signals_to_orders` 一定会
        //     看到它、生成清仓订单（跟 `ExitOverlay::override_zero` 的"追加"分支同一
        //     个理由）。只在真的持有时才追加+记录——不持有、策略也没提，没有任何
        //     需要覆盖的东西。
        let signaled: std::collections::BTreeSet<Symbol> =
            signals.iter().map(|s| s.symbol.clone()).collect();
        for (symbol, pos) in &ctx.portfolio.positions {
            if pos.shares <= EPS || signaled.contains(symbol) {
                continue;
            }
            let Some(exit_date) = self.exit_dates.get(symbol) else {
                continue;
            };
            if *exit_date > ctx.date {
                continue;
            }
            signals.push(Signal {
                symbol: symbol.clone(),
                target_weight: 0.0,
            });
            events.push(UniverseExitEvent {
                date: ctx.date,
                symbol: symbol.clone(),
                kind: UniverseExitEventKind::ForcedLiquidation,
                detail: format!(
                    "退出日 {exit_date}（<= {}），策略今日未对持仓标的发出信号，强制追加清仓信号",
                    ctx.date
                ),
            });
        }

        (signals, events)
    }
}

impl SignalOverlay for UniverseExitOverlay {
    fn apply(
        &mut self,
        ctx: &OverlayCtx<'_>,
        signals: Vec<Signal>,
    ) -> (Vec<Signal>, Vec<SignalOverlayEvent>) {
        let (out, events) = self.apply_universe_exit(ctx, signals);
        (
            out,
            events
                .into_iter()
                .map(SignalOverlayEvent::UniverseExit)
                .collect(),
        )
    }
}
