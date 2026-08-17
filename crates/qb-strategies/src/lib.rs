//! qb-strategies：内置基线策略（SPEC §5）。只依赖 qb-core，不感知数据来源/运行模式。

mod buy_and_hold;
mod sma;
mod sma_cross;

pub use buy_and_hold::BuyAndHold;
pub use sma::RingSma;
pub use sma_cross::SmaCross;
