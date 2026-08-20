//! SPEC-M5.5-打磨.md §2：账务守恒 property 测试——不变量从"测过的场景"升级到"任意
//! 场景"。自实现 LCG（`qb_testkit::Lcg`，固定种子，不碰系统随机数源，SPEC §0.2）
//! 驱动一个"每天对每个标的独立掷硬币决定是否发信号、信号权重也是随机数"的策略，
//! 跑完整回测后独立重算（不复用 `qb-engine` 内部的任何账务函数，只消费公开的
//! `Fill`/`CorporateEventRecord`/`equity_curve`/`cash_curve` 等输出）四条硬不变量：
//!
//! a) 每日 cash >= 0；
//! b) 每笔 Fill 前后 cash 的变动与 notional/fee 精确对账（独立重放 cash 轨迹，逐日
//!    跟引擎自己的 `cash_curve` 比对）；
//! c) equity 曲线与 `cash + Σ shares×close` 逐日一致（独立重放持仓股数轨迹）；
//! d) 卖出股数从不超过当日 sellable（独立重放 T+1 解锁节奏，逐笔 Fill 核对）。
//!
//! 20 个固定种子 × 3 标的 × 150 根合成 bar；任一种子违反任一不变量都会在 panic 信息里
//! 打印种子与具体日期/标的，方便复现（SPEC §2 明确要求"违反打印种子与最小复现场景"）。
//!
//! 裁量决定（超出 SPEC 字面要求的地方，见回报里的裁量决定清单）：
//! - 合成数据不含停牌——停牌缺口已有专门的黄金测试覆盖（
//!   `crates/qb-engine/tests/golden.rs`），加入停牌会让"独立重放"模型本身变复杂
//!   （需要处理"某个标的当天没有 bar，用最近收盘价兜底"这类分支），边际置信度
//!   提升有限，刻意排除。
//! - `EngineOutput` 新增 `cash_curve` 字段（跟 `equity_curve` 同序对齐的逐日现金
//!   快照）：这是本次打磨为了让不变量 a/b 可独立核验而新增的纯可观测量，不参与任何
//!   撮合/账务计算，`qb-cli`/`RunResult`/`report.json` 都不消费它，零回归。
//!
//! M16 技术打磨 B5（补上 M5.5 裁量#5 当时排除的"公司行为"部分）：新增
//! `accounting_invariants_hold_under_random_signals_with_corporate_events_for_all_fixed_seeds`，
//! 用同一套随机信号策略 + 额外注入的随机分红/送转事件（`synthetic_corporate_events`，
//! 同样是固定种子的 LCG 驱动，不碰系统随机数源），验证四条不变量在"随机信号与公司
//! 行为交织"下依然成立——独立重放循环（`check_accounting_invariants`）里加一步
//! "应用当日公司行为"，顺序、跳过条件（无持仓/持仓≈0 则不产生记录）都严格镜像
//! `qb-engine::Engine::run` 步骤 0 的真实实现（见该文件注释"公司行为：在开盘撮合
//! 之前，按今日开盘前持仓处理"）。原来不含公司行为的测试保留不动（两条测试共享
//! `check_accounting_invariants` 这个核心重放函数，避免同一套账务重放逻辑写两遍、
//! 后续任一处改了 bug 只改了一边）。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{Bar, CorporateEvent, Ctx, RejectReason, Side, Signal, Strategy, Symbol};
use qb_engine::{AShareCost, AShareRules, Engine, ExitConfig};
use qb_testkit::Lcg;

/// 每天对当日出现的每个标的独立掷硬币决定要不要发信号；权重是 `[0, 1.2)` 的随机数
/// （故意让上限超过 1.0——测试现金不足时的缩量路径，也顺带覆盖"过度加仓"场景，
/// 不需要归一化：`qb-engine` 对每个标的独立按 `equity×weight` 算目标市值，本身不要求
/// 信号总和为 1）。
struct RandomSignalStrategy {
    rng: Lcg,
    emit_prob: f64,
}

impl RandomSignalStrategy {
    fn new(seed: u64) -> Self {
        RandomSignalStrategy {
            rng: Lcg::new(seed),
            emit_prob: 0.65,
        }
    }
}

impl Strategy for RandomSignalStrategy {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        ctx.bars
            .keys()
            .filter_map(|symbol| {
                let coin = self.rng.next_f64();
                if coin >= self.emit_prob {
                    return None;
                }
                let weight = self.rng.next_f64() * 1.2;
                Some(Signal {
                    symbol: symbol.clone(),
                    target_weight: weight,
                })
            })
            .collect()
    }

    fn name(&self) -> &str {
        "random-signal-property-strategy"
    }
}

const SYMBOLS: [&str; 3] = ["AAA", "BBB", "CCC"];

fn synthetic_bars(seed: u64, n_days: usize) -> (BTreeMap<Symbol, Vec<Bar>>, Vec<NaiveDate>) {
    let start = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    let mut raw: BTreeMap<Symbol, Vec<Bar>> = BTreeMap::new();
    let mut dates = Vec::new();
    for (i, &s) in SYMBOLS.iter().enumerate() {
        // 每个标的用不同的子种子、不同的起始价，价格路径互不相关；日期轴由
        // `random_walk_bars` 内部纯日历推进决定，跟种子/价格无关，所以三个标的的
        // 日期序列必然完全一致（不会产生停牌缺口）——这是本测试刻意依赖的性质。
        let bars = qb_testkit::random_walk_bars(
            n_days,
            seed * 97 + i as u64 + 1,
            start,
            20.0 + i as f64 * 15.0,
        );
        if dates.is_empty() {
            dates = bars.iter().map(|b| b.date).collect();
        }
        raw.insert(Symbol::from(s), bars);
    }
    (raw, dates)
}

fn synthetic_market(seed: u64, n_days: usize) -> qb_data::MarketData {
    let (raw, _dates) = synthetic_bars(seed, n_days);
    qb_data::MarketData::from_series(raw)
}

/// B5：额外注入的随机分红/送转事件，独立于价格路径的 LCG 子流（种子偏移
/// `seed*53 + 1000`，避免跟 `synthetic_bars`/`RandomSignalStrategy` 用到的子种子
/// 撞车，三者互不干扰）。第一天不生成事件（引擎步骤 0 用"今日开盘前持仓"，此刻
/// 还没有任何成交，事件必然是无持仓的空操作，生成了也测不到东西，跳过纯粹是
/// 避免制造无意义的事件记录）。大约每 12 个交易日、每个标的独立掷一次骰子
/// （~1/12 概率），决定当天是否触发一次事件；事件形态三选一（纯分红/纯送转/
/// 分红+送转同时发生，均为 SPEC-M2 §1.2 允许的合法组合）。
fn synthetic_corporate_events(seed: u64, dates: &[NaiveDate]) -> Vec<CorporateEvent> {
    let mut rng = Lcg::new(seed * 53 + 1000);
    let mut events = Vec::new();
    for &symbol_name in &SYMBOLS {
        for &date in dates.iter().skip(1) {
            let roll = rng.next_f64();
            if roll >= 1.0 / 12.0 {
                continue;
            }
            let shape = rng.next_f64();
            let (cash_per_share, share_ratio) = if shape < 0.4 {
                // 纯分红：0~3% 的名义价格（合成数据起始价 20~50，取一个粗略量级）。
                (rng.next_f64() * 1.0, 1.0)
            } else if shape < 0.8 {
                // 纯送转：从常见的送转比例里选一个（同 process_m3_target.py 的
                // SPLIT_CANDIDATES 量级，不追求穷举）。
                let candidates = [1.1, 1.2, 1.3, 1.5, 2.0];
                let idx = (rng.next_f64() * candidates.len() as f64) as usize % candidates.len();
                (0.0, candidates[idx])
            } else {
                // 分红+送转同时发生（复合事件，SPEC-M2 §1.2 允许）。
                (rng.next_f64() * 0.5, 1.1)
            };
            events.push(CorporateEvent {
                symbol: Symbol::from(symbol_name),
                ex_date: date,
                cash_per_share,
                share_ratio,
            });
        }
    }
    events
}

fn synthetic_market_with_corporate_events(seed: u64, n_days: usize) -> qb_data::MarketData {
    let (raw, dates) = synthetic_bars(seed, n_days);
    let events = synthetic_corporate_events(seed, &dates);
    qb_data::MarketData::from_series(raw).with_corporate_events(events)
}

/// 浮点对账容差：金额规模在 1e5~1e6 量级，150 天的累积加减乘除误差用绝对小容差
/// 不够稳健，改用"绝对量级的相对容差"。
fn approx_eq(a: f64, b: f64, context: &str) {
    let scale = a.abs().max(b.abs()).max(1.0);
    let tol = scale * 1e-9 + 1e-6;
    assert!(
        (a - b).abs() <= tol,
        "{context}: got {a}, want {b}（差值 {}，容差 {tol}）",
        (a - b).abs()
    );
}

const SEEDS: [u64; 20] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 42, 100, 777, 1234, 9999, 31337, 271828,
];

/// 共享核心：独立重放账务轨迹 + 核对四条不变量，被"纯随机信号"和"随机信号+公司
/// 行为"两条测试复用（同一套重放逻辑只写一遍——两条测试的差异完全在
/// `market_data` 怎么构造，不在"怎么核对"）。`market_data.corporate_events_on(date)`
/// 对不含公司行为的合成数据恒返回空切片，所以下面新增的"应用当日公司行为"这一步
/// 对原来那条测试是纯粹的空操作，行为不变。
fn check_accounting_invariants(seed: u64, market_data: &qb_data::MarketData) {
    let initial_cash = 1_000_000.0;
    let dates = market_data.dates().to_vec();

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost::default());
    let engine = Engine::new(market_data, rules, cost, 2.0);
    let mut strategy = RandomSignalStrategy::new(seed);
    let out = engine.run(&mut strategy, initial_cash);

    assert_eq!(
        out.equity_curve.len(),
        dates.len(),
        "seed={seed}: 无预热期，equity_curve 应该覆盖全部交易日"
    );
    assert_eq!(
        out.cash_curve.len(),
        dates.len(),
        "seed={seed}: cash_curve 应该跟 equity_curve 同序同长"
    );

    // 按日期分桶当天的成交，独立重放持仓股数/现金/sellable 轨迹（完全不借用
    // qb-engine 内部的账务函数，只消费公开的 Fill 记录）。
    let mut fills_by_date: BTreeMap<NaiveDate, Vec<&qb_core::Fill>> = BTreeMap::new();
    for f in &out.fills {
        fills_by_date.entry(f.date).or_default().push(f);
    }

    let mut cash = initial_cash;
    let mut shares: BTreeMap<Symbol, f64> = BTreeMap::new();
    let mut sellable: BTreeMap<Symbol, f64> = BTreeMap::new();

    for (i, &date) in dates.iter().enumerate() {
        // --- B5 新增：应用当日公司行为，严格镜像 qb-engine::Engine::run 步骤 0 的
        //     顺序（开盘撮合之前，按"今日开盘前持仓"处理）——无持仓/持仓≈0 的标的
        //     跳过（不产生现金/股数变化），现金分红先加现金，送转再按 share_ratio
        //     缩放股数+sellable（成本基础不参与这四条不变量，不需要独立重放
        //     avg_cost）。这一步在 `synthetic_market`（无事件）下恒为空操作。
        let mut today_events = market_data.corporate_events_on(date).to_vec();
        today_events.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        for ev in today_events {
            let shares_before = shares.get(&ev.symbol).copied().unwrap_or(0.0);
            if shares_before <= qb_core::EPS {
                continue;
            }
            cash += shares_before * ev.cash_per_share;
            let shares_after = shares_before * ev.share_ratio;
            shares.insert(ev.symbol.clone(), shares_after);
            let s = sellable.entry(ev.symbol.clone()).or_insert(0.0);
            *s *= ev.share_ratio;
        }

        if let Some(fills) = fills_by_date.get(&date) {
            for f in fills {
                match f.side {
                    Side::Buy => {
                        cash -= f.shares * f.price + f.fee;
                        *shares.entry(f.symbol.clone()).or_insert(0.0) += f.shares;
                        // 新买入的份额今日不可卖，sellable 保持不变（T+1）。
                    }
                    Side::Sell => {
                        let today_sellable = sellable.get(&f.symbol).copied().unwrap_or(0.0);
                        // --- 不变量 d：卖出股数从不超过当日 sellable ---
                        assert!(
                            f.shares <= today_sellable + 1e-6,
                            "seed={seed} date={date} symbol={}: 卖出 {} 股超过 sellable {} 股（T+1 违反，最小复现：种子={seed}，日期={date}）",
                            f.symbol,
                            f.shares,
                            today_sellable
                        );
                        cash += f.shares * f.price - f.fee;
                        *shares.entry(f.symbol.clone()).or_insert(0.0) -= f.shares;
                        let s = sellable.entry(f.symbol.clone()).or_insert(0.0);
                        *s = (*s - f.shares).max(0.0);
                    }
                }
            }
        }

        // 日终解锁：跟引擎的步骤 2 完全一致——所有持仓 sellable = shares。
        for (symbol, sh) in &shares {
            sellable.insert(symbol.clone(), *sh);
        }

        // --- 不变量 a：每日 cash >= 0（用独立重放的 cash，不是引擎自己报的）---
        assert!(
            cash >= -1e-6,
            "seed={seed} date={date}: 独立重放得到的 cash={cash} < 0（最小复现：种子={seed}，日期={date}）"
        );

        // --- 不变量 b：cash 轨迹跟引擎自己的 cash_curve 逐日一致 ---
        let (engine_date, engine_cash) = out.cash_curve[i];
        assert_eq!(
            engine_date, date,
            "seed={seed}: cash_curve 第 {i} 条日期错位"
        );
        approx_eq(
            cash,
            engine_cash,
            &format!("seed={seed} date={date}: 独立重放 cash vs 引擎 cash_curve"),
        );

        // --- 不变量 c：equity == cash + Σ shares×close（本测试的合成数据没有
        //     停牌，每个标的当天必有 bar，不需要"缺口退化用最近收盘价"的兜底）---
        let mut position_value = 0.0;
        for (symbol, sh) in &shares {
            if sh.abs() < 1e-9 {
                continue;
            }
            let bar = market_data.bar_on(symbol, date).unwrap_or_else(|| {
                panic!("seed={seed} date={date} symbol={symbol}: 合成数据不应有停牌缺口")
            });
            position_value += sh * bar.close;
        }
        let reconstructed_equity = cash + position_value;
        let (equity_date, engine_equity) = out.equity_curve[i];
        assert_eq!(
            equity_date, date,
            "seed={seed}: equity_curve 第 {i} 条日期错位"
        );
        approx_eq(
            reconstructed_equity,
            engine_equity,
            &format!(
                "seed={seed} date={date}: 独立重放 equity(cash+持仓市值) vs 引擎 equity_curve"
            ),
        );
    }

    // 收尾核对：独立重放的期末持仓应该跟 `final_portfolio` 一致（份额层面）。
    for (symbol, pos) in &out.final_portfolio.positions {
        let reconstructed = shares.get(symbol).copied().unwrap_or(0.0);
        approx_eq(
            reconstructed,
            pos.shares,
            &format!("seed={seed} symbol={symbol}: 独立重放期末股数 vs final_portfolio"),
        );
    }
}

#[test]
fn accounting_invariants_hold_under_random_signals_for_all_fixed_seeds() {
    let n_days = 150;
    for &seed in &SEEDS {
        let market_data = synthetic_market(seed, n_days);
        check_accounting_invariants(seed, &market_data);
    }
}

/// M16 技术打磨 B5：随机信号与随机公司行为交织下，四条不变量依然成立——补上
/// M5.5 裁量#5 当时明确排除的部分（见模块文档）。
#[test]
fn accounting_invariants_hold_under_random_signals_with_corporate_events_for_all_fixed_seeds() {
    let n_days = 150;
    for &seed in &SEEDS {
        let market_data = synthetic_market_with_corporate_events(seed, n_days);
        // 防呆：这条测试存在的意义是"真的有公司行为参与"，如果某个种子恰好一个
        // 事件都没摇中，这条测试对那个种子就退化成跟另一条重复——用一个断言确保
        // 至少产生了几个事件，不是悄悄测了个寂寞。
        let total_events: usize = market_data
            .dates()
            .iter()
            .map(|&d| market_data.corporate_events_on(d).len())
            .sum();
        assert!(
            total_events > 0,
            "seed={seed}: 本种子一个公司行为事件都没摇中，跟不含事件的测试没有区分度（概率上不该发生，若发生请检查 synthetic_corporate_events 的掷骰逻辑）"
        );
        check_accounting_invariants(seed, &market_data);
    }
}

/// SPEC-M24-增量.md §9.3：sellable 恒等式 property 测试。§7 的架构不变量是"退出信号
/// 与常规再平衡信号共用完全相同的次日开盘撮合路径，引擎时序保证（日终解锁先于信号
/// 生成）使止损执行时 sellable 恒等于 shares"——可检验的形式是"`ExitOverlay` 产生的
/// 清仓订单永远不会触发 `InsufficientSellable` 拒单"（`ExitOverlay` 只对
/// `ctx.portfolio.positions` 里当前持仓的标的合成清零信号，而这个 `portfolio` 快照
/// 正是当天日终解锁之后的状态，`sellable` 此刻恒等于 `shares`，不可能出现"卖出量
/// 超过 sellable"的情况）。三类规则全部启用（`stop_loss_pct`/`trailing_stop_pct`/
/// `time_stop_days` 都设成较激进的阈值，最大化触发频率），叠加 20 个固定种子 ×
/// 随机信号策略，遍历全部 `Rejection`，断言里面一条 `InsufficientSellable` 都没有。
#[test]
fn exit_overlay_never_produces_insufficient_sellable_rejections_for_all_fixed_seeds() {
    let n_days = 150;
    let exit_cfg = ExitConfig {
        stop_loss_pct: Some(0.05),
        trailing_stop_pct: Some(0.05),
        time_stop_days: Some(5),
        exit_cooldown_days: 2,
        ..Default::default()
    };
    for &seed in &SEEDS {
        let market_data = synthetic_market(seed, n_days);
        let rules = Box::new(AShareRules::default());
        let cost = Box::new(AShareCost::default());
        let engine = Engine::new(&market_data, rules, cost, 2.0).with_exit_config(exit_cfg);
        let mut strategy = RandomSignalStrategy::new(seed);
        let out = engine.run(&mut strategy, 1_000_000.0);

        let bad: Vec<_> = out
            .rejections
            .iter()
            .filter(|r| r.reason_kind == RejectReason::InsufficientSellable)
            .collect();
        assert!(
            bad.is_empty(),
            "seed={seed}: ExitOverlay 触发的清仓信号不应产生 InsufficientSellable 拒单\
             （sellable 恒等式被违反，最小复现：种子={seed}）：{bad:?}"
        );
    }
}
