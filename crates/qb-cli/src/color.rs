//! SPEC-M11-增量.md §1/§5：CLI 层的着色开关判断——**只有这个模块**碰 TTY/环境变量，
//! 其余所有产出带颜色字符串的地方（`qb_report::render_table_colored`、本 crate 里的
//! `paper` 快照渲染）都只接受一个已经算好的 `bool`，不自己再探测一次环境。这样拆分
//! 出两层的原因：
//!
//! 1. "要不要上色"（`should_colorize`）是纯函数，可以直接拿四种组合单元测试穷举，
//!    不需要伪造一个真终端；
//! 2. 现有全部集成测试（`Command::output()`）走的是管道，`std::io::IsTerminal` 永远
//!    是 `false`——这正是"非 TTY 零回归"红线自然成立的机制，不是靠额外加判断绕过：
//!    黑盒测试天然只走得到"不上色"这条分支，真正验证"TTY 下真的会上色"这件事，
//!    留给 qb-report 里直接调用 `render_table_colored()` 断言 ANSI 转义序列存在的
//!    单元测试（不需要伪造一个 pty）。

use std::io::IsTerminal;

/// 纯函数：给定"这个输出流是不是终端"和"NO_COLOR 是否被设置"，判断要不要上色。
/// no-color.org 的约定是"只看这个变量存不存在，不看它的值"——`std::env::var_os`
/// 而不是 `var`，避免把"设置了空字符串"这种边界情况错误地当成"没设置"。
pub fn should_colorize(is_tty: bool, no_color_set: bool) -> bool {
    is_tty && !no_color_set
}

fn no_color_set() -> bool {
    std::env::var_os("NO_COLOR").is_some()
}

/// `stdout` 是否应该上色（`quantbrew run` 的表格走这个）。
pub fn stdout_colorize() -> bool {
    should_colorize(std::io::stdout().is_terminal(), no_color_set())
}

/// SPEC-M11-增量.md §4："walkforward 与 add-symbol 这类多秒操作输出简洁进度行"——
/// 进度行本身跟"要不要上色"是两件独立的事（这里只回答"stderr 是不是一个终端"），
/// 但复用同一条判断原则：非 TTY（管道/文件重定向）时不产生这一行，保证"多秒操作
/// 的进度提示"不会污染被脚本消费的 stderr 输出（既有测试用 `Command::output()`
/// 走管道，天然验证了这一点，不需要专门断言"进度行不存在"）。
pub fn stderr_is_tty() -> bool {
    std::io::stderr().is_terminal()
}

/// `stderr` 是否应该上色（错误信息、警告、进度行走这个——注意这三类输出本来就走
/// `eprintln!`，用 stdout 的 TTY 状态去判断 stderr 会在"stdout 被重定向、stderr
/// 仍连着终端"这种常见场景——比如 `quantbrew run cfg.toml > report.txt`——下判断错误，
/// 让本该上色的错误信息也被压成纯文本，所以必须各自独立探测）。
pub fn stderr_colorize() -> bool {
    should_colorize(std::io::stderr().is_terminal(), no_color_set())
}

fn err_style() -> anstyle::Style {
    anstyle::Style::new().fg_color(Some(anstyle::AnsiColor::Red.into()))
}

fn warn_style() -> anstyle::Style {
    anstyle::Style::new().fg_color(Some(anstyle::AnsiColor::Yellow.into()))
}

fn bold_style() -> anstyle::Style {
    anstyle::Style::new().effects(anstyle::Effects::BOLD)
}

/// A 股习惯：涨（非负）红，跌（负）绿——跟 `qb_report` 里的 `paint_sign` 是同一条
/// 约定（README 已注明），这里单独有一份是因为 `paper` 快照渲染的数字（当日变动%、
/// 持仓盈亏%）不经过 `qb_report::Report`，没有现成的入口可以复用那边的私有实现。
fn sign_style(value: f64) -> anstyle::Style {
    let color = if value >= 0.0 {
        anstyle::AnsiColor::Red
    } else {
        anstyle::AnsiColor::Green
    };
    anstyle::Style::new().fg_color(Some(color.into()))
}

/// 按 `value` 的符号（A 股：非负=红，负=绿）给 `text` 上色；`text` 必须是已经排好版
/// （padding 完成）的最终展示字符串——上色只包裹，不重新格式化，理由同
/// `qb_report::paint_sign` 文档注释：ANSI 转义字节不能出现在宽度计算之前。
pub fn sign(value: f64, text: &str, color: bool) -> String {
    paint(sign_style(value), text, color)
}

/// 用给定样式包裹文本；`color=false` 时原样返回（保证调用方不需要自己再判断一次，
/// 也保证"不上色"这条路径永远是"完全不产生任何转义字节"而不是"产生了又被过滤掉"）。
fn paint(style: anstyle::Style, text: &str, color: bool) -> String {
    if color {
        format!("{style}{text}{style:#}")
    } else {
        text.to_string()
    }
}

pub fn error(text: &str, color: bool) -> String {
    paint(err_style(), text, color)
}

pub fn warn(text: &str, color: bool) -> String {
    paint(warn_style(), text, color)
}

pub fn bold(text: &str, color: bool) -> String {
    paint(bold_style(), text, color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_colorize_truth_table() {
        assert!(should_colorize(true, false), "TTY 且没设 NO_COLOR -> 上色");
        assert!(
            !should_colorize(true, true),
            "TTY 但设了 NO_COLOR -> 不上色"
        );
        assert!(
            !should_colorize(false, false),
            "非 TTY 即使没设 NO_COLOR -> 不上色"
        );
        assert!(
            !should_colorize(false, true),
            "非 TTY 且设了 NO_COLOR -> 不上色"
        );
    }

    #[test]
    fn paint_with_color_false_returns_input_unchanged_byte_for_byte() {
        assert_eq!(error("boom", false), "boom");
        assert_eq!(warn("careful", false), "careful");
        assert_eq!(bold("标题", false), "标题");
    }

    #[test]
    fn paint_with_color_true_wraps_in_ansi_escape() {
        assert!(error("boom", true).contains('\x1b'));
        assert!(warn("careful", true).contains('\x1b'));
        assert!(bold("标题", true).contains('\x1b'));
        // 剥掉转义码之后，可见内容不变。
        assert!(error("boom", true).contains("boom"));
    }
}
