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
            self.corporate_events
                .entry(ev.ex_date)
                .or_default()
                .push(ev);
        }
        self
    }

    /// 某日待处理的公司行为事件（只读视图，引擎在开盘撮合之前消费）。
    pub fn corporate_events_on(&self, date: NaiveDate) -> &[CorporateEvent] {
        self.corporate_events
            .get(&date)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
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

    /// 按闭区间 `[start, end_inclusive]` 切出一个子集（SPEC-M4-增量.md：walk-forward 每个
    /// 训练/测试窗独立跑一次回测，需要把全量数据切成窗口子集喂给既有引擎装配路径——
    /// 引擎本身零改动，这是纯数据层的读切片）。切片只保留该区间内的交易日、各品种在该
    /// 区间内的 bar、以及该区间内的公司行为事件。
    ///
    /// 裁量决定：切片不为窗口起点"借用"区间外的前一条 bar 来算昨收——窗口第一天因此
    /// 会退化成"无昨收"（等价于 M1 起就有的"数据集第一天"行为，见 qb-engine 的
    /// `prev_close` 兜底逻辑），不是新引入的边界情况，只是每个窗口都会重新经历一次。
    pub fn slice_by_date_range(&self, start: NaiveDate, end_inclusive: NaiveDate) -> MarketData {
        let dates: Vec<NaiveDate> = self
            .dates
            .iter()
            .copied()
            .filter(|d| *d >= start && *d <= end_inclusive)
            .collect();

        let mut series: BTreeMap<Symbol, BTreeMap<NaiveDate, Bar>> = BTreeMap::new();
        for (symbol, per_symbol) in &self.series {
            let sliced: BTreeMap<NaiveDate, Bar> = per_symbol
                .range(start..=end_inclusive)
                .map(|(d, b)| (*d, *b))
                .collect();
            series.insert(symbol.clone(), sliced);
        }

        let mut corporate_events: BTreeMap<NaiveDate, Vec<CorporateEvent>> = BTreeMap::new();
        for (date, evs) in self.corporate_events.range(start..=end_inclusive) {
            corporate_events.insert(*date, evs.clone());
        }

        MarketData {
            dates,
            series,
            corporate_events,
        }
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

    #[test]
    fn slice_by_date_range_keeps_only_dates_within_range() {
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("A"),
            vec![
                bar(d(2020, 1, 1), 1.0),
                bar(d(2020, 1, 2), 2.0),
                bar(d(2020, 1, 3), 3.0),
                bar(d(2020, 1, 4), 4.0),
            ],
        );
        let md = MarketData::from_series(raw);
        let sliced = md.slice_by_date_range(d(2020, 1, 2), d(2020, 1, 3));

        assert_eq!(sliced.dates(), &[d(2020, 1, 2), d(2020, 1, 3)]);
        assert!(sliced.bar_on(&Symbol::from("A"), d(2020, 1, 1)).is_none());
        assert!(sliced.bar_on(&Symbol::from("A"), d(2020, 1, 2)).is_some());
        assert!(sliced.bar_on(&Symbol::from("A"), d(2020, 1, 3)).is_some());
        assert!(sliced.bar_on(&Symbol::from("A"), d(2020, 1, 4)).is_none());
        // 切片第一天没有"区间外"的昨收可用——这是设计如此，不是 bug。
        assert_eq!(sliced.prev_close(&Symbol::from("A"), d(2020, 1, 2)), None);
    }

    #[test]
    fn slice_by_date_range_keeps_corporate_events_within_range() {
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("A"),
            vec![bar(d(2020, 1, 1), 1.0), bar(d(2020, 1, 2), 2.0)],
        );
        let events = vec![qb_core::CorporateEvent {
            symbol: Symbol::from("A"),
            ex_date: d(2020, 1, 2),
            cash_per_share: 0.1,
            share_ratio: 1.0,
        }];
        let md = MarketData::from_series(raw).with_corporate_events(events);

        let sliced_out = md.slice_by_date_range(d(2020, 1, 1), d(2020, 1, 1));
        assert!(sliced_out.corporate_events_on(d(2020, 1, 2)).is_empty());

        let sliced_in = md.slice_by_date_range(d(2020, 1, 1), d(2020, 1, 2));
        assert_eq!(sliced_in.corporate_events_on(d(2020, 1, 2)).len(), 1);
    }
}
