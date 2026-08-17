use std::path::PathBuf;

use chrono::NaiveDate;
use qb_core::Symbol;

/// 数据层错误。行号约定：CSV 表头为第 1 行，第一条数据行为第 2 行（裁量决定，见项目说明）。
#[derive(Debug, thiserror::Error)]
pub enum DataError {
    // 注意：消息里不手动插值 `{source}`——`#[source]` 已经让 anyhow 的 `{:#}` 自动把
    // 底层原因追加到链条末尾，两者都写会导致错误信息重复出现。
    #[error("无法读取数据文件 {path}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{path}:{line}: CSV 解析错误: {message}")]
    Parse {
        path: PathBuf,
        line: usize,
        message: String,
    },

    #[error("{path}:{line}: 数据质检失败: {message}")]
    Quality {
        path: PathBuf,
        line: usize,
        message: String,
    },

    /// SPEC-M2 §2：分红合成时检测到疑似拆分/份额折算（cash_per_share 为负或超过昨收
    /// 30%），M2 明确不支持自动处理，必须显式拒绝而不是静默按分红公式算错。
    #[error("{symbol} 于 {ex_date} 分红合成失败（疑似拆分/份额折算，M2 不支持）: {message}")]
    Dividend {
        symbol: Symbol,
        ex_date: NaiveDate,
        message: String,
    },

    /// SPEC-M2 §2 锚点质检（D1 内核化）：`max_daily_move` / `last_close_range` 违反。
    #[error("{symbol} 锚点质检失败: {message}")]
    Sanity { symbol: Symbol, message: String },
}
