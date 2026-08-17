use std::collections::BTreeMap;

use chrono::NaiveDate;
use qb_core::{Bar, CorporateEvent, Symbol};

/// 多品种归并后的行情视图：既提供全局交易日轴，也保留按品种索引的序列以便查询"昨收"，
/// SPEC-M2-增量.md v2 新增按日期索引的公司行为事件表。
#[derive(Debug, Clone, Default)]
pub struct MarketData {
    /// 全局交易日轴：所有品种出现过的日期的并集，升序排列。
    dates: Vec<NaiveDate>,
    /// 按品种索引：`symbol -> (date -> bar)`，用 BTreeMap 保证确定性遍历序。
    series: BTreeMap<Symbol, BTreeMap<NaiveDate, Bar>>,
    /// 按除权除息/送转日索引的公司行为事件（SPEC-M2 §3：引擎在开盘撮合之前按 ex_date 消费）。
    corporate_events: BTreeMap<NaiveDate, Vec<CorporateEvent>>,
}

impl MarketData {
    pub fn from_series(raw: BTreeMap<Symbol, Vec<Bar>>) -> Self {
        let mut series: BTreeMap<Symbol, BTreeMap<NaiveDate, Bar>> = BTreeMap::new();
        let mut date_set: BTreeMap<NaiveDate, ()> = BTreeMap::new();
        for (symbol, bars) in raw {
            let mut per_symbol = BTreeMap::new();
            for bar in bars {
                date_set.insert(bar.date, ());
                per_symbol.insert(bar.date, bar);
            }
            series.insert(symbol, per_symbol);
        }
        let dates: Vec<NaiveDate> = date_set.into_keys().collect();
        MarketData {
            dates,
            series,
            corporate_events: BTreeMap::new(),
        }
    }

    /// 附加公司行为事件（按 `ex_date` 建索引）。裁量决定：不并入 `from_series` 的签名，
    /// 保持 M1 时期已有调用点（黄金测试等，不涉及公司行为）不必改动。
    pub fn with_corporate_events(mut self, events: Vec<CorporateEvent>) -> Self {
        for ev in events {
            self.corporate_events.entry(ev.ex_date).or_default().push(ev);
        }
        self
    }

    /// 某日待处理的公司行为事件（只读视图，引擎在开盘撮合之前消费）。
    pub fn corporate_events_on(&self, date: NaiveDate) -> &[CorporateEvent] {
        self.corporate_events.get(&date).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// 全局交易日轴（升序）。
    pub fn dates(&self) -> &[NaiveDate] {
        &self.dates
    }

    pub fn symbols(&self) -> impl Iterator<Item = &Symbol> {
        self.series.keys()
    }

    /// 某日各品种的 bar（只包含当日确有行情的品种）。
    pub fn bars_on(&self, date: NaiveDate) -> BTreeMap<Symbol, Bar> {
        let mut out = BTreeMap::new();
        for (symbol, per_symbol) in &self.series {
            if let Some(bar) = per_symbol.get(&date) {
                out.insert(symbol.clone(), *bar);
            }
        }
        out
    }

    /// 某品种在给定日期严格之前的最近一条 bar（昨收查询用）。
    pub fn prev_bar(&self, symbol: &Symbol, date: NaiveDate) -> Option<&Bar> {
        self.series
            .get(symbol)
            .and_then(|m| m.range(..date).next_back())
            .map(|(_, bar)| bar)
    }

    /// 某品种在给定日期严格之前最近一次收盘价（"昨收"，SPEC §4 的涨跌停判断依据）。
    pub fn prev_close(&self, symbol: &Symbol, date: NaiveDate) -> Option<f64> {
        self.prev_bar(symbol, date).map(|b| b.close)
    }

    /// 某品种在给定日期的 bar（若当日无行情则为 None）。
    pub fn bar_on(&self, symbol: &Symbol, date: NaiveDate) -> Option<&Bar> {
        self.series.get(symbol).and_then(|m| m.get(&date))
    }

    /// 某品种严格早于等于给定日期的最近一条 bar（equity 快照在数据缺口时的兜底，见项目说明第 6 条）。
    pub fn last_known_bar_on_or_before(&self, symbol: &Symbol, date: NaiveDate) -> Option<&Bar> {
        self.series
            .get(symbol)
            .and_then(|m| m.range(..=date).next_back())
            .map(|(_, bar)| bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn bar(date: NaiveDate, close: f64) -> Bar {
        Bar {
            date,
            open: close,
            high: close,
            low: close,
            close,
            volume: 100.0,
            amount: 1000.0,
            adj_close: close,
        }
    }

    #[test]
    fn merges_multiple_symbols_by_date() {
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("A"),
            vec![bar(d(2020, 1, 1), 1.0), bar(d(2020, 1, 2), 1.1)],
        );
        raw.insert(Symbol::from("B"), vec![bar(d(2020, 1, 2), 2.0)]);
        let md = MarketData::from_series(raw);
        assert_eq!(md.dates(), &[d(2020, 1, 1), d(2020, 1, 2)]);
        assert_eq!(md.bars_on(d(2020, 1, 1)).len(), 1);
        assert_eq!(md.bars_on(d(2020, 1, 2)).len(), 2);
        assert_eq!(md.prev_close(&Symbol::from("A"), d(2020, 1, 2)), Some(1.0));
        assert_eq!(md.prev_close(&Symbol::from("A"), d(2020, 1, 1)), None);
    }
}
