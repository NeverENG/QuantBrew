//! qb-testkit：合成数据 builder + 黄金样例基础设施（SPEC §1）。
//!
//! 仅被其他 crate 以 dev-dependency 引用（本 crate 自身只依赖 qb-core + chrono + csv，
//! 不依赖 qb-engine/qb-strategies，避免循环依赖）。
//!
//! 内容：
//! - `Lcg`：固定种子的线性同余伪随机数生成器（不引入 `rand`，满足 SPEC §0.5 依赖白名单）。
//! - `random_walk_bars` / `random_walk_series`：确定性合成行情，供端到端测试与 SMA 数值测试使用。
//! - `write_bars_csv`：把合成 bar 写成符合 qb-data 契约（SPEC §2）的 CSV 文件。
//! - `ScriptedStrategy`：按固定日期→信号列表回放的策略，供 qb-engine 黄金测试使用固定信号序列
//!   （SPEC §8.2 第 2 条要求"手工构造...固定信号序列"）。

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{Datelike, NaiveDate, Weekday};
use qb_core::{Bar, Ctx, Signal, Strategy, Symbol};

/// 线性同余生成器（LCG），使用与 Numerical Recipes 相同的经典常数。
/// 纯确定性：同种子产生同序列，不涉及系统时钟/操作系统熵源。
pub struct Lcg {
    state: u64,
}

impl Lcg {
    pub fn new(seed: u64) -> Self {
        Lcg { state: seed }
    }

    /// 下一个 64 位伪随机整数。
    pub fn next_u64(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.state
    }

    /// 下一个 [0, 1) 区间的浮点数。
    pub fn next_f64(&mut self) -> f64 {
        // 取高 53 位作为尾数，得到均匀分布于 [0,1) 的双精度浮点数。
        ((self.next_u64() >> 11) as f64) * (1.0 / (1u64 << 53) as f64)
    }
}

fn next_business_day(d: NaiveDate) -> NaiveDate {
    let mut nd = d.succ_opt().expect("date overflow");
    while nd.weekday() == Weekday::Sat || nd.weekday() == Weekday::Sun {
        nd = nd.succ_opt().expect("date overflow");
    }
    nd
}

/// 生成一段确定性随机游走的收盘价序列（用于 SMA 数值一致性测试，参见 qb-strategies）。
pub fn random_walk_series(n: usize, seed: u64, start_price: f64) -> Vec<f64> {
    let mut rng = Lcg::new(seed);
    let mut price = start_price;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let drift = (rng.next_f64() - 0.5) * 0.02; // ±1% 单日波动
        price = (price * (1.0 + drift)).max(0.01);
        out.push(price);
    }
    out
}

/// 生成一段确定性随机游走的合成日线 bar 序列（跳过周末，交易日历近似真实）。
pub fn random_walk_bars(n: usize, seed: u64, start_date: NaiveDate, start_price: f64) -> Vec<Bar> {
    let mut rng = Lcg::new(seed);
    let mut price = start_price;
    let mut date = start_date;
    let mut bars = Vec::with_capacity(n);
    for i in 0..n {
        let drift = (rng.next_f64() - 0.5) * 0.02;
        let open = price;
        let close = (open * (1.0 + drift)).max(0.01);
        let hi_extra = rng.next_f64() * 0.005;
        let lo_extra = rng.next_f64() * 0.005;
        let high = open.max(close) * (1.0 + hi_extra);
        let low = (open.min(close) * (1.0 - lo_extra)).max(0.01);
        let volume = 1_000_000.0 + rng.next_f64() * 1_000_000.0;
        let amount = volume * (open + close) / 2.0;
        bars.push(Bar {
            date,
            open,
            high,
            low,
            close,
            volume,
            amount,
            // SPEC-M2 v2 schema：adj_close 直存复权收盘价。这个通用随机游走生成器不模拟
            // 公司行为（adj_close 恒等于 close），需要分红/送转场景的测试自行构造
            // Bar/CorporateEvent（见 qb-engine 的黄金测试与 qb-data 的事件加载单测）。
            adj_close: close,
        });
        price = close;
        if i + 1 < n {
            date = next_business_day(date);
        }
    }
    bars
}

/// 把 bar 序列写成 qb-data v2 契约的 CSV 文件
/// （表头 `date,open,high,low,close,volume,amount,adj_close`，SPEC-M2-增量.md v2 §1.1）。
pub fn write_bars_csv(path: &Path, bars: &[Bar]) -> std::io::Result<()> {
    let mut wtr = csv::Writer::from_path(path)?;
    wtr.write_record([
        "date",
        "open",
        "high",
        "low",
        "close",
        "volume",
        "amount",
        "adj_close",
    ])?;
    for b in bars {
        wtr.write_record([
            b.date.format("%Y-%m-%d").to_string(),
            format!("{}", b.open),
            format!("{}", b.high),
            format!("{}", b.low),
            format!("{}", b.close),
            format!("{}", b.volume),
            format!("{}", b.amount),
            format!("{}", b.adj_close),
        ])?;
    }
    wtr.flush()?;
    Ok(())
}

/// 把公司行为事件写成 qb-data v2 契约的事件 CSV 文件
/// （表头 `ex_date,cash_per_share,share_ratio`，SPEC-M2-增量.md v2 §1.2）。
/// 空事件列表也会写出只有表头的文件（契约要求"无事件的品种给只有表头的空文件"）。
pub fn write_events_csv(path: &Path, events: &[qb_core::CorporateEvent]) -> std::io::Result<()> {
    let mut wtr = csv::Writer::from_path(path)?;
    wtr.write_record(["ex_date", "cash_per_share", "share_ratio"])?;
    for ev in events {
        wtr.write_record([
            ev.ex_date.format("%Y-%m-%d").to_string(),
            format!("{}", ev.cash_per_share),
            format!("{}", ev.share_ratio),
        ])?;
    }
    wtr.flush()?;
    Ok(())
}

/// 按固定"日期 -> 信号列表"回放的策略。用于 qb-engine 黄金测试注入手工构造的固定信号序列，
/// 避免真实策略（如 SmaCross）的内部状态影响黄金测试的可手算性。
pub struct ScriptedStrategy {
    name: String,
    schedule: BTreeMap<NaiveDate, Vec<Signal>>,
}

impl ScriptedStrategy {
    pub fn new(name: impl Into<String>, schedule: Vec<(NaiveDate, Vec<Signal>)>) -> Self {
        ScriptedStrategy {
            name: name.into(),
            schedule: schedule.into_iter().collect(),
        }
    }

    pub fn single(
        name: impl Into<String>,
        date: NaiveDate,
        symbol: Symbol,
        target_weight: f64,
    ) -> Self {
        Self::new(
            name,
            vec![(
                date,
                vec![Signal {
                    symbol,
                    target_weight,
                }],
            )],
        )
    }
}

impl Strategy for ScriptedStrategy {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal> {
        self.schedule.get(&ctx.date).cloned().unwrap_or_default()
    }

    fn name(&self) -> &str {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcg_is_deterministic() {
        let mut a = Lcg::new(42);
        let mut b = Lcg::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn lcg_f64_in_unit_range() {
        let mut rng = Lcg::new(7);
        for _ in 0..1000 {
            let x = rng.next_f64();
            assert!((0.0..1.0).contains(&x));
        }
    }

    #[test]
    fn random_walk_bars_quality_check_ok() {
        let bars = random_walk_bars(50, 1, NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(), 10.0);
        assert_eq!(bars.len(), 50);
        let mut prev_date = None;
        for b in &bars {
            assert!(b.low <= b.open && b.open <= b.high);
            assert!(b.low <= b.close && b.close <= b.high);
            assert!(b.volume > 0.0);
            if let Some(pd) = prev_date {
                assert!(b.date > pd);
            }
            prev_date = Some(b.date);
        }
    }
}
