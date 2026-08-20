//! SPEC-M24-增量.md §9.2/§9.4/§9.5/§9.6：止损/止盈退出插槽（`ExitOverlay`）的黄金/
//! 回归测试。全部用 `qb_testkit::ScriptedStrategy` 手工构造固定信号序列（不是真实
//! `qb-strategies` 策略）——SPEC 明确要求"不修改 qb-strategies 任何代码"，
//! `ExitOverlay` 对策略/选择器完全透明这条架构性质本身就应该能在**不引入真实选择器**
//! 的情况下被证明：一个持续广播"继续持有"信号的脚本化策略，跟一个因为
//! `min_hold_days`/`rank_buffer` 而"坚持不肯放手"的真实 `RankBufferSelector`，
//! 在 `ExitOverlay` 眼里没有任何区别——它只看 `Portfolio`/价格锚点，不看策略为什么
//! 发出这个信号。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{Bar, CorporateEvent, ExitEventKind, RejectReason, Side, Symbol};
use qb_engine::{AShareCost, AShareRules, Engine, ExitConfig};
use qb_testkit::ScriptedStrategy;

fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
}

fn bar(date: NaiveDate, open: f64, high: f64, low: f64, close: f64) -> Bar {
    Bar {
        date,
        open,
        high,
        low,
        close,
        volume: 100_000.0,
        amount: 1_000_000.0,
        adj_close: close,
    }
}

const EPS: f64 = 1e-6;

fn market_of(symbol: &Symbol, bars: Vec<Bar>) -> qb_data::MarketData {
    let mut raw: BTreeMap<Symbol, Vec<Bar>> = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    qb_data::MarketData::from_series(raw)
}

/// SPEC-M24-增量.md §9.2：前视回归——T 日（d3）触发、T+1（d4）跌停拒单
/// （`RejectReason::PriceLimit`）、T+2（d4 收盘再评估，d5 开盘）重发成功。
///
/// 手算价格路径见下方 bar 构造：d1 建仓信号 -> d2 开盘成交（entry_price=avg_cost=
/// 10.00）-> d3 低点跌破 stop_loss_pct=10%（low=8.50，跌幅 15%）触发，合成
/// target_weight=0 信号（策略这天沉默，由 `ExitOverlay` 自己追加，SPEC §4）-> d4
/// 开盘（相对 d3 收盘 9.00 跌 15% >= 9.9%）跌停拒单 -> d4 收盘 `ExitOverlay` 重新
/// 评估（AAA 仍然持仓，价格仍在触发线以下）再次合成清零信号（"每日重发"，不是
/// "条件翻转发一次"的一次性状态机）-> d5 开盘不再跌停，卖出成交，真正清仓。
#[test]
fn stop_loss_look_ahead_regression_t_plus_1_limit_down_reject_then_t_plus_2_reissue() {
    let symbol = Symbol::from("AAA");
    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 10.00, 10.00, 8.50, 9.00),
        bar(d(4), 7.65, 7.65, 7.50, 7.60),
        bar(d(5), 7.60, 7.60, 7.60, 7.60),
    ];
    let market_data = market_of(&symbol, bars);

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost {
        commission_bps: 0.0,
        min_commission: 0.0,
        stamp_bps: 0.0,
    });
    let mut strategy = ScriptedStrategy::single("buy-once", d(1), symbol.clone(), 0.9);
    let exit_cfg = ExitConfig {
        stop_loss_pct: Some(0.10),
        ..Default::default()
    };
    let engine = Engine::new(&market_data, rules, cost, 0.0).with_exit_config(exit_cfg);
    let out = engine.run(&mut strategy, 100_000.0);

    // --- T+1 跌停拒单：d4 开盘的 Sell 订单（由 d3 收盘触发生成）被 PriceLimit 拒单。
    let priced_limit_rejections: Vec<_> = out
        .rejections
        .iter()
        .filter(|r| r.reason_kind == RejectReason::PriceLimit && r.order.side == Side::Sell)
        .collect();
    assert_eq!(
        priced_limit_rejections.len(),
        1,
        "应该恰好有一次卖出跌停拒单: {:?}",
        out.rejections
    );
    assert_eq!(priced_limit_rejections[0].date, d(4));

    // --- ExitEvent：d3（首次触发）与 d4（每日重发，条件仍然成立）各一条 StopLoss。
    let stop_loss_events: Vec<_> = out
        .exit_events
        .iter()
        .filter(|e| e.kind == ExitEventKind::StopLoss)
        .collect();
    assert_eq!(
        stop_loss_events.len(),
        2,
        "应该有两条 StopLoss 记录（d3 首次触发 + d4 每日重发）: {:?}",
        out.exit_events
    );
    assert_eq!(stop_loss_events[0].date, d(3));
    assert_eq!(stop_loss_events[1].date, d(4));

    // --- T+2 重发成功：d5 开盘卖出成交，真正清仓。
    let sell_fills: Vec<_> = out.fills.iter().filter(|f| f.side == Side::Sell).collect();
    assert_eq!(sell_fills.len(), 1, "应该恰好卖出成交一次: {:?}", out.fills);
    assert_eq!(sell_fills[0].date, d(5));
    assert!(
        !out.final_portfolio.positions.contains_key(&symbol),
        "期末应该已经清仓"
    );
}

/// SPEC-M24-增量.md §9.4：冷静期解耦黄金测试——冷静期内即使"选择器"（这里用
/// `ScriptedStrategy` 模拟）持续把该标的重新广播为正权重信号，引擎层权重仍然被
/// `ExitOverlay` 强制为 0，直到冷静期结束才允许真正重新入场。全程不碰任何选择器
/// 内部状态（这里压根没有真实选择器）。
#[test]
fn exit_cooldown_overrides_selector_reentry_until_cooldown_expires() {
    let symbol = Symbol::from("AAA");
    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 10.00, 10.00, 8.00, 8.50),
        bar(d(4), 8.50, 8.50, 8.50, 8.50),
        bar(d(5), 8.50, 8.50, 8.50, 8.50),
        bar(d(6), 8.50, 8.50, 8.50, 8.50),
        bar(d(7), 8.50, 8.50, 8.50, 8.50),
        bar(d(8), 8.50, 8.50, 8.50, 8.50),
    ];
    let market_data = market_of(&symbol, bars);

    // 脚本："选择器"从 d4 起每天都想把 AAA 选回来（weight=0.9），一直到 d8。
    let mut schedule = vec![(
        d(1),
        vec![qb_core::Signal {
            symbol: symbol.clone(),
            target_weight: 0.9,
        }],
    )];
    for day in 4..=8u32 {
        schedule.push((
            d(day),
            vec![qb_core::Signal {
                symbol: symbol.clone(),
                target_weight: 0.9,
            }],
        ));
    }
    let mut strategy = ScriptedStrategy::new("persistent-reselect", schedule);

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost {
        commission_bps: 0.0,
        min_commission: 0.0,
        stamp_bps: 0.0,
    });
    let exit_cfg = ExitConfig {
        stop_loss_pct: Some(0.10),
        exit_cooldown_days: 3,
        ..Default::default()
    };
    let engine = Engine::new(&market_data, rules, cost, 0.0).with_exit_config(exit_cfg);
    let out = engine.run(&mut strategy, 100_000.0);

    let buy_fill_dates: Vec<NaiveDate> = out
        .fills
        .iter()
        .filter(|f| f.side == Side::Buy)
        .map(|f| f.date)
        .collect();
    assert_eq!(
        buy_fill_dates,
        vec![d(2), d(8)],
        "冷静期(d4~d6 enforced，来自 d3/d4/d5 收盘各一次覆盖)内 d5/d6/d7 不应有新的买入成交，\
         只有初始建仓(d2)和冷静期结束后的重新入场(d8)两次: {:?}",
        out.fills
    );

    let cooldown_events: Vec<_> = out
        .exit_events
        .iter()
        .filter(|e| e.kind == ExitEventKind::Cooldown)
        .collect();
    assert_eq!(
        cooldown_events.len(),
        3,
        "exit_cooldown_days=3，应该恰好覆盖 3 个交易日(d4,d5,d6)的重新选中信号: {:?}",
        out.exit_events
    );
    let cooldown_dates: Vec<NaiveDate> = cooldown_events.iter().map(|e| e.date).collect();
    assert_eq!(cooldown_dates, vec![d(4), d(5), d(6)]);
}

/// SPEC-M24-增量.md §9.5：`min_hold_days` 突破测试——即使策略/选择器（这里用
/// `ScriptedStrategy` 模拟"因为 min_hold_days 保护而坚持继续持有"的行为：连续多天
/// 广播非零权重）持续声称要继续持有该标的，止损条件一旦满足，`ExitOverlay` 依然
/// 照常执行清仓——插槽在选择器之后生效，结构上天然绕过 `min_hold_days`，不需要
/// 任何专门的特判代码，这里用测试锁定这条行为。
#[test]
fn stop_loss_executes_even_when_strategy_keeps_broadcasting_hold_signal() {
    let symbol = Symbol::from("AAA");
    let bars = vec![
        bar(d(1), 10.00, 10.00, 10.00, 10.00),
        bar(d(2), 10.00, 10.00, 10.00, 10.00),
        bar(d(3), 10.00, 10.00, 8.00, 8.50),
        bar(d(4), 8.50, 8.50, 8.50, 8.50),
    ];
    let market_data = market_of(&symbol, bars);

    // 脚本策略模拟"min_hold_days=20 强制继续持有"：每一天都广播 weight=0.9，
    // 即使 d3 已经跌破止损线——一个真实的 RankBufferSelector 在 min_hold_days
    // 保护期内也会做出跟这里一样的事：继续把该标的算进 winners、广播非零权重。
    // 数据只到 d4（卖出成交当天）为止，刻意不延伸到再之后——本测试要锁定的行为是
    // "止损照常执行"，不是"卖出后要不要重新入场"（那是 exit_cooldown_days 的职责，
    // 本测试没有配置冷静期，卖出当天的信号如果继续是正权重、之后确实会立刻被
    // 重新买回，属于另一条测试的职责范围，这里不检验、不依赖）。
    let schedule: Vec<(NaiveDate, Vec<qb_core::Signal>)> = (1..=4u32)
        .map(|day| {
            (
                d(day),
                vec![qb_core::Signal {
                    symbol: symbol.clone(),
                    target_weight: 0.9,
                }],
            )
        })
        .collect();
    let mut strategy = ScriptedStrategy::new("min-hold-forced-retention", schedule);

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost {
        commission_bps: 0.0,
        min_commission: 0.0,
        stamp_bps: 0.0,
    });
    let exit_cfg = ExitConfig {
        stop_loss_pct: Some(0.15),
        ..Default::default()
    };
    let engine = Engine::new(&market_data, rules, cost, 0.0).with_exit_config(exit_cfg);
    let out = engine.run(&mut strategy, 100_000.0);

    let sell_fills: Vec<_> = out.fills.iter().filter(|f| f.side == Side::Sell).collect();
    assert_eq!(
        sell_fills.len(),
        1,
        "策略持续广播 weight=0.9（模拟 min_hold_days 强制续持），止损仍应正常执行清仓: {:?}",
        out.fills
    );
    assert_eq!(sell_fills[0].date, d(4));
    assert!(
        !out.final_portfolio.positions.contains_key(&symbol),
        "止损应该突破策略的持续持有信号，期末不应再持有该标的"
    );
}

/// SPEC-M24-增量.md §9.6：除权日虚假触发防护回归测试。
///
/// d3 现金分红除权（`share_ratio=1.0`，原始价制度性跳空到 low=89.00，若不做任何
/// 防护，(entry_price=100 - 89.00)/100 = 11% >= stop_loss_pct=10% 会虚假触发）——
/// 断言 d3 当天不产生 `StopLoss` 事件（§2 选定实现：公司行为当日跳过评估）。
///
/// d5 送转（`share_ratio=2.0`），原始价腰斩到 low≈45.80；`entry_price`/
/// `highest_price` 锚点在送转当日同步除以 2（跟引擎自己对 `Position.avg_cost` 的
/// 处理完全同构）——d6（送转后的普通交易日，无公司行为）用同步后的锚点
/// （entry_price=50.00）评估，(50.00-45.80)/50.00=8.4% < 10%，不触发；如果锚点没有
/// 同步（仍是 100.00），(100.00-45.80)/100.00=54.2% 会永久性虚假触发。
#[test]
fn ex_dividend_gap_and_split_adjusted_anchor_do_not_produce_false_stop_loss_triggers() {
    let symbol = Symbol::from("AAA");
    let bars = vec![
        bar(d(1), 100.00, 100.00, 100.00, 100.00),
        bar(d(2), 100.00, 100.00, 100.00, 100.00),
        // d3：现金分红除权日，原始价跳空。
        bar(d(3), 92.00, 92.50, 89.00, 92.00),
        // d4：分红后的普通交易日，跌幅未达阈值。
        bar(d(4), 92.00, 92.00, 91.80, 92.00),
        // d5：送转除权日（share_ratio=2.0），原始价腰斩。
        bar(d(5), 46.00, 46.50, 44.50, 46.00),
        // d6：送转后的普通交易日。
        bar(d(6), 46.00, 46.00, 45.80, 46.00),
    ];
    let mut raw: BTreeMap<Symbol, Vec<Bar>> = BTreeMap::new();
    raw.insert(symbol.clone(), bars);
    let market_data = qb_data::MarketData::from_series(raw).with_corporate_events(vec![
        CorporateEvent {
            symbol: symbol.clone(),
            ex_date: d(3),
            cash_per_share: 8.0,
            share_ratio: 1.0,
        },
        CorporateEvent {
            symbol: symbol.clone(),
            ex_date: d(5),
            cash_per_share: 0.0,
            share_ratio: 2.0,
        },
    ]);

    let rules = Box::new(AShareRules::default());
    let cost = Box::new(AShareCost {
        commission_bps: 0.0,
        min_commission: 0.0,
        stamp_bps: 0.0,
    });
    let mut strategy =
        ScriptedStrategy::single("buy-and-hold-through-events", d(1), symbol.clone(), 0.9);
    let exit_cfg = ExitConfig {
        stop_loss_pct: Some(0.10),
        ..Default::default()
    };
    let engine = Engine::new(&market_data, rules, cost, 0.0).with_exit_config(exit_cfg);
    let out = engine.run(&mut strategy, 100_000.0);

    let stop_loss_dates: Vec<NaiveDate> = out
        .exit_events
        .iter()
        .filter(|e| e.kind == ExitEventKind::StopLoss)
        .map(|e| e.date)
        .collect();
    assert!(
        stop_loss_dates.is_empty(),
        "除权/送转当日应该跳过评估、送转后锚点应同步缩放，全程不应产生虚假 StopLoss 触发: {stop_loss_dates:?}"
    );
    assert!(
        out.final_portfolio
            .positions
            .get(&symbol)
            .is_some_and(|p| p.shares > EPS),
        "全程不应被虚假触发清仓，期末应仍持有该标的"
    );
}
