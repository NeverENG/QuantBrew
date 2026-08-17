use std::path::PathBuf;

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
}
