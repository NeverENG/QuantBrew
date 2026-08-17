//! qb-data：CSV 加载 + 质检 + 多品种按日期归并（SPEC §2）。
//!
//! 依赖方向：`qb-data -> qb-core`，不反向、不依赖 qb-engine/qb-strategies。

mod error;
mod loader;
mod market_data;

pub use error::DataError;
pub use loader::{load_bars_csv, CheckMode};
pub use market_data::MarketData;

use std::collections::BTreeMap;
use std::path::Path;

use qb_core::Symbol;

/// 按 `symbol -> csv 路径` 加载并归并为 [`MarketData`]。
pub fn load_market_data<P: AsRef<Path>>(
    files: &BTreeMap<Symbol, P>,
    mode: CheckMode,
) -> Result<MarketData, DataError> {
    let mut series = BTreeMap::new();
    for (symbol, path) in files {
        let bars = load_bars_csv(path.as_ref(), mode)?;
        series.insert(symbol.clone(), bars);
    }
    Ok(MarketData::from_series(series))
}
