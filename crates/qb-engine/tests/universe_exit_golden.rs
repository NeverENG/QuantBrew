//! SPEC-M26-增量.md §3/§8 阶段2：强制清算插槽（`UniverseExitOverlay`）的黄金/回归测试。
//! 跟 `exit_golden.rs` 同一种风格——尽量用 `qb_testkit::ScriptedStrategy` 手工构造固定
//! 信号序列（可手算），只有"个体预热天然成立"（测试 3）需要证明的是 `qb-strategies`
//! 真实策略代码零改动这条契约，才引入真实 `CsMomentum`。
//!
//! 五组测试覆盖 SPEC §8 阶段2验收锚点：
//! 1. 退市前正常 / 退出日强制清算 / 清算后不可见不参与权重（含永久拦截重入）。
//! 2. 停牌反假阳性：复刻 000858 场景（96 日无 bar 后复牌、无退出标记）。
//! 3. 中途上市个体预热天然成立（真实 `CsMomentum`，`UniverseExitOverlay` 装配存在但
//!    跟这两个标的无关，证明"装配存在"本身不干扰既有个体预热行为）。
//! 4. 清算后公司行动安全忽略。
//! 5. 确定性双跑。

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use qb_core::{Bar, CorporateEvent, RejectReason, Side, Signal, Symbol, UniverseExitEventKind};
use qb_engine::{AShareCost, AShareRules, Engine};
use qb_strategies::{CsMomentum, SizingSpec};
use qb_testkit::ScriptedStrategy;

fn d(offset: i64) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 1, 1).unwrap() + chrono::Duration::days(offset)
}

fn bar(date: NaiveDate, close: f64) -> Bar {
    Bar {
        date,
        open: close,
        high: close,
        low: close,
        close,
        volume: 100_000.0,
        amount: close * 100_000.0,
        adj_close: close,
    }
}

const EPS: f64 = 1e-6;

/// 通用装配：多标的 + 可选退出日表。`zero_cost_rules_and_cost` 复用同一份"零费率/
/// 零滑点"装配（跟 `exit_golden.rs` 同样的裁量：本文件的测试都不关心费用/滑点数值，
/// 只关心事件/成交发生与否，用零费率让手算更简单）。
fn market_of(
    raw: BTreeMap<Symbol, Vec<Bar>>,
    exit_dates: BTreeMap<Symbol, NaiveDate>,
) -> qb_data::MarketData {
    qb_data::MarketData::from_series(raw).with_exit_dates(exit_dates)
}

fn zero_cost() -> (Box<AShareRules>, Box<AShareCost>) {
    (
        Box::new(AShareRules::default()),
        Box::new(AShareCost {
            commission_bps: 0.0,
            min_commission: 0.0,
            stamp_bps: 0.0,
        }),
    )
}

/// 测试 1：退市前正常交易、退出日（d5）强制清算、清算后即使策略持续想买回来也永久
/// 拦截——同一份回测里手算区分 `ForcedLiquidation`（d5 一次：真实推动清仓）和
/// `ReEntryBlocked`（d6/d7/d8 各一次：清仓之后每天拦截一次重新买入尝试）两种事件。
#[test]
fn forced_liquidation_on_exit_day_then_permanent_re_entry_block() {
    let aaa = Symbol::from("AAA");
    // 全程平价 10.0：没有涨跌停/滑点噪声，撮合股数是干净的整百手数，方便手算。
    let bars: Vec<Bar> = (0..=8).map(|i| bar(d(i), 10.0)).collect();
    let market_data = market_of(
        BTreeMap::from([(aaa.clone(), bars)]),
        BTreeMap::from([(aaa.clone(), d(5))]),
    );

    // 脚本策略：从 d0 起每天都想把 AAA 买到/维持在 weight=0.9（模拟一个"一直想持有"
    // 的策略，即使标的已经退出也不放弃）——这正是要证明"永久拦截"必须生效的场景，
    // 不是策略自己知道退出了、主动不买。
    let schedule: Vec<(NaiveDate, Vec<Signal>)> = (0..=8)
        .map(|i| {
            (
                d(i),
                vec![Signal {
                    symbol: aaa.clone(),
                    target_weight: 0.9,
                }],
            )
        })
        .collect();
    let mut strategy = ScriptedStrategy::new("persistent-buyer", schedule);

    let (rules, cost) = zero_cost();
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 100_000.0);

    // --- d0 信号 -> d1 开盘建仓；d2~d4（退出日之前）没有任何 UniverseExitEvent。
    let buy_fills: Vec<_> = out.fills.iter().filter(|f| f.side == Side::Buy).collect();
    assert_eq!(
        buy_fills.len(),
        1,
        "全程应只买入一次（d1 建仓）: {:?}",
        out.fills
    );
    assert_eq!(buy_fills[0].date, d(1));

    let forced: Vec<_> = out
        .universe_exit_events
        .iter()
        .filter(|e| e.kind == UniverseExitEventKind::ForcedLiquidation)
        .collect();
    assert_eq!(
        forced.len(),
        1,
        "应恰好一次 ForcedLiquidation（d5 触发清仓）: {:?}",
        out.universe_exit_events
    );
    assert_eq!(forced[0].date, d(5));
    assert_eq!(forced[0].symbol, aaa);

    // --- d5 覆盖为 0 -> d6 开盘卖出，真正清仓。
    let sell_fills: Vec<_> = out.fills.iter().filter(|f| f.side == Side::Sell).collect();
    assert_eq!(
        sell_fills.len(),
        1,
        "应恰好卖出一次（d6 清仓成交）: {:?}",
        out.fills
    );
    assert_eq!(sell_fills[0].date, d(6));
    assert!(
        !out.final_portfolio.positions.contains_key(&aaa),
        "期末不应再持有已退出标的"
    );

    // --- d6~d8：已清仓、策略仍然每天广播 weight=0.9，三天都应被拦截为 ReEntryBlocked，
    //     且不应再产生任何新的 Buy 成交（"清算后不可见不参与权重"）。
    let blocked: Vec<_> = out
        .universe_exit_events
        .iter()
        .filter(|e| e.kind == UniverseExitEventKind::ReEntryBlocked)
        .collect();
    assert_eq!(
        blocked.len(),
        3,
        "d6/d7/d8 三天每天都应拦截一次重新买入尝试: {:?}",
        out.universe_exit_events
    );
    let blocked_dates: Vec<NaiveDate> = blocked.iter().map(|e| e.date).collect();
    assert_eq!(blocked_dates, vec![d(6), d(7), d(8)]);
    assert_eq!(
        buy_fills.len(),
        1,
        "永久冷静期内不应再有任何一次买入成交（清算后不参与权重）"
    );
}

/// 测试 2：停牌反假阳性——复刻 000858 96 日无 bar 后复牌的真实案例。AAA 中途消失
/// 96 天再复牌，全程**没有**任何显式退出记录（`exit_dates` 里压根没有 AAA 这个
/// key——只放一个跟本场景无关的哑标的，保证 `UniverseExitOverlay` 真的被装配、
/// 参与责任链，而不是因为 `exit_dates` 整体为空被跳过装配，让"零推断"这条断言
/// 失去意义）。BBB 全程连续有 bar，充当"让全局日期轴在缺口期间继续推进"的填充标的
/// （`MarketData::dates()` 是全部标的日期的并集）。
#[test]
fn halted_symbol_96_day_gap_is_not_inferred_as_delisting() {
    let aaa = Symbol::from("AAA");
    let bbb = Symbol::from("BBB");
    let dummy = Symbol::from("ZZZ"); // 跟 AAA/BBB 都无关的哑标的，只为让 exit_dates 非空。

    // AAA：d0..d9（10 天）正常交易，d10..d105（96 天）停牌无 bar，d106..d115 复牌。
    let mut aaa_bars: Vec<Bar> = (0..=9).map(|i| bar(d(i), 10.0)).collect();
    aaa_bars.extend((106..=115).map(|i| bar(d(i), 10.0)));
    assert_eq!((106 - 10), 96, "缺口天数必须恰好 96 天（复刻 000858 场景）");

    // BBB：d0..d115 全程连续，撑起全局日期轴（策略全程不碰它）。
    let bbb_bars: Vec<Bar> = (0..=115).map(|i| bar(d(i), 20.0)).collect();

    let market_data = market_of(
        BTreeMap::from([(aaa.clone(), aaa_bars), (bbb.clone(), bbb_bars)]),
        BTreeMap::from([(dummy, d(9999))]), // 永不触发，纯粹让 exit_dates 非空。
    );

    // 脚本：d0 建仓 AAA(weight=0.9)；d9（停牌前最后一天有 bar）尝试加仓到 0.95（会在
    // d10 因为无 bar 触发既有 Halt 拒单机制——这条既有行为必须原样保留，不受
    // `UniverseExitOverlay` 影响）；复牌后 d106 发出清仓信号，验证停牌结束后交易
    // 恢复正常。
    let schedule = vec![
        (
            d(0),
            vec![Signal {
                symbol: aaa.clone(),
                target_weight: 0.9,
            }],
        ),
        (
            d(9),
            vec![Signal {
                symbol: aaa.clone(),
                target_weight: 0.95,
            }],
        ),
        (
            d(106),
            vec![Signal {
                symbol: aaa.clone(),
                target_weight: 0.0,
            }],
        ),
    ];
    let mut strategy = ScriptedStrategy::new("halt-gap-script", schedule);

    let (rules, cost) = zero_cost();
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 1_000_000.0);

    // --- 核心断言：全程零 UniverseExitEvent——96 天无 bar 不应被推断成任何形式的
    //     强制清算/拦截重入，`UniverseExitOverlay` 确实在责任链里（exit_dates 非空）
    //     但对 AAA/BBB 都没有任何显式退出记录，理应保持完全沉默。
    assert!(
        out.universe_exit_events.is_empty(),
        "96 天无 bar 不应产生任何 UniverseExitEvent（禁止隐式推断）: {:?}",
        out.universe_exit_events
    );

    // --- 既有行为不变：d9 加仓信号在 d10（无 bar）应仍然按既有机制 Halt 拒单。
    let halt_rejections: Vec<_> = out
        .rejections
        .iter()
        .filter(|r| r.reason_kind == RejectReason::Halt && r.order.symbol == aaa)
        .collect();
    assert_eq!(
        halt_rejections.len(),
        1,
        "d9 的加仓信号在 d10 应因无 bar 被既有 Halt 机制拒单，不受本插槽影响: {:?}",
        out.rejections
    );
    assert_eq!(halt_rejections[0].date, d(10));

    // --- 持仓在整个缺口期间保持不变（唯一一次成交是 d1 的建仓；d10 加仓被拒不影响
    //     持仓；缺口期间没有任何针对 AAA 的强制操作）。
    let aaa_buy_fills: Vec<_> = out
        .fills
        .iter()
        .filter(|f| f.symbol == aaa && f.side == Side::Buy)
        .collect();
    assert_eq!(
        aaa_buy_fills.len(),
        1,
        "缺口前后不应有除 d1 建仓外的任何买入成交: {:?}",
        aaa_buy_fills
    );
    assert_eq!(aaa_buy_fills[0].date, d(1));

    // --- 复牌后交易恢复正常：d106 清仓信号在 d107（复牌后确有 bar）正常卖出成交。
    let aaa_sell_fills: Vec<_> = out
        .fills
        .iter()
        .filter(|f| f.symbol == aaa && f.side == Side::Sell)
        .collect();
    assert_eq!(
        aaa_sell_fills.len(),
        1,
        "复牌后应恢复正常 T+1 交易，d106 信号应在 d107 正常卖出成交: {:?}",
        aaa_sell_fills
    );
    assert_eq!(aaa_sell_fills[0].date, d(107));
    assert!(
        !out.final_portfolio.positions.contains_key(&aaa),
        "期末应已正常清仓"
    );
}

/// 测试 3：中途上市个体预热天然成立（SPEC §6）——用真实 `CsMomentum`（不是
/// `ScriptedStrategy`），证明"策略层零改动"这条设计声明在 `UniverseExitOverlay`
/// 真实装配存在（`exit_dates` 非空，只是跟 OLD/NEW 都无关）的情况下依然成立：
/// 新股 NEW 直到自己积累够 `lookback` 要求的历史点数之前，天然不参与排名/不被买入
/// ——不需要引擎/策略任何特判，这是 `ctx.bars.keys()` 天然候选集机制的自然结果。
#[test]
fn newly_listed_symbol_individual_warmup_is_unaffected_by_universe_exit_overlay() {
    let old = Symbol::from("OLD");
    let new = Symbol::from("NEW");
    let dummy = Symbol::from("ZZZ");

    // OLD：全程平价 10.0（动量恒为 0），d0 起持续存在。
    let old_bars: Vec<Bar> = (0..=14).map(|i| bar(d(i), 10.0)).collect();
    // NEW：d5 才首次挂牌，之后每天上涨（动量明显为正）——一旦有了自己的 3 个历史点
    // （lookback=2，MIN_LOOKBACK，需要 t/t-1/t-2 共 3 点），动量分会明显超过 OLD。
    let new_bars: Vec<Bar> = (5..=14)
        .map(|i| bar(d(i), 10.0 + 0.5 * (i - 5) as f64))
        .collect();

    let market_data = market_of(
        BTreeMap::from([(old.clone(), old_bars), (new.clone(), new_bars)]),
        BTreeMap::from([(dummy, d(9999))]), // 跟 OLD/NEW 都无关，只为让 overlay 真的被装配。
    );

    // lookback=2(MIN_LOOKBACK,需3点)/top_k=1/rebalance_days=1(每天都是再平衡日，专注
    // 测试历史充足性本身，跟 qb-strategies 既有测试 `no_signal_before_history_is_full`
    // 同一个裁量)/weight=0.9。
    let mut strategy = CsMomentum::new(2, 1, 1, 0.9, 0, 0, SizingSpec::default()).unwrap();

    let (rules, cost) = zero_cost();
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 1_000_000.0);

    assert!(
        out.universe_exit_events.is_empty(),
        "OLD/NEW 都未在 exit_dates 里，全程不应产生任何 UniverseExitEvent: {:?}",
        out.universe_exit_events
    );

    // NEW 首次挂牌 d5，自己的第 3 个历史点在 d7（d5=1st, d6=2nd, d7=3rd）—— d7 收盘
    // 才第一次有资格参与排名，当天动量明显跑赢恒定的 OLD，top_k=1 应该选中 NEW，
    // d8 开盘买入。d7 之前（含 d7 之前的每一天）NEW 都不应该有任何买入成交。
    // NEW 价格持续上涨，权益也跟着膨胀，`target_weight=0.9` 在 d8 之后的每个再平衡日
    // 都会因为权益变化而产生小额追加买入——这条曲线跟"个体预热"这个断言无关（那是
    // `sizing`/再平衡本身的既有行为），这里只关心"第一次买入发生在哪天"。
    let new_buy_fills: Vec<_> = out
        .fills
        .iter()
        .filter(|f| f.symbol == new && f.side == Side::Buy)
        .collect();
    assert!(
        !new_buy_fills.is_empty(),
        "NEW 积累够历史后应该被买入: {:?}",
        new_buy_fills
    );
    assert!(
        new_buy_fills.iter().all(|f| f.date >= d(8)),
        "NEW 在自己历史积累够之前(d8 之前)不应有任何买入成交: {:?}",
        new_buy_fills
    );
    assert_eq!(
        new_buy_fills[0].date,
        d(8),
        "NEW 应在自己第 3 个历史点(d7)之后的下一个交易日(d8)才第一次被买入，\
         证明个体预热天然成立、未被 UniverseExitOverlay 的存在打断"
    );
}

/// 测试 4：清算后公司行动安全忽略——AAA 在 d5 被强制清算（d6 清仓成交）之后，
/// d10 才生效的现金分红事件不应对已经不存在的持仓产生任何账务影响（既有 `Engine::run`
/// 步骤 0 的 `let Some(pos) = portfolio.positions.get_mut(&ev.symbol) else { continue; }`
/// 天然处理这件事——这里只是验证"跟 UniverseExitOverlay 组合起来"这条路径确实
/// 安全，不产生任何 panic/幽灵记录）。
#[test]
fn corporate_action_after_forced_liquidation_is_safely_ignored() {
    let aaa = Symbol::from("AAA");
    let bars: Vec<Bar> = (0..=12).map(|i| bar(d(i), 10.0)).collect();
    let market_data = qb_data::MarketData::from_series(BTreeMap::from([(aaa.clone(), bars)]))
        .with_exit_dates(BTreeMap::from([(aaa.clone(), d(5))]))
        .with_corporate_events(vec![CorporateEvent {
            symbol: aaa.clone(),
            ex_date: d(10),
            cash_per_share: 1.0,
            share_ratio: 1.0,
        }]);

    let schedule = vec![(
        d(0),
        vec![Signal {
            symbol: aaa.clone(),
            target_weight: 0.9,
        }],
    )];
    let mut strategy = ScriptedStrategy::new("buy-once-then-exit", schedule);

    let (rules, cost) = zero_cost();
    let engine = Engine::new(&market_data, rules, cost, 0.0);
    let out = engine.run(&mut strategy, 100_000.0);

    // --- 前置确认：清算确实发生了（d5 触发，d6 清仓）。
    assert!(
        !out.final_portfolio.positions.contains_key(&aaa),
        "前置条件：期末不应持有 AAA（已被强制清算）"
    );
    let sell_fills: Vec<_> = out.fills.iter().filter(|f| f.side == Side::Sell).collect();
    assert_eq!(sell_fills.len(), 1);
    assert_eq!(sell_fills[0].date, d(6));

    // --- 核心断言：d10 的公司行动没有产生任何记录——既有逻辑发现"没有持仓"直接
    //     `continue`，不生成 `CorporateEventRecord`，不悄悄凭空产生现金。
    assert!(
        out.corporate_events.is_empty(),
        "清算之后已无持仓，d10 的公司行动应被安全忽略，不产生任何记录: {:?}",
        out.corporate_events
    );

    // --- 期末现金应恰好等于"卖出 900 股 * 10.0 元 = 9000 元" + 未动用的现金
    //     （100000 - 9000(d1 买入) = 91000，再加 d6 卖出 900*10=9000 现金 = 100000，
    //     零费率场景下应该精确回到初始资金，公司行动分红没有偷偷加进来）。
    let final_cash = out.final_portfolio.cash;
    assert!(
        (final_cash - 100_000.0).abs() < EPS,
        "零费率场景下期末现金应精确回到初始资金 100000（分红未被错误计入）：{final_cash}"
    );
}

/// 测试 5：确定性双跑——同一份 `MarketData`（含非空 `exit_dates`）跑两次，
/// `EngineOutput` 里跟 `UniverseExitOverlay` 相关的全部可观测量必须逐项相等
/// （SPEC §0.2 确定性红线：两次跑同一份配置必须逐字节相同）。
#[test]
fn universe_exit_overlay_is_deterministic_across_two_runs() {
    let aaa = Symbol::from("AAA");
    let bbb = Symbol::from("BBB");
    let mut raw = BTreeMap::new();
    raw.insert(
        aaa.clone(),
        (0..=8).map(|i| bar(d(i), 10.0)).collect::<Vec<_>>(),
    );
    raw.insert(
        bbb.clone(),
        (0..=8).map(|i| bar(d(i), 15.0)).collect::<Vec<_>>(),
    );
    let exit_dates = BTreeMap::from([(aaa.clone(), d(4)), (bbb.clone(), d(6))]);
    let market_data = market_of(raw, exit_dates);

    let schedule: Vec<(NaiveDate, Vec<Signal>)> = (0..=8)
        .map(|i| {
            (
                d(i),
                vec![
                    Signal {
                        symbol: aaa.clone(),
                        target_weight: 0.45,
                    },
                    Signal {
                        symbol: bbb.clone(),
                        target_weight: 0.45,
                    },
                ],
            )
        })
        .collect();

    let run_once = |schedule: Vec<(NaiveDate, Vec<Signal>)>| {
        let mut strategy = ScriptedStrategy::new("two-symbol-persistent", schedule);
        let (rules, cost) = zero_cost();
        let engine = Engine::new(&market_data, rules, cost, 0.0);
        engine.run(&mut strategy, 200_000.0)
    };

    let out1 = run_once(schedule.clone());
    let out2 = run_once(schedule);

    assert_eq!(
        out1.universe_exit_events, out2.universe_exit_events,
        "两次跑的 UniverseExitEvent 序列必须逐项相同"
    );
    assert!(
        !out1.universe_exit_events.is_empty(),
        "前置条件：本场景应该真的产生过强制清算事件，否则本测试没有测到目标场景"
    );
    assert_eq!(out1.fills, out2.fills, "两次跑的成交序列必须逐项相同");
    assert_eq!(out1.rejections, out2.rejections);
    assert_eq!(out1.equity_curve, out2.equity_curve);
    assert_eq!(out1.final_portfolio, out2.final_portfolio);

    // 双跑一致性之外，顺带确认两个标的确实各自都触发过强制清算（覆盖"多标的各自
    // 独立退出日"这条路径）。
    let exited_symbols: BTreeSet<Symbol> = out1
        .universe_exit_events
        .iter()
        .map(|e| e.symbol.clone())
        .collect();
    assert_eq!(exited_symbols, BTreeSet::from([aaa, bbb]));
}
