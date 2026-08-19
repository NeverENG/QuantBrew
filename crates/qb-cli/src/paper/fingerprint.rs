//! 数据指纹（SPEC-M6-增量.md §2）：`quantbrew paper step` 用来判断"台账某个历史日期
//! 对应的底层数据是否被改动过"——如果指纹不变，重跑那一天理应得到逐字节相同的账户
//! 状态（确定性内核的直接推论）；指纹变了，说明底层 CSV 在 `date <= 该日` 的范围内
//! 被修改过（比如上游复权修正），这是允许 `--rebase` 的唯一合法理由。
//!
//! 累积式定义：`fingerprint(d)` 覆盖 `[inception, d]` 闭区间内**全部**已配置标的的
//! bar + 公司行为事件——不是"只哈希 d 当天那一行"。这样设计是因为：往 CSV 末尾追加
//! 未来日期的新行（`daily_update.py` 的正常增量更新）**不会**改变任何 `d <= 追加点`
//! 的指纹（追加的行日期都在 d 之后，被 `date <= d` 的过滤器挡在外面），历史台账不会
//! 因为"今天有新数据"而被误判成"分歧"；但如果某一天回头修改了 `d` 当天或更早的某一行
//! （历史数据被订正），`fingerprint(d)` 以及所有 `>= d` 的日期的指纹都会连带改变——
//! 恰好是"从被修改的那天起，往后全部需要重新对账"的语义。
//!
//! 不引入哈希 crate（workspace 里没有 sha2/blake3/twox-hash 依赖，见 Cargo.toml）：
//! 手写 FNV-1a 64 位，足够检测"内容变了没有"这个用途，不需要密码学强度。

use std::collections::BTreeSet;

use chrono::NaiveDate;
use qb_core::Symbol;
use qb_data::MarketData;

/// FNV-1a 64 位（`offset_basis`/`prime` 是该算法的标准常量，不是任意选的）。
struct Fnv1a(u64);

impl Fnv1a {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn new() -> Self {
        Fnv1a(Self::OFFSET_BASIS)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn write_f64(&mut self, x: f64) {
        // `to_bits()` 而不是 `format!("{x}")`：不依赖浮点 Display 的舍入/格式规则
        // （那是给人看的，不保证是这个值的唯一字节表示），直接哈希 IEEE-754 位模式。
        self.write(&x.to_bits().to_le_bytes());
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// 计算 `[inception, as_of]`（由调用方通过 `market_data` 已经是切片后的数据保证上界，
/// 这里只再显式按 `<= as_of` 过滤一次防御性重复）区间内，`symbols`（配置里的标的全集，
/// 不是"当天恰好有 bar 的那几个"——标的池本身增减也要能改变指纹，见模块文档）+
/// 全部 bar 字段 + 全部公司行为事件字段的累积指纹。
///
/// 确定性：`market_data.bars_on(date)` 返回 `BTreeMap`（按 Symbol 排序遍历），
/// `market_data.dates()` 本身升序；`symbols` 调用方传入前先排好序（`BTreeSet`），
/// 所以整个哈希过程的字节序列在"同一份数据"下总是同一个顺序，不依赖任何 Hash 迭代序。
pub fn compute_fingerprint(
    market_data: &MarketData,
    symbols: &BTreeSet<Symbol>,
    as_of: NaiveDate,
) -> String {
    let mut h = Fnv1a::new();

    // 标的全集（不是逐日出现的标的）：换标的池要能改变指纹。
    for s in symbols {
        h.write(s.0.as_bytes());
        h.write(b"\0");
    }

    for &date in market_data.dates().iter().filter(|d| **d <= as_of) {
        h.write(date.to_string().as_bytes());
        for (symbol, bar) in market_data.bars_on(date) {
            h.write(symbol.0.as_bytes());
            h.write_f64(bar.open);
            h.write_f64(bar.high);
            h.write_f64(bar.low);
            h.write_f64(bar.close);
            h.write_f64(bar.volume);
            h.write_f64(bar.amount);
            h.write_f64(bar.adj_close);
        }
        for ev in market_data.corporate_events_on(date) {
            h.write(ev.symbol.0.as_bytes());
            h.write_f64(ev.cash_per_share);
            h.write_f64(ev.share_ratio);
        }
    }

    format!("{:016x}", h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use qb_core::Bar;
    use std::collections::BTreeMap;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn bar(date: NaiveDate, close: f64) -> Bar {
        Bar {
            date,
            open: close,
            high: close,
            low: close,
            close,
            volume: 1.0,
            amount: 1.0,
            adj_close: close,
        }
    }

    fn symbols(names: &[&str]) -> BTreeSet<Symbol> {
        names.iter().map(|n| Symbol::from(*n)).collect()
    }

    #[test]
    fn same_data_same_symbols_same_as_of_gives_same_fingerprint() {
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("A"),
            vec![bar(d(2024, 1, 1), 10.0), bar(d(2024, 1, 2), 11.0)],
        );
        let md = MarketData::from_series(raw);
        let syms = symbols(&["A"]);

        let f1 = compute_fingerprint(&md, &syms, d(2024, 1, 2));
        let f2 = compute_fingerprint(&md, &syms, d(2024, 1, 2));
        assert_eq!(f1, f2, "同一份数据、同一个 as_of，指纹必须逐字节相同");
    }

    #[test]
    fn appending_future_rows_does_not_change_fingerprint_of_earlier_date() {
        // 模拟 daily_update.py 的增量追加：往末尾加一天新数据，不应该改变更早那天的指纹。
        let mut raw_before = BTreeMap::new();
        raw_before.insert(
            Symbol::from("A"),
            vec![bar(d(2024, 1, 1), 10.0), bar(d(2024, 1, 2), 11.0)],
        );
        let md_before = MarketData::from_series(raw_before);
        let syms = symbols(&["A"]);
        let fp_before = compute_fingerprint(&md_before, &syms, d(2024, 1, 2));

        let mut raw_after = BTreeMap::new();
        raw_after.insert(
            Symbol::from("A"),
            vec![
                bar(d(2024, 1, 1), 10.0),
                bar(d(2024, 1, 2), 11.0),
                bar(d(2024, 1, 3), 12.0),
            ],
        );
        let md_after = MarketData::from_series(raw_after);
        let fp_after = compute_fingerprint(&md_after, &syms, d(2024, 1, 2));

        assert_eq!(
            fp_before, fp_after,
            "追加未来日期的新行不应该改变更早日期的指纹"
        );
    }

    #[test]
    fn tampering_a_historical_row_changes_the_fingerprint() {
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("A"),
            vec![bar(d(2024, 1, 1), 10.0), bar(d(2024, 1, 2), 11.0)],
        );
        let md = MarketData::from_series(raw);
        let syms = symbols(&["A"]);
        let fp_original = compute_fingerprint(&md, &syms, d(2024, 1, 2));

        let mut raw_tampered = BTreeMap::new();
        raw_tampered.insert(
            Symbol::from("A"),
            vec![bar(d(2024, 1, 1), 10.5), bar(d(2024, 1, 2), 11.0)],
        );
        let md_tampered = MarketData::from_series(raw_tampered);
        let fp_tampered = compute_fingerprint(&md_tampered, &syms, d(2024, 1, 2));

        assert_ne!(fp_original, fp_tampered, "篡改历史某一行必须改变指纹");
    }

    #[test]
    fn changing_symbol_universe_changes_fingerprint_even_if_bars_identical_on_that_day() {
        let mut raw = BTreeMap::new();
        raw.insert(Symbol::from("A"), vec![bar(d(2024, 1, 1), 10.0)]);
        let md = MarketData::from_series(raw);

        let fp_one_symbol = compute_fingerprint(&md, &symbols(&["A"]), d(2024, 1, 1));
        let fp_two_symbols = compute_fingerprint(&md, &symbols(&["A", "B"]), d(2024, 1, 1));
        assert_ne!(
            fp_one_symbol, fp_two_symbols,
            "标的池变化必须改变指纹，即使当天 B 没有 bar"
        );
    }
}
