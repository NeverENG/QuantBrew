use std::collections::{BTreeMap, BTreeSet};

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
    /// 显式宇宙退出记录（SPEC-M26-增量.md §3）：`symbol -> 退出日`。来源留给数据层
    /// （真实 QuantScout"退出确认"归档尚不存在，本阶段合成数据装配），`qb-engine`
    /// 侧的 `UniverseExitOverlay` 只消费这份只读表，不做任何"连续 N 天无 bar 即判
    /// 退市"式的隐式推断——这条红线的唯一合法触发源就是这个显式表，见该 overlay
    /// 文档。空表（`files` 模式恒如此，`universe` 模式在真实归档接入前也恒如此）时
    /// `UniverseExitOverlay` 不会被装配，零回归。
    exit_dates: BTreeMap<Symbol, NaiveDate>,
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
            exit_dates: BTreeMap::new(),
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

    /// 附加显式宇宙退出记录（SPEC-M26-增量.md §3）。裁量决定同 `with_corporate_events`：
    /// 不并入 `from_series` 签名，保持既有调用点（不涉及宇宙退出的黄金测试/装配路径）
    /// 不必改动。`exit_dates` 的键是标的、不是日期（跟 `corporate_events` 按日期建索引
    /// 不同）——退出是"这个标的从此之后永久生效"的状态，不是某一天的一次性事件，引擎
    /// 侧每天都要能查"这个标的退出了没"，而不是"今天有没有退出事件"。
    pub fn with_exit_dates(mut self, exit_dates: BTreeMap<Symbol, NaiveDate>) -> Self {
        self.exit_dates = exit_dates;
        self
    }

    /// 显式宇宙退出记录的只读视图（`UniverseExitOverlay` 消费，SPEC-M26-增量.md §3）。
    pub fn exit_dates(&self) -> &BTreeMap<Symbol, NaiveDate> {
        &self.exit_dates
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
            // 性能修复（SPEC-M26-增量.md §7）：窗口内无任何 bar 的品种不保留空条目——
            // 5000 标的稀疏宇宙场景下，`bars_on` 每日遍历全部 symbol 的开销否则不可接受。
            if !sliced.is_empty() {
                series.insert(symbol.clone(), sliced);
            }
        }

        let mut corporate_events: BTreeMap<NaiveDate, Vec<CorporateEvent>> = BTreeMap::new();
        for (date, evs) in self.corporate_events.range(start..=end_inclusive) {
            corporate_events.insert(*date, evs.clone());
        }

        MarketData {
            dates,
            series,
            corporate_events,
            // SPEC-M26-增量.md §3：`exit_dates` 不按日期区间过滤，整份拷贝——退出是
            // "永久生效"的状态，一个退出日早于窗口起点的标的仍然必须在窗口内被
            // `UniverseExitOverlay` 拦住（不能因为窗口切片就让"永久冷静期"失效）；
            // 按标的建索引的表本身很小（标的数量级，不随日期区间缩放），不存在
            // `series`/`corporate_events` 那样的稀疏化性能顾虑（SPEC §7）。
            exit_dates: self.exit_dates.clone(),
        }
    }

    /// 逐清单时点解析（SPEC-M26-增量.md §8 阶段3）：`manifests` 是按日期升序排列的
    /// `(该月清单生效日, 该月成员集合)` 列表（`qb_data::universe::load_point_in_time_universe_market_data`
    /// 的调用点负责保证升序，这里不重新排序——不是"防御性"缺失，是"谁构造谁保证前置
    /// 条件"的既有分工，跟 `slice_by_date_range` 对 `self.dates` 已经升序的假设是同一
    /// 惯例）。
    ///
    /// 语义：某个品种在某一天的 bar 是否保留，取决于"≤ 该天最近的一份清单"是否把这个
    /// 品种列为成员——不是全局 `bars_on`/`bar_on` 加一层运行期开关，而是直接产出一份
    /// 已经按点位过滤好的 `MarketData`，下游（引擎、既有 `bars_on`/`prev_close` 等只读
    /// 查询方法）零改动就能拿到正确的时点视图（架构纪律：引擎零业务智能，"哪天该看见
    /// 哪些标的"这件事的判断逻辑只应该存在于装配层一处）。
    ///
    /// 早于所有清单日期的 bar（现实数据里不应该出现——本仓库清单最早 2015-01，日线
    /// 数据同一天起——但不假设调用方已经保证这一点）没有任何清单可以作证它的时点成员
    /// 身份，按"没有证据不能认定"处理，直接丢弃，不是回退到"最早一份清单"这种隐式
    /// 假设（跟 SPEC §3 "禁止隐式推断"的红线是同一条原则的另一处应用）。
    ///
    /// 不假设 `manifests` 里的成员集合单调递增（生成侧当前确实单调递增，但这里按"每个
    /// 月度区间各自独立判断成员资格"实现，不依赖这条生成侧契约——万一未来生成侧允许
    /// 成员退出，这里不需要跟着改）。
    pub fn filter_by_point_in_time_membership(
        &self,
        manifests: &[(NaiveDate, BTreeSet<Symbol>)],
    ) -> MarketData {
        let mut series: BTreeMap<Symbol, BTreeMap<NaiveDate, Bar>> = BTreeMap::new();
        let mut date_set: BTreeSet<NaiveDate> = BTreeSet::new();

        for (symbol, per_symbol) in &self.series {
            let mut kept: BTreeMap<NaiveDate, Bar> = BTreeMap::new();
            for (idx, (manifest_date, members)) in manifests.iter().enumerate() {
                if !members.contains(symbol) {
                    continue;
                }
                let window = match manifests.get(idx + 1) {
                    Some((next_date, _)) => per_symbol.range(*manifest_date..*next_date),
                    None => per_symbol.range(*manifest_date..),
                };
                for (date, bar) in window {
                    kept.insert(*date, *bar);
                    date_set.insert(*date);
                }
            }
            if !kept.is_empty() {
                series.insert(symbol.clone(), kept);
            }
        }

        let mut corporate_events: BTreeMap<NaiveDate, Vec<CorporateEvent>> = BTreeMap::new();
        for (date, evs) in &self.corporate_events {
            if date_set.contains(date) {
                corporate_events.insert(*date, evs.clone());
            }
        }

        MarketData {
            dates: date_set.into_iter().collect(),
            series,
            corporate_events,
            // 退出记录跟点位过滤是两条独立的红线（§3 vs §8 阶段3），互不覆盖：一个标的
            // 即使某个月不在清单成员里也可能仍有显式退出记录（现阶段 `universe` 装配
            // 路径尚未接入真实退出归档，这份表恒为空，见 `load_point_in_time_universe_market_data`
            // 文档），原样保留不受这次过滤影响。
            exit_dates: self.exit_dates.clone(),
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
    fn slice_by_date_range_drops_symbols_with_no_bars_in_window_but_keeps_visible_behavior() {
        // 行为等价断言：窗口内确有 bar 的品种，通过 bars_on/bar_on 观察到的行为
        // 与修复前完全一致（这两个方法从不依赖"空条目是否被保留"）；
        // 唯一变化是 symbols() 不再暴露窗口内无 bar 的品种（纯内部表示优化）。
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("A"),
            vec![bar(d(2020, 1, 1), 1.0), bar(d(2020, 1, 2), 2.0)],
        );
        raw.insert(Symbol::from("B"), vec![bar(d(2020, 1, 5), 5.0)]); // 窗口外
        raw.insert(
            Symbol::from("C"),
            vec![bar(d(2020, 1, 1), 10.0), bar(d(2020, 1, 3), 30.0)],
        );
        let md = MarketData::from_series(raw);
        let sliced = md.slice_by_date_range(d(2020, 1, 2), d(2020, 1, 3));

        let symbols: Vec<&Symbol> = sliced.symbols().collect();
        assert_eq!(symbols, vec![&Symbol::from("A"), &Symbol::from("C")]);

        assert_eq!(sliced.bars_on(d(2020, 1, 2)).len(), 1);
        assert!(sliced.bar_on(&Symbol::from("A"), d(2020, 1, 2)).is_some());
        assert!(sliced.bar_on(&Symbol::from("B"), d(2020, 1, 2)).is_none());
        assert_eq!(sliced.bars_on(d(2020, 1, 3)).len(), 1);
        assert!(sliced.bar_on(&Symbol::from("C"), d(2020, 1, 3)).is_some());
    }

    #[test]
    fn slice_by_date_range_sparse_universe_only_keeps_symbols_with_bars_in_window() {
        // 稀疏宇宙断言（SPEC-M26-增量.md §7）：1000 个品种里只有 10 个在窗口内有 bar，
        // 切片结果的 series 只应包含这 10 个 key（不是 1000 个，哪怕大多数是空条目）。
        let mut raw = BTreeMap::new();
        for i in 0..1000u32 {
            let symbol = Symbol::from(format!("SYM{i:04}").as_str());
            let bars = if i % 100 == 0 {
                // 窗口 [2020-01-10, 2020-01-20] 内有 bar
                vec![bar(d(2020, 1, 15), i as f64)]
            } else {
                // 窗口外
                vec![bar(d(2020, 1, 1), i as f64)]
            };
            raw.insert(symbol, bars);
        }
        let md = MarketData::from_series(raw);
        let sliced = md.slice_by_date_range(d(2020, 1, 10), d(2020, 1, 20));

        assert_eq!(sliced.symbols().count(), 10);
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

    // --- filter_by_point_in_time_membership（SPEC-M26-增量.md §8 阶段3）---

    #[test]
    fn point_in_time_filter_excludes_symbol_before_its_manifest_entry() {
        // A 从 2020-01-01 起就有真实日线数据，但只在 2020-01-15 之后才进入某一份清单
        // （模拟"listing_date 在 2020-01-15 之后才被清单纳入"这类场景，即使碰巧数据
        // 提供方给了更早的行情）——2020-01-15 之前的截面不应该看到 A。
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("A"),
            vec![
                bar(d(2020, 1, 1), 1.0),
                bar(d(2020, 1, 10), 1.1),
                bar(d(2020, 1, 20), 1.2),
            ],
        );
        let md = MarketData::from_series(raw);

        let mut jan15_members = BTreeSet::new();
        jan15_members.insert(Symbol::from("A"));
        let manifests = vec![(d(2020, 1, 15), jan15_members)];

        let filtered = md.filter_by_point_in_time_membership(&manifests);
        assert!(filtered.bar_on(&Symbol::from("A"), d(2020, 1, 1)).is_none());
        assert!(
            filtered
                .bar_on(&Symbol::from("A"), d(2020, 1, 10))
                .is_none()
        );
        assert!(
            filtered
                .bar_on(&Symbol::from("A"), d(2020, 1, 20))
                .is_some()
        );
        assert_eq!(filtered.dates(), &[d(2020, 1, 20)]);
    }

    #[test]
    fn point_in_time_filter_switches_membership_month_to_month() {
        // B 在 1 月清单里，2 月清单里被剔除（哪怕生成侧现状单调递增，过滤实现本身不
        // 依赖这条假设——见方法文档），3 月清单里又重新出现。
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("B"),
            vec![
                bar(d(2020, 1, 5), 1.0),
                bar(d(2020, 2, 5), 2.0),
                bar(d(2020, 3, 5), 3.0),
            ],
        );
        let md = MarketData::from_series(raw);

        let mut has_b = BTreeSet::new();
        has_b.insert(Symbol::from("B"));
        let manifests = vec![
            (d(2020, 1, 1), has_b.clone()),
            (d(2020, 2, 1), BTreeSet::new()),
            (d(2020, 3, 1), has_b),
        ];

        let filtered = md.filter_by_point_in_time_membership(&manifests);
        assert!(filtered.bar_on(&Symbol::from("B"), d(2020, 1, 5)).is_some());
        assert!(filtered.bar_on(&Symbol::from("B"), d(2020, 2, 5)).is_none());
        assert!(filtered.bar_on(&Symbol::from("B"), d(2020, 3, 5)).is_some());
    }

    #[test]
    fn point_in_time_filter_drops_corporate_events_on_excluded_dates() {
        let mut raw = BTreeMap::new();
        raw.insert(
            Symbol::from("A"),
            vec![bar(d(2020, 1, 1), 1.0), bar(d(2020, 2, 1), 2.0)],
        );
        let events = vec![qb_core::CorporateEvent {
            symbol: Symbol::from("A"),
            ex_date: d(2020, 1, 1),
            cash_per_share: 0.1,
            share_ratio: 1.0,
        }];
        let md = MarketData::from_series(raw).with_corporate_events(events);

        let mut has_a = BTreeSet::new();
        has_a.insert(Symbol::from("A"));
        // 清单从 2020-02-01 起才纳入 A——1 月的分红事件对应的那天已经不在过滤后的
        // 交易日轴上，事件也应该一并消失（不然引擎会在一个"根本看不见这个标的"的
        // 时点上尝试消费它的公司行为，属于矛盾状态）。
        let manifests = vec![(d(2020, 2, 1), has_a)];

        let filtered = md.filter_by_point_in_time_membership(&manifests);
        assert!(filtered.corporate_events_on(d(2020, 1, 1)).is_empty());
    }
}
