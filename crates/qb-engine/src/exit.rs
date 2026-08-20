//! 止损/止盈退出插槽（`ExitOverlay`，SPEC-M24-增量.md）：责任链（`crate::overlay`）的
//! 第二环，策略/选择器完全无感知——不修改 `qb-strategies` 任何代码（含
//! `RankBufferSelector`）。三类规则独立可选，缺省全部不启用（`ExitConfig::default()`
//! 恒等价于不装配这一环，见 `ExitConfig::is_empty` 与 `Engine::with_exit_config`）。
//!
//! ## 前视禁令（§1）
//! 触发判定用 T 日 `Bar.low`（缺省）或 `Bar.close`（可配置），判定时点=收盘后，跟策略
//! `on_session_close` 同一信息集；触发后合成的 `target_weight=0` 信号走跟常规再平衡
//! 完全相同的 `signals_to_orders` 管线，T+1 开盘执行——这里不产出订单，只产出信号，
//! "T+1 开盘执行"这件事是 `Engine::run` 既有管线自动保证的，本模块没有任何专门的
//! "立即成交"分支。
//!
//! ## 除权陷阱（§2）
//! 三个价格锚点（`entry_price`/`highest_price`）用原始价（跟 `Position.avg_cost` 同一
//! 序列），送转当日按 `share_ratio` 同比例缩小——跟 `qb-engine::run` 步骤 0 对
//! `Position.avg_cost` 做的完全同一件事（`pos.avg_cost /= ev.share_ratio`），保证锚点
//! 永远不会因为一次送转就与真实成本基础脱钩、产生永久性虚假触发。现金分红
//! （`share_ratio == 1.0` 但原始价当日制度性跳空）只影响固定百分比止损
//! （`stop_loss_pct` 当日跳过评估，§2 选定的实现方式）；移动止盈锚点天然免疫——
//! `highest_price` 是滚动更新的统计量（后续创新高会自然刷新锚点，覆盖掉分红造成的
//! 一次性缺口），不像固定止损的 `entry_price` 是永久冻结的历史快照，缺口不会累积。
//! 时间止损（`time_stop_days`）不额外加这层跳过防护——SPEC 原文只点名"固定百分比
//! 止损"需要这个护栏，时间止损沿用同样"跑输即退"的粗粒度判断，本身对现金分红造成
//! 的小幅永久性偏差不敏感到需要单独处理，这是一处已知的、经过裁决的局限
//! （见本模块顶部模块级文档下方的"已知局限"小节与最终报告）。
//!
//! ## 每日重发（§4）与再入场冷静期（§5）
//! 退出条件是否满足**每天从锚点状态重新计算**（不额外维护"已触发"标志位）——只要
//! 条件仍然成立（如连续跌停导致仍然持仓），`apply` 自然继续覆盖 `target_weight=0`，
//! 天然满足"每日重发直到真实清空"，不是"条件翻转发一次"的一次性状态机。清仓
//! （标的从 `Portfolio.positions` 消失）触发进入 `exit_cooldown_days` 冷静期，冷静期内
//! 把策略对该标的的任何正权重信号覆盖为 0，不碰 `RankBufferSelector.entries`。
use std::collections::BTreeMap;

use qb_core::{Bar, EPS, ExitEvent, ExitEventKind, Signal, Symbol};

use crate::overlay::{OverlayCtx, SignalOverlay, SignalOverlayEvent};

/// 触发价来源（SPEC-M24-增量.md §1）：缺省 `Low`（贴近盘中止损单语义），`Close` 是
/// 更保守的可配置选项。三类规则统一用同一个触发价来源（§1 描述的是整个插槽的触发
/// 判定方式，不是逐规则各自选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExitTrigger {
    #[default]
    Low,
    Close,
}

impl ExitTrigger {
    fn price(self, bar: &Bar) -> f64 {
        match self {
            ExitTrigger::Low => bar.low,
            ExitTrigger::Close => bar.close,
        }
    }
}

/// `[exit]` 配置（SPEC-M24-增量.md §8）：三类规则独立可选，未配置任意一项时那一项
/// 恒不触发。`exit_cooldown_days` 全局生效于三类规则触发之后的再入场冷静期，缺省 0
/// = 清仓当天就可以立刻重新入场（不额外禁止）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ExitConfig {
    pub trigger: ExitTrigger,
    /// 固定百分比止损：(entry_price - 触发价)/entry_price >= stop_loss_pct 时触发。
    pub stop_loss_pct: Option<f64>,
    /// 移动止盈：(highest_price - 触发价)/highest_price >= trailing_stop_pct 时触发。
    pub trailing_stop_pct: Option<f64>,
    /// 时间止损：持有满 time_stop_days 个交易日后，若 (触发价-entry_price)/entry_price
    /// <= 0（跑输即退，达标线固定为 0，不开放第二参数）则触发。
    pub time_stop_days: Option<usize>,
    /// 再入场冷静期（交易日）。只有至少配置了三类规则之一时才有意义，但字段本身
    /// 独立存在、不要求跟某一类规则成对出现（校验放在 `qb-cli::validate`）。
    pub exit_cooldown_days: usize,
}

impl ExitConfig {
    /// 三类规则皆未配置时为 `true`——跟 `RiskConfig::is_empty` 同样的用途：
    /// `Engine::with_exit_config` 用它判断要不要真的构造 `ExitOverlay`。
    pub fn is_empty(&self) -> bool {
        self.stop_loss_pct.is_none()
            && self.trailing_stop_pct.is_none()
            && self.time_stop_days.is_none()
    }
}

/// `ExitOverlay` 的可变状态：`entry_price`/`highest_price`/`entry_day`/`cooldown`
/// 四个 `BTreeMap<Symbol,_>`（SPEC-M24-增量.md §3 指定的状态清单）。
#[derive(Debug, Clone)]
pub struct ExitOverlay {
    cfg: ExitConfig,
    entry_price: BTreeMap<Symbol, f64>,
    highest_price: BTreeMap<Symbol, f64>,
    entry_day: BTreeMap<Symbol, usize>,
    /// symbol -> 剩余冷静期天数（触发清仓当天记为"第 1 天"，跟 `RiskOverlay` 的
    /// `cooldown_left` 同一套off-by-one 约定：`saturating_sub(1)` 初始化）。
    cooldown: BTreeMap<Symbol, usize>,
    /// 内部交易日计数器，每次 `apply` 调用（=一个非预热交易日）自增一次，供
    /// `time_stop_days`/`min_hold_days` 式的"持有满 N 个交易日"判断使用。跟
    /// `qb_strategies::rank_buffer` 的 `day_index` 是同一个概念，但这里不依赖调用方
    /// 传入——`ExitOverlay` 对策略完全透明，不能指望策略把这个数字喂给它。
    day_index: usize,
}

impl ExitOverlay {
    pub fn new(cfg: ExitConfig) -> Self {
        ExitOverlay {
            cfg,
            entry_price: BTreeMap::new(),
            highest_price: BTreeMap::new(),
            entry_day: BTreeMap::new(),
            cooldown: BTreeMap::new(),
            day_index: 0,
        }
    }

    /// 对策略（经 `RiskOverlay` 调整后）的信号施加止损/止盈插槽。`ctx.portfolio` 是
    /// **今天步骤 1-2（开盘撮合+日终解锁）之后**的账户状态——这正是判断"新建仓位"/
    /// "真实清仓"所需要的时点：今天的账户状态已经反映了昨天信号产生的订单是否真的
    /// 成交，跟策略今天新产出的信号（还没转成订单）互不干扰。
    fn apply_exit(
        &mut self,
        ctx: &OverlayCtx<'_>,
        mut signals: Vec<Signal>,
    ) -> (Vec<Signal>, Vec<ExitEvent>) {
        self.day_index += 1;
        let mut events = Vec::new();

        // --- 0. 除权陷阱护栏第一部分：送转当日，entry_price/highest_price 锚点跟
        //     `Position.avg_cost` 同步缩放（同一个 share_ratio），避免锚点与真实成本
        //     基础永久脱钩（SPEC §2）。
        for ev in ctx.corporate_events {
            if (ev.share_ratio - 1.0).abs() > EPS {
                if let Some(p) = self.entry_price.get_mut(&ev.symbol) {
                    *p /= ev.share_ratio;
                }
                if let Some(p) = self.highest_price.get_mut(&ev.symbol) {
                    *p /= ev.share_ratio;
                }
            }
        }

        // --- 1. 发现新建仓位：真实持仓里出现了还没有锚点记录的标的，锚点用当前
        //     avg_cost 初始化（跟固定止损/移动止盈都要求的"原始价、非 adj_close"一致，
        //     `Position.avg_cost` 本身就是原始价口径）。
        for (symbol, pos) in &ctx.portfolio.positions {
            if pos.shares > EPS && !self.entry_price.contains_key(symbol) {
                self.entry_price.insert(symbol.clone(), pos.avg_cost);
                self.highest_price.insert(symbol.clone(), pos.avg_cost);
                self.entry_day.insert(symbol.clone(), self.day_index);
            }
        }

        let held: Vec<Symbol> = ctx
            .portfolio
            .positions
            .iter()
            .filter(|(_, p)| p.shares > EPS)
            .map(|(s, _)| s.clone())
            .collect();

        // --- 2. 发现真实清仓：曾经有锚点记录、现在真实持仓里已经没有了 -> 清空锚点，
        //     进入再入场冷静期（SPEC §5）。
        let cleared: Vec<Symbol> = self
            .entry_price
            .keys()
            .filter(|s| !held.contains(s))
            .cloned()
            .collect();
        for symbol in cleared {
            self.entry_price.remove(&symbol);
            self.highest_price.remove(&symbol);
            self.entry_day.remove(&symbol);
            if self.cfg.exit_cooldown_days > 0 {
                self.cooldown
                    .insert(symbol, self.cfg.exit_cooldown_days.saturating_sub(1));
            }
        }

        // --- 3. 移动止盈锚点滚动更新：用今天的触发价刷新历史最高（§2：这一步本身
        //     没有除权特判——分红造成的一次性缺口会被后续新高自然覆盖，是"天然免疫"
        //     的机制来源）。
        for symbol in &held {
            let Some(bar) = ctx.today_bars.get(symbol) else {
                continue; // 当日无行情（停牌），锚点保持不变。
            };
            let price = self.cfg.trigger.price(bar);
            if let Some(hp) = self.highest_price.get_mut(symbol)
                && price > *hp
            {
                *hp = price;
            }
        }

        // --- 4. 逐标的评估三类规则，命中的合成 target_weight=0 覆盖信号。
        for symbol in &held {
            let Some(bar) = ctx.today_bars.get(symbol) else {
                continue; // 当日无行情，无法读到触发价，跳过评估（不是"没触发"，是
                // "今天没法判断"——跟停牌拒单同样的现实约束）。
            };
            let price = self.cfg.trigger.price(bar);
            let entry = self.entry_price.get(symbol).copied().unwrap_or(price);
            let peak = self.highest_price.get(symbol).copied().unwrap_or(price);
            let entry_day = self
                .entry_day
                .get(symbol)
                .copied()
                .unwrap_or(self.day_index);
            let is_corporate_action_day = ctx.corporate_events.iter().any(|e| &e.symbol == symbol);

            let mut triggered: Option<(ExitEventKind, String)> = None;

            if let Some(pct) = self.cfg.stop_loss_pct
                && !is_corporate_action_day
                && entry > 0.0
            {
                let drop = (entry - price) / entry;
                if drop >= pct {
                    triggered = Some((
                        ExitEventKind::StopLoss,
                        format!(
                            "entry_price={entry:.4}, 触发价={price:.4}, 跌幅={:.2}% >= {:.2}%",
                            drop * 100.0,
                            pct * 100.0
                        ),
                    ));
                }
            }

            if triggered.is_none()
                && let Some(pct) = self.cfg.trailing_stop_pct
                && peak > 0.0
            {
                let drop = (peak - price) / peak;
                if drop >= pct {
                    triggered = Some((
                        ExitEventKind::TrailingStop,
                        format!(
                            "highest_price={peak:.4}, 触发价={price:.4}, 回撤={:.2}% >= {:.2}%",
                            drop * 100.0,
                            pct * 100.0
                        ),
                    ));
                }
            }

            if triggered.is_none()
                && let Some(n) = self.cfg.time_stop_days
                && self.day_index.saturating_sub(entry_day) >= n
                && entry > 0.0
            {
                let ret = (price - entry) / entry;
                if ret <= 0.0 {
                    triggered = Some((
                        ExitEventKind::TimeStop,
                        format!(
                            "持有 {} 个交易日 >= {n}，entry_price={entry:.4}, 触发价={price:.4}, 累计收益={:.2}% <= 0",
                            self.day_index.saturating_sub(entry_day),
                            ret * 100.0
                        ),
                    ));
                }
            }

            if let Some((kind, detail)) = triggered {
                override_zero(&mut signals, symbol);
                events.push(ExitEvent {
                    date: ctx.date,
                    symbol: symbol.clone(),
                    kind,
                    detail,
                });
            }
        }

        // --- 5. 再入场冷静期：覆盖策略对冷静期内标的的任何正权重信号为 0，不碰
        //     `RankBufferSelector.entries`（选择器可以照常选中它，这里只在权重层面
        //     拦截）。只有真的覆盖了什么才记录事件（沿用 `RiskOverlay` 的裁量：
        //     没有实际拦截任何东西的空转日不记录事件）。
        let mut expired = Vec::new();
        for (symbol, left) in self.cooldown.iter_mut() {
            let had_positive = signals
                .iter()
                .any(|s| &s.symbol == symbol && s.target_weight > EPS);
            if had_positive {
                override_zero(&mut signals, symbol);
                events.push(ExitEvent {
                    date: ctx.date,
                    symbol: symbol.clone(),
                    kind: ExitEventKind::Cooldown,
                    detail: format!("再入场冷静期剩余 {left} 天，覆盖信号为 0"),
                });
            }
            if *left == 0 {
                expired.push(symbol.clone());
            } else {
                *left -= 1;
            }
        }
        for symbol in expired {
            self.cooldown.remove(&symbol);
        }

        (signals, events)
    }
}

/// 把 `signals` 里 `symbol` 对应的目标权重强制改成 0（原地修改，保留顺序）；如果
/// `signals` 里压根没有这个标的（策略今天对它保持沉默——SPEC §4 point 到的
/// "20 天才广播一次信号"场景），追加一条新的 0 权重信号，保证 `signals_to_orders`
/// 一定会看到这个标的、生成清仓订单。
fn override_zero(signals: &mut Vec<Signal>, symbol: &Symbol) {
    if let Some(s) = signals.iter_mut().find(|s| &s.symbol == symbol) {
        s.target_weight = 0.0;
    } else {
        signals.push(Signal {
            symbol: symbol.clone(),
            target_weight: 0.0,
        });
    }
}

impl SignalOverlay for ExitOverlay {
    fn apply(
        &mut self,
        ctx: &OverlayCtx<'_>,
        signals: Vec<Signal>,
    ) -> (Vec<Signal>, Vec<SignalOverlayEvent>) {
        let (out, events) = self.apply_exit(ctx, signals);
        (
            out,
            events.into_iter().map(SignalOverlayEvent::Exit).collect(),
        )
    }
}
