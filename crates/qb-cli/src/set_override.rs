//! `--set 点路径=值` 覆盖的核心（SPEC-M22-增量.md §1）：在通用 `toml::Value` 树上
//! 按点路径定位、覆盖叶子标量值。
//!
//! 刻意不知道、也不需要知道 `crate::config::Config` struct 的字段形状——纯粹是
//! "TOML 树"层面的操作，覆盖完的树再喂给跟手写配置文件完全相同的 TOML -> Config
//! 反序列化路径（`config::load_config_with_overrides`）。如果反过来在 `Config`
//! struct 上为每个字段接一个 setter 分支，未来每加一个新字段就要多接一处——那才是
//! CLAUDE.md 禁令 4 说的"绕过现有抽象"，这里选择"覆盖 TOML 树"这一层通用抽象，
//! 不新增分支。
//!
//! 值的类型由目标叶子在 TOML 树里**已有**的类型决定，不是 `Config` struct 里 Rust
//! 字段的类型：`engine.initial_cash` 在 `momentum_10.toml` 里写的是 `1_000_000.0`
//! （TOML Float），所以 `--set engine.initial_cash=50000` 按 Float 解析
//! （`"50000".parse::<f64>()`），产出 TOML 里的 `50000.0`；这跟手工把那一行改写成
//! `initial_cash = 50000.0` 效果一致（两者最终都经 `toml::from_str::<Config>` 反序列化
//! 成同一个 Rust `f64` 值）。锚定"已有 TOML 变体"而不是"Config 里对应字段的 Rust
//! 类型"，是因为后者需要单独维护一张"点路径 -> Rust 类型"的登记表——那张表本身就是
//! 会随 `Config` 字段增删而漂移的胶水，前者不需要任何额外登记。

use qb_core::ConfigError;

/// 解析一条 `路径=值` 覆盖并原地应用到 `root`。
pub fn apply_one(root: &mut toml::Value, raw: &str) -> Result<(), ConfigError> {
    let (path, raw_value) = split_override(raw)?;
    set_by_path(root, path, raw_value)
}

fn split_override(raw: &str) -> Result<(&str, &str), ConfigError> {
    match raw.split_once('=') {
        Some((path, value)) if !path.is_empty() => Ok((path, value)),
        _ => Err(ConfigError {
            field: "--set".to_string(),
            value: raw.to_string(),
            expected: "格式 `点路径=值`（如 `engine.initial_cash=50000`），路径部分非空"
                .to_string(),
        }),
    }
}

fn path_not_found(path: &str) -> ConfigError {
    ConfigError {
        field: format!("--set {path}"),
        value: path.to_string(),
        expected: "配置文件里已经存在的点路径（`--set` 只覆盖已有字段，不新增字段；\
            数组下标从 0 开始，如 `walkforward.grid.0.lookback`）"
            .to_string(),
    }
}

fn type_mismatch(path: &str, raw_value: &str, expected_kind: &str) -> ConfigError {
    ConfigError {
        field: format!("--set {path}"),
        value: raw_value.to_string(),
        expected: format!(
            "该路径现有值是 {expected_kind} 类型，`--set` 给的值必须能解析成同一类型"
        ),
    }
}

fn set_by_path(root: &mut toml::Value, path: &str, raw_value: &str) -> Result<(), ConfigError> {
    let segments: Vec<&str> = path.split('.').collect();
    if segments.iter().any(|s| s.is_empty()) {
        return Err(ConfigError {
            field: "--set".to_string(),
            value: path.to_string(),
            expected: "非空、用 `.` 分隔的点路径（如 `engine.initial_cash`）".to_string(),
        });
    }
    let (last, parents) = segments
        .split_last()
        .expect("split('.') 结果至少含一个元素");

    let mut current = root;
    for seg in parents {
        current = step(current, seg, path)?;
    }
    let slot = step(current, last, path)?;
    *slot = coerce(slot, raw_value, path)?;
    Ok(())
}

/// 沿路径下钻一层，定位到当前段对应的既有值：`Table` 按 key 找，`Array` 按下标找；
/// 其它类型（标量）没法再往下钻，视为路径不存在——跟"key 不存在"/"下标越界"是同一类
/// 错误（对用户来说都是"这条路径没有指向配置里真实存在的东西"）。
fn step<'a>(
    value: &'a mut toml::Value,
    seg: &str,
    full_path: &str,
) -> Result<&'a mut toml::Value, ConfigError> {
    match value {
        toml::Value::Table(t) => t.get_mut(seg).ok_or_else(|| path_not_found(full_path)),
        toml::Value::Array(arr) => {
            let idx: usize = seg.parse().map_err(|_| path_not_found(full_path))?;
            arr.get_mut(idx).ok_or_else(|| path_not_found(full_path))
        }
        _ => Err(path_not_found(full_path)),
    }
}

/// 把 `existing`（覆盖前的叶子值，决定目标类型）与 `raw_value`（命令行给的字符串）
/// 合成新值。`Array`/`Table` 不允许整体覆盖——`--set` 只覆盖标量叶子，复合结构需要
/// 指定到具体下标/子字段。
fn coerce(
    existing: &toml::Value,
    raw_value: &str,
    full_path: &str,
) -> Result<toml::Value, ConfigError> {
    match existing {
        toml::Value::String(_) => Ok(toml::Value::String(raw_value.to_string())),
        toml::Value::Integer(_) => raw_value
            .parse::<i64>()
            .map(toml::Value::Integer)
            .map_err(|_| type_mismatch(full_path, raw_value, "整数")),
        toml::Value::Float(_) => raw_value
            .parse::<f64>()
            .map(toml::Value::Float)
            .map_err(|_| type_mismatch(full_path, raw_value, "浮点数")),
        toml::Value::Boolean(_) => raw_value
            .parse::<bool>()
            .map(toml::Value::Boolean)
            .map_err(|_| type_mismatch(full_path, raw_value, "布尔值（true/false）")),
        toml::Value::Datetime(_) => raw_value
            .parse::<toml::value::Datetime>()
            .map(toml::Value::Datetime)
            .map_err(|_| type_mismatch(full_path, raw_value, "日期/时间")),
        toml::Value::Array(_) => Err(ConfigError {
            field: format!("--set {full_path}"),
            value: raw_value.to_string(),
            expected: "该路径指向数组，`--set` 只能覆盖标量叶子字段——指定到具体下标，\
                如 `.0`"
                .to_string(),
        }),
        toml::Value::Table(_) => Err(ConfigError {
            field: format!("--set {full_path}"),
            value: raw_value.to_string(),
            expected: "该路径指向表（子配置块），`--set` 只能覆盖标量叶子字段——指定到\
                具体子字段"
                .to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> toml::Value {
        text.parse().unwrap()
    }

    #[test]
    fn overrides_a_float_leaf() {
        let mut v = parse("[engine]\ninitial_cash = 1_000_000.0\n");
        apply_one(&mut v, "engine.initial_cash=50000").unwrap();
        assert_eq!(
            v["engine"]["initial_cash"].as_float(),
            Some(50000.0),
            "{v:?}"
        );
    }

    #[test]
    fn overrides_an_integer_leaf() {
        let mut v = parse("[strategy]\ntop_k = 3\n");
        apply_one(&mut v, "strategy.top_k=2").unwrap();
        assert_eq!(v["strategy"]["top_k"].as_integer(), Some(2));
    }

    #[test]
    fn overrides_array_index_path() {
        let mut v = parse(
            "[[walkforward.grid]]\nkind = \"cs_momentum\"\nlookback = 10\n\n\
             [[walkforward.grid]]\nkind = \"cs_momentum\"\nlookback = 20\n",
        );
        apply_one(&mut v, "walkforward.grid.1.lookback=40").unwrap();
        assert_eq!(
            v["walkforward"]["grid"][1]["lookback"].as_integer(),
            Some(40)
        );
        // 没被指定覆盖的那一项不受影响。
        assert_eq!(
            v["walkforward"]["grid"][0]["lookback"].as_integer(),
            Some(10)
        );
    }

    #[test]
    fn rejects_nonexistent_path() {
        let mut v = parse("[engine]\ninitial_cash = 1.0\n");
        let err = apply_one(&mut v, "engine.does_not_exist=1").unwrap_err();
        assert!(err.field.contains("does_not_exist"), "{err}");
    }

    #[test]
    fn rejects_type_mismatch() {
        let mut v = parse("[engine]\ninitial_cash = 1_000_000.0\n");
        let err = apply_one(&mut v, "engine.initial_cash=not_a_number").unwrap_err();
        assert!(err.value.contains("not_a_number"), "{err}");
    }

    #[test]
    fn rejects_missing_equals_sign() {
        let mut v = parse("[engine]\ninitial_cash = 1.0\n");
        let err = apply_one(&mut v, "engine.initial_cash").unwrap_err();
        assert_eq!(err.field, "--set");
    }
}
