//! 风控叠加层（SPEC-M5-增量.md §3）：策略无关，信号出来后一律过一遍。
//!
//! 三项独立可选，固定顺序：1) 集中度钳制 -> 2) 波动率目标缩放 -> 3) 回撤熔断。
//! 前两项只对"策略这一天实际发出的信号"生效；第三项（回撤熔断/冷静期）会**反查
//! `Portfolio`**，对当前持仓中所有标的合成 `target_weight=0` 的信号（不只是过滤策略
//! 已经发出的信号）——coordinator 裁决：熔断必须在触发日真正砍仓，不能因为策略当天
//! 刚好沉默（比如 `FactorCombo` 20 天才广播一次）就让裸仓再扛最多一个冷静期那么久。
//! 详见 [`RiskOverlay::apply`] 文档注释。

use std::collections::{BTreeMap, VecDeque};

use chrono::NaiveDate;
use qb_core::{Bar, Portfolio, RiskEvent, RiskEventKind, Signal, Symbol};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConcentrationConfig {
    pub max_position_weight: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolTargetConfig {
    pub vol_target_annual: f64,
    pub vol_lookback: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawdownConfig {
    pub max_drawdown: f64,
    pub cooldown_days: usize,
}

/// 三项风控独立可选（SPEC §3："只配其中一项也合法"）。默认全 `None` = 无叠加层。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RiskConfig {
    pub concentration: Option<ConcentrationConfig>,
    pub vol_target: Option<VolTargetConfig>,
    pub drawdown: Option<DrawdownConfig>,
}

impl RiskConfig {
    /// 三项皆未配置时为 `true`——`Engine::with_risk_config` 用这个判断是否需要构造
    /// `RiskOverlay`（不构造 = 零回归的另一层保险，即使调用点手误传了个"空"
    /// `RiskConfig` 也不影响既有行为，因为 `apply` 本身在三项全 `None` 时也是纯粹的
    /// 恒等变换）。
    pub fn is_empty(&self) -> bool {
        self.concentration.is_none() && self.vol_target.is_none() && self.drawdown.is_none()
    }
}

const TRADING_DAYS_PER_YEAR: f64 = 252.0;

/// 风控叠加层的可变状态：波动率目标缩放需要"最近 vol_lookback 日组合日收益率"的滑动
/// 窗口；回撤熔断需要"历史权益峰值"+"冷静期倒计时"。两者都是跨日累积的，所以整个
/// 结构体必须在一次回测的生命周期内保持同一个实例、按日期顺序依次调用 `apply`
/// （`Engine::run` 保证这一点：一次 `run()` 只构造一个 `RiskOverlay`）。
#[derive(Debug, Clone)]
pub struct RiskOverlay {
    cfg: RiskConfig,
    // --- 波动率目标缩放状态 ---
    prev_equity: Option<f64>,
    returns_buf: VecDeque<f64>,
    returns_sum: f64,
    returns_sum_sq: f64,
    // --- 回撤熔断状态 ---
    peak_equity: Option<f64>,
    /// 大于 0 表示"今天也要被强制清零"（trigger 当天本身已经在检测到突破时清零，不计入
    /// 这个计数——见 `apply` 里的注释：trigger 当天用 `cooldown_days - 1` 初始化这个字段）。
    cooldown_left: usize,
    /// 冷静期倒数到 0 的那一天结束后，下一天是"恢复日"：峰值基准重置为恢复日权益
    /// （SPEC §3 第 3 条），不是继续沿用触发熔断时的旧峰值。
    just_recovered: bool,
}

impl RiskOverlay {
    pub fn new(cfg: RiskConfig) -> Self {
        let cap = cfg.vol_target.map(|v| v.vol_lookback).unwrap_or(0);
        RiskOverlay {
            cfg,
            prev_equity: None,
            returns_buf: VecDeque::with_capacity(cap),
            returns_sum: 0.0,
            returns_sum_sq: 0.0,
            peak_equity: None,
            cooldown_left: 0,
            just_recovered: false,
        }
    }

    /// 对策略当日产出的信号施加风控层。只应该在非预热期（`!is_warmup`）的每个交易日
    /// 恰好调用一次、按日期顺序——`equity` 是引擎当天算出的组合权益（`Ctx.equity`），
    /// `portfolio`/`today_bars` 是当天撮合结束后的账户状态与当日行情（回撤熔断合成
    /// 清仓信号要用到，见下）。
    ///
    /// **coordinator 裁决**（修正了本模块早前一版"只过滤已有信号"的字面读法）：
    /// SPEC §3 第 3 条"覆盖一切信号为全体 target_weight=0"，实现上取
    /// "当前持仓中所有标的 ∪ 策略这天试图操作的标的"，**替换**策略信号，而不是仅
    /// 对策略已发出的信号打折/清零。理由：回撤熔断的意义是"立刻把仓位打平"，如果
    /// 只能操作策略当天刚好提到的标的，像 `FactorCombo`（20 天才广播一次信号）这样的
    /// 策略会让触发日之后的裸仓继续裸奔到下一次再平衡——不是熔断。
    /// `RiskEvent.detail` 的"干预前权重"改用当日持仓市值权重（`shares×close/equity`）
    /// 而不是"策略上次信号"——前者是账户的真实敞口，后者只是策略这一刻恰好说了什么，
    /// 市值权重更能反映"熔断前到底在冒多大风险"；标的没有持仓、只是策略当天试图开的
    /// 新仓被拦下时，退化用那笔被拦截的信号权重（此时市值权重不存在，0 会误导成
    /// "本来没有敞口"）。
    ///
    /// 集中度钳制/波动率目标缩放两步仍然只对"策略当天实际发出的信号"生效
    /// （SPEC 原文的宾语确实是"信号"），只有回撤熔断这一步反查 `Portfolio`——三步的
    /// 语义边界不同，不能一概而论。
    pub fn apply(
        &mut self,
        date: NaiveDate,
        mut signals: Vec<Signal>,
        equity: f64,
        portfolio: &Portfolio,
        today_bars: &BTreeMap<Symbol, Bar>,
    ) -> (Vec<Signal>, Vec<RiskEvent>) {
        let mut events = Vec::new();

        // --- 波动率目标缩放的滑动窗口记录：不管当天是否被回撤熔断整体覆盖，都要用
        // 真实发生的 equity 序列维护这份历史（"已实现波动率"是事后统计量，跟当天的
        // 信号/熔断状态无关），否则熔断结束后头几天的已实现波动会因为漏记而失真。
        let vol_scale = self.update_vol_window_and_scale(equity);

        // --- 3. 回撤熔断：优先判断，一旦确定要整体覆盖，直接合成清仓信号返回，
        // 不再走集中度钳制/波动率缩放——那两步的产出已经没有意义（熔断覆盖一切）。
        // 提前判断不改变"没有触发时"的行为：触发与否只看权益/峰值，跟集中度钳制/
        // 波动率缩放的中间结果无关，先判断和按 SPEC 字面顺序放在最后判断，结果等价。
        if let Some(dd_cfg) = self.cfg.drawdown {
            let snapshot = DaySnapshot {
                date,
                portfolio,
                today_bars,
                equity,
            };
            if let Some(forced) = self.drawdown_gate(&signals, &snapshot, dd_cfg, &mut events) {
                return (forced, events);
            }
        }

        // --- 1. 集中度钳制 ---
        if let Some(c) = self.cfg.concentration {
            let mut clamped: Vec<(usize, f64, f64)> = Vec::new();
            for (i, s) in signals.iter_mut().enumerate() {
                if s.target_weight > c.max_position_weight {
                    clamped.push((i, s.target_weight, c.max_position_weight));
                    s.target_weight = c.max_position_weight;
                }
            }
            if !clamped.is_empty() {
                let summary: Vec<String> = clamped
                    .iter()
                    .map(|(i, before, after)| {
                        format!("{}: {before:.4}->{after:.4}", signals[*i].symbol)
                    })
                    .collect();
                events.push(RiskEvent {
                    date,
                    kind: RiskEventKind::ConcentrationClamp,
                    detail: format!(
                        "max_position_weight={}；钳制 {} 个标的：{}",
                        c.max_position_weight,
                        clamped.len(),
                        summary.join(", ")
                    ),
                });
            }
        }

        // --- 2. 波动率目标缩放：用上面已经维护好的滑动窗口结果 ---
        if let (Some(v), Some(scale)) = (self.cfg.vol_target, vol_scale)
            && scale < 1.0 - 1e-12
        {
            let before: Vec<(usize, f64)> = signals
                .iter()
                .enumerate()
                .map(|(i, s)| (i, s.target_weight))
                .collect();
            for s in signals.iter_mut() {
                s.target_weight *= scale;
            }
            if !before.is_empty() {
                let summary: Vec<String> = before
                    .iter()
                    .map(|(i, w)| {
                        format!(
                            "{}: {w:.4}->{:.4}",
                            signals[*i].symbol, signals[*i].target_weight
                        )
                    })
                    .collect();
                events.push(RiskEvent {
                    date,
                    kind: RiskEventKind::VolTargetScale,
                    detail: format!(
                        "vol_target_annual={}, scale={scale:.6}；{}",
                        v.vol_target_annual,
                        summary.join(", ")
                    ),
                });
            }
        }

        (signals, events)
    }

    /// 用今天的权益更新"最近 vol_lookback 日组合日收益率"滑动窗口（未配置
    /// `vol_target` 时不维护，省得白攒一份没人用的状态），返回今天若要缩放应该用的
    /// `scale`（`None` = 未配置或历史不足，不缩放，等价于 `scale=1`）。今天的收益率
    /// 一旦算出来就纳入窗口，随即用（含）今天的窗口去决定今天的缩放比例——"已实现
    /// 波动率"天然是事后统计量，不构成前视。这个方法在 `apply` 里对每个非预热日恰好
    /// 调用一次，`prev_equity` 的维护因此也放在这里（不是 `apply` 末尾）。
    fn update_vol_window_and_scale(&mut self, equity: f64) -> Option<f64> {
        let Some(v) = self.cfg.vol_target else {
            self.prev_equity = Some(equity);
            return None;
        };

        if let Some(prev) = self.prev_equity
            && prev > 0.0
        {
            let ret = (equity - prev) / prev;
            self.returns_buf.push_back(ret);
            self.returns_sum += ret;
            self.returns_sum_sq += ret * ret;
            if self.returns_buf.len() > v.vol_lookback
                && let Some(old) = self.returns_buf.pop_front()
            {
                self.returns_sum -= old;
                self.returns_sum_sq -= old * old;
            }
        }
        self.prev_equity = Some(equity);

        if self.returns_buf.len() < v.vol_lookback || v.vol_lookback < 2 {
            return None;
        }
        let n = v.vol_lookback as f64;
        let mean = self.returns_sum / n;
        let var = ((self.returns_sum_sq - n * mean * mean) / (n - 1.0)).max(0.0);
        let realized_annual_vol = var.sqrt() * TRADING_DAYS_PER_YEAR.sqrt();
        if realized_annual_vol <= 0.0 {
            return None;
        }
        Some((v.vol_target_annual / realized_annual_vol).min(1.0))
    }

    /// 回撤熔断闸门：`Some(forced)` 表示"今天要整体覆盖"，`forced` 就是最终该返回的
    /// 信号列表（可能是空的，若持仓和信号都为空）；`None` 表示今天没有触发/不在冷静
    /// 期，外层应该继续走集中度钳制/波动率缩放的正常流程。
    fn drawdown_gate(
        &mut self,
        signals: &[Signal],
        snap: &DaySnapshot<'_>,
        dd_cfg: DrawdownConfig,
        events: &mut Vec<RiskEvent>,
    ) -> Option<Vec<Signal>> {
        if self.cooldown_left > 0 {
            let (forced, summary) = force_liquidate_signals(signals, snap);
            if !summary.is_empty() {
                events.push(RiskEvent {
                    date: snap.date,
                    kind: RiskEventKind::DrawdownCooldown,
                    detail: format!(
                        "冷静期内强制清仓（剩余 {} 天）；{}",
                        self.cooldown_left,
                        summary.join(", ")
                    ),
                });
            }
            self.cooldown_left -= 1;
            if self.cooldown_left == 0 {
                self.just_recovered = true;
            }
            return Some(forced);
        }

        if self.just_recovered {
            // 恢复日：峰值基准重置为恢复日权益（SPEC §3 第 3 条："防止立即二次触发"），
            // 不沿用触发熔断前的旧峰值。
            self.peak_equity = Some(snap.equity);
            self.just_recovered = false;
        } else {
            self.peak_equity = Some(self.peak_equity.map_or(snap.equity, |p| p.max(snap.equity)));
        }

        let peak = self.peak_equity.expect("刚刚无条件赋值过");
        if peak > 0.0 {
            let drawdown = (peak - snap.equity) / peak;
            if drawdown > dd_cfg.max_drawdown {
                let (forced, summary) = force_liquidate_signals(signals, snap);
                if !summary.is_empty() {
                    events.push(RiskEvent {
                        date: snap.date,
                        kind: RiskEventKind::DrawdownBreaker,
                        detail: format!(
                            "peak={peak:.4}, equity={:.4}, drawdown={:.4}% > max_drawdown={}；{}",
                            snap.equity,
                            drawdown * 100.0,
                            dd_cfg.max_drawdown,
                            summary.join(", ")
                        ),
                    });
                }
                // 触发日本身也算冷静期的第一天，所以剩余天数是 cooldown_days-1；
                // cooldown_days>=1（校验保证），减 1 后可能恰好是 0（cooldown_days=1
                // 的场景：只有触发日当天清零，明天就是恢复日）。
                self.cooldown_left = dd_cfg.cooldown_days.saturating_sub(1);
                if self.cooldown_left == 0 {
                    self.just_recovered = true;
                }
                return Some(forced);
            }
        }
        None
    }
}

/// `RiskOverlay` 是责任链（SPEC-M24-增量.md §3）的第一环。**这个 impl 纯粹是委托**：
/// 直接转调上面那个签名不变的 `apply` 固有方法（这份方法在本模块被 M9 全部既有测试
/// 按位置参数 `overlay.apply(date, signals, equity, portfolio, today_bars)` 直接调用，
/// 一个字节都不能改——固有方法与 trait 方法同名不会互相递归：`self.apply(...)` 这种
/// 方法调用语法在 Rust 里固有方法总是优先于 trait 方法被解析，这里传的是固有方法的
/// 5 个参数，编译器解析到的就是上面那个固有方法，不是本 trait 方法自身），只把
/// `Vec<RiskEvent>` 包进 [`crate::overlay::SignalOverlayEvent::Risk`] 变体，供
/// `Engine::run` 在责任链遍历时统一收集。零回归证据：本文件除了这个 impl 块和末尾
/// 一行 `use` 之外没有任何改动，本文件里 M9 时期的全部单测原样保留、原样通过。
impl crate::overlay::SignalOverlay for RiskOverlay {
    fn apply(
        &mut self,
        ctx: &crate::overlay::OverlayCtx<'_>,
        signals: Vec<Signal>,
    ) -> (Vec<Signal>, Vec<crate::overlay::SignalOverlayEvent>) {
        let (out, events) =
            self.apply(ctx.date, signals, ctx.equity, ctx.portfolio, ctx.today_bars);
        (
            out,
            events
                .into_iter()
                .map(crate::overlay::SignalOverlayEvent::Risk)
                .collect(),
        )
    }
}

/// `drawdown_gate`/`force_liquidate_signals` 共用的"当天快照"：把 `date`/`portfolio`/
/// `today_bars`/`equity` 打包成一个结构体，纯粹是为了不让函数参数个数超过 clippy 的
/// `too_many_arguments` 阈值——没有任何跨日状态，生命周期绑定在单次 `apply` 调用内。
struct DaySnapshot<'a> {
    date: NaiveDate,
    portfolio: &'a Portfolio,
    today_bars: &'a BTreeMap<Symbol, Bar>,
    equity: f64,
}

/// 合成"全清仓"信号（coordinator 裁决核心）：union(当前持仓中份额>0的标的, 策略这天
/// 试图操作的标的)，每个都设 `target_weight=0`，替换掉策略原本发出的信号（不是在
/// 原信号上打折）。同时给出"干预前权重"摘要：
/// - 有持仓的标的优先用**当日持仓市值权重**（`shares×close/equity`，没有当日行情
///   时退化用 `avg_cost` 估算——跟 `qb_engine::compute_equity` 缺行情时的兜底同一种
///   近似）——这是账户的真实敞口，比"策略这一刻恰好说了什么"更真实。
/// - 没有持仓、只是策略当天试图开的新仓被拦下时，退化用那笔被拦截信号本身的权重
///   （市值权重不存在，用 0 会误导成"本来没有敞口"）。
///
/// 返回值：`(强制信号列表, 摘要字符串列表)`；两者都为空表示"没有持仓也没有信号"，
/// 调用方据此决定要不要产生 `RiskEvent`（沿用既有裁量：没有实际清零任何东西的
/// 空转日不记录事件，避免"风控干预次数"被冷静期里的沉默日虚增）。
fn force_liquidate_signals(
    signals: &[Signal],
    snap: &DaySnapshot<'_>,
) -> (Vec<Signal>, Vec<String>) {
    let mut before: BTreeMap<Symbol, f64> = BTreeMap::new();
    for (symbol, pos) in &snap.portfolio.positions {
        if pos.shares <= qb_core::EPS {
            continue;
        }
        let price = snap
            .today_bars
            .get(symbol)
            .map(|b| b.close)
            .unwrap_or(pos.avg_cost);
        let weight = if snap.equity > 0.0 {
            pos.shares * price / snap.equity
        } else {
            0.0
        };
        before.insert(symbol.clone(), weight);
    }
    for s in signals {
        before.entry(s.symbol.clone()).or_insert(s.target_weight);
    }

    let forced: Vec<Signal> = before
        .keys()
        .map(|symbol| Signal {
            symbol: symbol.clone(),
            target_weight: 0.0,
        })
        .collect();
    let summary: Vec<String> = before
        .iter()
        .map(|(sym, w)| format!("{sym}: {w:.4}->0"))
        .collect();
    (forced, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qb_core::Position;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
    }

    fn sig(symbol: &str, w: f64) -> Signal {
        Signal {
            symbol: Symbol::from(symbol),
            target_weight: w,
        }
    }

    fn empty_portfolio() -> Portfolio {
        Portfolio::new(0.0)
    }

    fn empty_bars() -> BTreeMap<Symbol, Bar> {
        BTreeMap::new()
    }

    fn bar(close: f64) -> Bar {
        Bar {
            date: d(1),
            open: close,
            high: close,
            low: close,
            close,
            volume: 100.0,
            amount: 1000.0,
            adj_close: close,
        }
    }

    fn portfolio_with(symbol: &str, shares: f64, avg_cost: f64) -> Portfolio {
        let mut p = Portfolio::new(0.0);
        p.positions.insert(
            Symbol::from(symbol),
            Position {
                shares,
                avg_cost,
                sellable: shares,
            },
        );
        p
    }

    #[test]
    fn empty_config_is_identity_transform() {
        let mut overlay = RiskOverlay::new(RiskConfig::default());
        let (out, events) = overlay.apply(
            d(1),
            vec![sig("AAA", 0.9), sig("BBB", 0.0)],
            100_000.0,
            &empty_portfolio(),
            &empty_bars(),
        );
        assert_eq!(out, vec![sig("AAA", 0.9), sig("BBB", 0.0)]);
        assert!(events.is_empty());
    }

    /// 集中度钳制数值单测（SPEC §3："集中度钳制...各一个数值单测"）：
    /// max_position_weight=0.40，AAA=0.60 应被钳到 0.40，BBB=0.30 低于上限不变。
    #[test]
    fn concentration_clamp_caps_only_the_signal_above_the_limit() {
        let cfg = RiskConfig {
            concentration: Some(ConcentrationConfig {
                max_position_weight: 0.40,
            }),
            ..Default::default()
        };
        let mut overlay = RiskOverlay::new(cfg);
        let (out, events) = overlay.apply(
            d(1),
            vec![sig("AAA", 0.60), sig("BBB", 0.30)],
            100_000.0,
            &empty_portfolio(),
            &empty_bars(),
        );
        assert!(
            (out[0].target_weight - 0.40).abs() < 1e-9,
            "AAA 应被钳到上限 0.40"
        );
        assert!(
            (out[1].target_weight - 0.30).abs() < 1e-9,
            "BBB 低于上限，不变"
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, RiskEventKind::ConcentrationClamp);
    }

    #[test]
    fn concentration_clamp_no_op_when_all_signals_within_limit() {
        let cfg = RiskConfig {
            concentration: Some(ConcentrationConfig {
                max_position_weight: 0.40,
            }),
            ..Default::default()
        };
        let mut overlay = RiskOverlay::new(cfg);
        let (out, events) = overlay.apply(
            d(1),
            vec![sig("AAA", 0.30)],
            100_000.0,
            &empty_portfolio(),
            &empty_bars(),
        );
        assert!((out[0].target_weight - 0.30).abs() < 1e-9);
        assert!(events.is_empty(), "未触发钳制时不应产生 RiskEvent");
    }

    /// 波动率目标缩放数值单测（SPEC §3）：vol_lookback=2，两笔组合日收益率
    /// [+0.01, -0.01]（均值 0，样本方差(ddof=1) = (0.01^2+0.01^2)/(2-1) = 0.0002，
    /// 样本标准差 = sqrt(0.0002)），年化 = 标准差 × sqrt(252)。用同一个公式在测试里
    /// 独立算出 `expected_scale`，与实现结果比对（不是抄一个凭空敲出来的小数）。
    #[test]
    fn vol_target_scale_matches_formula_computed_independently_in_test() {
        let vol_target_annual = 0.10;
        let cfg = RiskConfig {
            vol_target: Some(VolTargetConfig {
                vol_target_annual,
                vol_lookback: 2,
            }),
            ..Default::default()
        };
        let mut overlay = RiskOverlay::new(cfg);

        // day1: 建立 prev_equity=100.0，窗口还没有任何收益率，不缩放。
        let (out1, ev1) = overlay.apply(
            d(1),
            vec![sig("AAA", 0.9)],
            100.0,
            &empty_portfolio(),
            &empty_bars(),
        );
        assert!((out1[0].target_weight - 0.9).abs() < 1e-9);
        assert!(ev1.is_empty());

        // day2: ret = (101.0-100.0)/100.0 = 0.01。窗口长度=1 < vol_lookback=2，还不缩放。
        let (out2, ev2) = overlay.apply(
            d(2),
            vec![sig("AAA", 0.9)],
            101.0,
            &empty_portfolio(),
            &empty_bars(),
        );
        assert!((out2[0].target_weight - 0.9).abs() < 1e-9);
        assert!(ev2.is_empty());

        // day3: ret = (99.99-101.0)/101.0 = -0.01（精确：101*0.01=1.01=101-99.99）。
        // 窗口=[0.01,-0.01]，长度=2=vol_lookback，开始缩放。
        let equity_day3 = 101.0 - 1.01;
        let (out3, ev3) = overlay.apply(
            d(3),
            vec![sig("AAA", 0.9)],
            equity_day3,
            &empty_portfolio(),
            &empty_bars(),
        );

        let returns = [0.01_f64, -0.01_f64];
        let n = returns.len() as f64;
        let mean = returns.iter().sum::<f64>() / n;
        let var = returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (n - 1.0);
        let realized_annual_vol = var.sqrt() * (252.0_f64).sqrt();
        let expected_scale = (vol_target_annual / realized_annual_vol).min(1.0);
        let expected_weight = 0.9 * expected_scale;

        assert!(
            (out3[0].target_weight - expected_weight).abs() < 1e-9,
            "got {}, want {expected_weight} (scale={expected_scale})",
            out3[0].target_weight
        );
        assert_eq!(ev3.len(), 1);
        assert_eq!(ev3[0].kind, RiskEventKind::VolTargetScale);
    }

    #[test]
    fn vol_target_scale_is_noop_when_history_shorter_than_lookback() {
        let cfg = RiskConfig {
            vol_target: Some(VolTargetConfig {
                vol_target_annual: 0.10,
                vol_lookback: 20,
            }),
            ..Default::default()
        };
        let mut overlay = RiskOverlay::new(cfg);
        let (out, events) = overlay.apply(
            d(1),
            vec![sig("AAA", 0.9)],
            100.0,
            &empty_portfolio(),
            &empty_bars(),
        );
        assert!(
            (out[0].target_weight - 0.9).abs() < 1e-9,
            "历史不足 vol_lookback，scale=1，不缩放"
        );
        assert!(events.is_empty());
    }

    /// 回撤熔断黄金场景（SPEC §3）：max_drawdown=0.20, cooldown_days=3。
    /// peak=100.0 -> equity=70.0（跌 30%>20% 触发）-> 之后两天仍在冷静期 -> 第三天恢复，
    /// 峰值重置为恢复日权益。手算见 `crates/qb-engine/tests/golden.rs` 的完整引擎级
    /// 黄金测试；这里只单独验证 `RiskOverlay::apply` 本身的状态机（不经过完整引擎）。
    /// 用真实持仓（而不是恰好匹配的信号）驱动，直接验证 coordinator 裁决的核心行为：
    /// 触发日策略本身**没有**发信号（`vec![]`），熔断依然从 `Portfolio` 里把持仓强制
    /// 清零。
    #[test]
    fn drawdown_breaker_state_machine_liquidates_from_portfolio_even_without_a_signal() {
        let cfg = RiskConfig {
            drawdown: Some(DrawdownConfig {
                max_drawdown: 0.20,
                cooldown_days: 3,
            }),
            ..Default::default()
        };
        let mut overlay = RiskOverlay::new(cfg);
        let holding = portfolio_with("AAA", 900.0, 100.0);
        let bars_100 = BTreeMap::from([(Symbol::from("AAA"), bar(100.0))]);
        let bars_70 = BTreeMap::from([(Symbol::from("AAA"), bar(70.0))]);

        // d1: peak 初始化为 100.0，无突破。策略仍在正常发信号（未触发时集中度/波动率
        // 两步只对信号生效，跟持仓无关）。
        let (out1, ev1) = overlay.apply(d(1), vec![sig("AAA", 0.9)], 100.0, &holding, &bars_100);
        assert!((out1[0].target_weight - 0.9).abs() < 1e-9);
        assert!(ev1.is_empty());

        // d2: equity=99.0，peak 仍是 100.0（99<100 不刷新），dd=1%，未突破。
        let (out2, ev2) = overlay.apply(d(2), vec![sig("AAA", 0.9)], 99.0, &holding, &bars_100);
        assert!((out2[0].target_weight - 0.9).abs() < 1e-9);
        assert!(ev2.is_empty());

        // d3: equity=70.0，dd=(100-70)/100=30%>20% -> 触发；策略这天**没有信号**
        // （模拟 FactorCombo 非再平衡日的沉默），但持仓里还有 900 股 AAA——
        // 熔断必须依然合成清零信号，这正是本测试要证明的行为。
        let (out3, ev3) = overlay.apply(d(3), vec![], 70.0, &holding, &bars_70);
        assert_eq!(
            out3.len(),
            1,
            "即使策略沉默，持仓里的 AAA 也应该被合成清零信号"
        );
        assert_eq!(out3[0].symbol, Symbol::from("AAA"));
        assert_eq!(out3[0].target_weight, 0.0);
        assert_eq!(ev3.len(), 1);
        assert_eq!(ev3[0].kind, RiskEventKind::DrawdownBreaker);
        assert!(
            ev3[0].detail.contains("AAA"),
            "干预记录应该提到具体标的: {}",
            ev3[0].detail
        );

        // d4: 仍在冷静期（cooldown_left 2->1）；假设 d3 的清仓单已经在引擎里于 d4
        // 开盘成交，此时 Portfolio 里 AAA 已经没了——用空持仓模拟这一点，验证"没有
        // 持仓也没有信号"时不产生空转事件（沿用既有裁量）。
        let (out4, ev4) = overlay.apply(d(4), vec![], 70.0, &empty_portfolio(), &bars_70);
        assert!(out4.is_empty());
        assert!(
            ev4.is_empty(),
            "没有持仓也没有信号时不应产生空转的 RiskEvent"
        );

        // d5: 冷静期最后一天（cooldown_left 1->0，设置 just_recovered）。
        let (out5, ev5) = overlay.apply(d(5), vec![], 70.0, &empty_portfolio(), &bars_70);
        assert!(out5.is_empty());
        assert!(ev5.is_empty());

        // d6: 恢复日，峰值重置为 70.0，dd=0，信号放行（不再合成清仓）。
        let (out6, ev6) = overlay.apply(
            d(6),
            vec![sig("AAA", 0.5)],
            70.0,
            &empty_portfolio(),
            &bars_70,
        );
        assert!(
            (out6[0].target_weight - 0.5).abs() < 1e-9,
            "恢复日应放行信号"
        );
        assert!(ev6.is_empty(), "恢复日没有突破，不产生事件");

        // d7: equity 略降到 69.0，用重置后的峰值 70.0 算 dd=(70-69)/70=1.43%，远低于 20%，
        // 不会立即二次触发——验证"峰值重置为恢复日权益"确实生效。
        let (out7, ev7) = overlay.apply(
            d(7),
            vec![sig("AAA", 0.5)],
            69.0,
            &empty_portfolio(),
            &bars_70,
        );
        assert!((out7[0].target_weight - 0.5).abs() < 1e-9);
        assert!(ev7.is_empty());
    }

    #[test]
    fn drawdown_breaker_uses_market_value_weight_as_before_when_signal_disagrees() {
        // 策略这天发了 weight=0.9 的信号，但真实持仓的市值权重是 900*70/70000=0.9
        // ——故意让持仓市值和 avg_cost 不同（浮亏），验证 detail 里用的是市值权重
        // （基于 close=70），不是策略信号本身的 0.9（本例数值凑巧相同，换一个更能
        // 区分两者的场景：equity 故意设成跟 900*70 不相等）。
        let cfg = RiskConfig {
            drawdown: Some(DrawdownConfig {
                max_drawdown: 0.20,
                cooldown_days: 5,
            }),
            ..Default::default()
        };
        let mut overlay = RiskOverlay::new(cfg);
        let holding = portfolio_with("AAA", 900.0, 100.0);
        let bars_100 = BTreeMap::from([(Symbol::from("AAA"), bar(100.0))]);
        overlay.apply(d(1), vec![sig("AAA", 0.5)], 100_000.0, &holding, &bars_100);

        // d2: equity 单独设成 60,000（不等于 900*close），close=70：市值权重
        // = 900*70/60000 = 1.05，跟策略这天发的信号 weight=0.2 明显不同。
        let bars_70 = BTreeMap::from([(Symbol::from("AAA"), bar(70.0))]);
        let (_, ev2) = overlay.apply(d(2), vec![sig("AAA", 0.2)], 60_000.0, &holding, &bars_70);
        assert_eq!(ev2.len(), 1);
        assert!(
            ev2[0].detail.contains("1.05"),
            "before 权重应该是市值权重(900*70/60000=1.05)，不是信号权重0.2: {}",
            ev2[0].detail
        );
    }

    #[test]
    fn drawdown_breaker_falls_back_to_signal_weight_for_unheld_symbol() {
        // 策略试图对一个当前没有持仓的标的开新仓（weight=0.3），熔断触发时这笔新开仓
        // 也要被拦下——没有市值权重可用，退化用信号本身的权重。
        let cfg = RiskConfig {
            drawdown: Some(DrawdownConfig {
                max_drawdown: 0.20,
                cooldown_days: 5,
            }),
            ..Default::default()
        };
        let mut overlay = RiskOverlay::new(cfg);
        overlay.apply(d(1), vec![], 100.0, &empty_portfolio(), &empty_bars());
        let (out2, ev2) = overlay.apply(
            d(2),
            vec![sig("BBB", 0.3)],
            70.0,
            &empty_portfolio(),
            &empty_bars(),
        );
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0].symbol, Symbol::from("BBB"));
        assert_eq!(out2[0].target_weight, 0.0);
        assert_eq!(ev2.len(), 1);
        assert!(
            ev2[0].detail.contains("0.3"),
            "无持仓时退化用信号权重: {}",
            ev2[0].detail
        );
    }

    #[test]
    fn drawdown_breaker_with_cooldown_days_one_recovers_next_day() {
        let cfg = RiskConfig {
            drawdown: Some(DrawdownConfig {
                max_drawdown: 0.20,
                cooldown_days: 1,
            }),
            ..Default::default()
        };
        let mut overlay = RiskOverlay::new(cfg);
        let holding = portfolio_with("AAA", 900.0, 100.0);
        let bars_100 = BTreeMap::from([(Symbol::from("AAA"), bar(100.0))]);
        let bars_70 = BTreeMap::from([(Symbol::from("AAA"), bar(70.0))]);
        overlay.apply(d(1), vec![sig("AAA", 0.9)], 100.0, &holding, &bars_100);
        let (out2, ev2) = overlay.apply(d(2), vec![sig("AAA", 0.9)], 70.0, &holding, &bars_70);
        assert_eq!(out2[0].target_weight, 0.0);
        assert_eq!(ev2.len(), 1);
        // cooldown_days=1：触发当天即是唯一的冷静期天，下一天直接恢复。
        let (out3, ev3) = overlay.apply(
            d(3),
            vec![sig("AAA", 0.4)],
            70.0,
            &empty_portfolio(),
            &bars_70,
        );
        assert!(
            (out3[0].target_weight - 0.4).abs() < 1e-9,
            "cooldown_days=1 时下一天就应恢复"
        );
        assert!(ev3.is_empty());
    }
}
