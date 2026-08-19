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
//! - 合成数据不含停牌/公司行为——两者各自已有专门的黄金测试覆盖（
//!   `crates/qb-engine/tests/golden.rs` 的停牌缺口/分红/送转场景），这里的目标是
//!   "随机交易信号下的通用账务守恒"，加入停牌/公司行为只会让独立重放模型本身变复杂、
//!   增大"测试自己写错"的风险，边际置信度提升有限，所以刻意排除，保持这条 property
//!   测试的可靠性。
//! - `EngineOutput` 新增 `cash_curve` 字段（跟 `equity_curve` 同序对齐的逐日现金
//!   快照）：这是本次打磨为了让不变量 a/b 可独立核验而新增的纯可观测量，不参与任何
//!   撮合/账务计算，`qb-cli`/`RunResult`/`report.json` 都不消费它，零回归。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{Bar, Ctx, Side, Signal, Strategy, Symbol};
use qb_engine::{AShareCost, AShareRules, Engine};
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

fn synthetic_market(seed: u64, n_days: usize) -> qb_data::MarketData {
    let start = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    let symbols = ["AAA", "BBB", "CCC"];
    let mut raw: BTreeMap<Symbol, Vec<Bar>> = BTreeMap::new();
    for (i, &s) in symbols.iter().enumerate() {
        // 每个标的用不同的子种子、不同的起始价，价格路径互不相关；日期轴由
        // `random_walk_bars` 内部纯日历推进决定，跟种子/价格无关，所以三个标的的
        // 日期序列必然完全一致（不会产生停牌缺口）——这是本测试刻意依赖的性质。
        let bars = qb_testkit::random_walk_bars(
            n_days,
            seed * 97 + i as u64 + 1,
            start,
            20.0 + i as f64 * 15.0,
        );
        raw.insert(Symbol::from(s), bars);
    }
    qb_data::MarketData::from_series(raw)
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

#[test]
fn accounting_invariants_hold_under_random_signals_for_all_fixed_seeds() {
    let n_days = 150;
    let initial_cash = 1_000_000.0;

    for &seed in &SEEDS {
        let market_data = synthetic_market(seed, n_days);
        let dates = market_data.dates().to_vec();

        let rules = Box::new(AShareRules::default());
        let cost = Box::new(AShareCost::default());
        let engine = Engine::new(&market_data, rules, cost, 2.0);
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
}
