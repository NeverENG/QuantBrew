//! `quantbrew schema`（SPEC-M3-增量.md §3.5-B）：手写 JSON Schema 常量字符串，描述
//! 配置文件的字段/类型/范围/枚举，供外部 Agent 生成合法配置用。
//!
//! **不引入 `schemars`**：手写字符串常量，用一个测试把里面的数字和校验代码的常量
//! （`crate::validate::{INITIAL_CASH_MIN_EXCLUSIVE, MIN_NONNEGATIVE}` /
//! `qb_strategies::{MIN_SMA_WINDOW, WEIGHT_MIN_EXCLUSIVE, WEIGHT_MAX_INCLUSIVE}`）绑在
//! 一起，防止两边各自演化到不一致（schema 骗 Agent 生成一个校验器实际会拒绝的配置，
//! 比没有 schema 更糟）。

pub const SCHEMA_JSON: &str = r##"{
  "$schema": "http://json-schema.org/draft-07/schema#",
  "title": "QuantBrew Config",
  "description": "quantbrew run <config.toml> 的配置契约（TOML 文件的逻辑结构，用 JSON Schema 描述字段/类型/范围）",
  "type": "object",
  "required": ["data", "engine", "cost", "benchmark"],
  "properties": {
    "data": {
      "type": "object",
      "required": ["files"],
      "properties": {
        "files": {
          "type": "object",
          "minProperties": 1,
          "additionalProperties": { "type": "string" },
          "description": "symbol -> CSV 路径，至少一个品种"
        },
        "sanity": {
          "type": "object",
          "description": "可选：锚点质检",
          "properties": {
            "max_daily_move": { "type": "number", "minimum": 0, "default": 0.21 },
            "last_close_range": {
              "type": "array",
              "items": { "type": "number" },
              "minItems": 2,
              "maxItems": 2
            }
          }
        }
      }
    },
    "engine": {
      "type": "object",
      "required": ["initial_cash", "rules"],
      "properties": {
        "initial_cash": { "type": "number", "exclusiveMinimum": 0 },
        "rules": { "type": "string", "enum": ["ashare", "crypto"] },
        "slippage_bps": { "type": "number", "minimum": 0, "default": 0 }
      }
    },
    "cost": {
      "type": "object",
      "required": ["commission_bps", "min_commission"],
      "properties": {
        "commission_bps": { "type": "number", "minimum": 0 },
        "min_commission": { "type": "number", "minimum": 0 },
        "stamp_bps": { "type": "number", "minimum": 0, "default": 0 }
      }
    },
    "strategy": {
      "$ref": "#/definitions/strategyConfig",
      "description": "quantbrew run 需要；quantbrew walkforward 不需要（候选参数全在 walkforward.grid 里）"
    },
    "benchmark": { "$ref": "#/definitions/strategyConfig" },
    "walkforward": {
      "$ref": "#/definitions/walkForwardConfig",
      "description": "quantbrew walkforward 需要；quantbrew run 不需要"
    }
  },
  "definitions": {
    "strategyConfig": {
      "type": "object",
      "required": ["kind"],
      "properties": {
        "kind": {
          "type": "string",
          "enum": ["sma_cross", "buy_and_hold", "cs_momentum", "equal_weight_hold"]
        },
        "fast": {
          "type": "integer",
          "minimum": 1,
          "description": "仅 sma_cross 需要；必须小于 slow"
        },
        "slow": {
          "type": "integer",
          "minimum": 1,
          "description": "仅 sma_cross 需要；必须大于 fast"
        },
        "weight": {
          "type": "number",
          "exclusiveMinimum": 0,
          "maximum": 1,
          "description": "目标仓位权重，(0, 1]（equal_weight_hold 里是总仓位，实际每标的权重=weight/N）"
        },
        "lookback": {
          "type": "integer",
          "minimum": 2,
          "description": "仅 cs_momentum 需要：动量回看天数"
        },
        "top_k": {
          "type": "integer",
          "minimum": 1,
          "description": "仅 cs_momentum 需要：每次再平衡选取的标的数"
        },
        "rebalance_days": {
          "type": "integer",
          "minimum": 1,
          "description": "仅 cs_momentum 需要：每隔多少个交易日再平衡一次"
        }
      }
    },
    "walkForwardConfig": {
      "type": "object",
      "description": "walk-forward 样本外验证配置（SPEC-M4-增量.md）",
      "required": ["train_days", "test_days", "warmup_days", "metric", "grid"],
      "properties": {
        "train_days": { "type": "integer", "minimum": 126, "description": "训练窗长度（交易日）" },
        "test_days": { "type": "integer", "minimum": 21, "description": "测试窗长度（交易日）" },
        "warmup_days": {
          "type": "integer",
          "minimum": 0,
          "description": "SPEC-M4-增量.md §5：每个训练/测试窗预热的天数，让指标（如 lookback=250 的动量）在窗口内正常积累历史，不从零冷启动。真正的下界是动态的（网格中最大 lookback + 5），无法在 JSON Schema 里静态表达为一个固定数字——加载配置时若不足会报错并直接给出这次网格所需的建议值。"
        },
        "metric": {
          "type": "string",
          "enum": ["sharpe", "calmar", "total_return"],
          "description": "训练窗内选参依据"
        },
        "grid": {
          "type": "array",
          "minItems": 1,
          "items": { "$ref": "#/definitions/strategyConfig" },
          "description": "参数网格：每项是一份完整策略参数（同一个 strategyConfig 形状）"
        }
      }
    }
  }
}
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn parsed() -> Value {
        serde_json::from_str(SCHEMA_JSON).expect("SCHEMA_JSON 必须是合法 JSON")
    }

    #[test]
    fn schema_is_valid_json() {
        let _ = parsed();
    }

    /// SPEC-M3-增量.md §3.5-B："字段类型/范围/枚举与校验逻辑一致"——这个测试就是那个
    /// "绑在一起"的机制：schema 字符串是手写的，但这里断言它里面的每一个数字都等于
    /// 校验代码里的同一个常量，改一边不改另一边就会挂。
    ///
    /// 注意：这里全部用 `.as_f64()`/`.as_u64()` 取值后比较，不用 `assert_eq!` 直接比较
    /// `serde_json::Value` ——JSON 里写的整数字面量 `0` 解析成 `Number` 的 PosInt 变体，
    /// 而 `json!(0.0_f64)` 是 Float 变体，两者内部表示不同，`Value` 的 `PartialEq`
    /// 不会把它们判等，即使数值上相等，会导致这个绑定测试产生假阳性失败。
    #[test]
    fn schema_bounds_match_validation_consts() {
        let schema = parsed();

        assert_eq!(
            schema["properties"]["data"]["properties"]["files"]["minProperties"]
                .as_u64()
                .unwrap(),
            1
        );

        assert_eq!(
            schema["properties"]["engine"]["properties"]["initial_cash"]["exclusiveMinimum"]
                .as_f64()
                .unwrap(),
            crate::validate::INITIAL_CASH_MIN_EXCLUSIVE
        );
        assert_eq!(
            schema["properties"]["engine"]["properties"]["slippage_bps"]["minimum"]
                .as_f64()
                .unwrap(),
            crate::validate::MIN_NONNEGATIVE
        );
        assert_eq!(
            schema["properties"]["cost"]["properties"]["commission_bps"]["minimum"]
                .as_f64()
                .unwrap(),
            crate::validate::MIN_NONNEGATIVE
        );
        assert_eq!(
            schema["properties"]["cost"]["properties"]["min_commission"]["minimum"]
                .as_f64()
                .unwrap(),
            crate::validate::MIN_NONNEGATIVE
        );
        assert_eq!(
            schema["properties"]["cost"]["properties"]["stamp_bps"]["minimum"]
                .as_f64()
                .unwrap(),
            crate::validate::MIN_NONNEGATIVE
        );

        let strategy_props = &schema["definitions"]["strategyConfig"]["properties"];
        assert_eq!(
            strategy_props["fast"]["minimum"].as_u64().unwrap(),
            qb_strategies::MIN_SMA_WINDOW as u64
        );
        assert_eq!(
            strategy_props["slow"]["minimum"].as_u64().unwrap(),
            qb_strategies::MIN_SMA_WINDOW as u64
        );
        assert_eq!(
            strategy_props["weight"]["exclusiveMinimum"].as_f64().unwrap(),
            qb_strategies::WEIGHT_MIN_EXCLUSIVE
        );
        assert_eq!(
            strategy_props["weight"]["maximum"].as_f64().unwrap(),
            qb_strategies::WEIGHT_MAX_INCLUSIVE
        );
        assert_eq!(
            strategy_props["lookback"]["minimum"].as_u64().unwrap(),
            qb_strategies::MIN_LOOKBACK as u64
        );
        assert_eq!(
            strategy_props["top_k"]["minimum"].as_u64().unwrap(),
            qb_strategies::MIN_TOP_K as u64
        );
        assert_eq!(
            strategy_props["rebalance_days"]["minimum"].as_u64().unwrap(),
            qb_strategies::MIN_REBALANCE_DAYS as u64
        );

        let rules_enum = schema["properties"]["engine"]["properties"]["rules"]["enum"]
            .as_array()
            .unwrap();
        let rules_strs: Vec<&str> = rules_enum.iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(rules_strs, vec!["ashare", "crypto"]);

        let kind_enum = schema["definitions"]["strategyConfig"]["properties"]["kind"]["enum"]
            .as_array()
            .unwrap();
        let kind_strs: Vec<&str> = kind_enum.iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(kind_strs, vec!["sma_cross", "buy_and_hold", "cs_momentum", "equal_weight_hold"]);

        let wf_props = &schema["definitions"]["walkForwardConfig"]["properties"];
        assert_eq!(
            wf_props["train_days"]["minimum"].as_u64().unwrap(),
            crate::validate::MIN_TRAIN_DAYS as u64
        );
        assert_eq!(
            wf_props["test_days"]["minimum"].as_u64().unwrap(),
            crate::validate::MIN_TEST_DAYS as u64
        );
        assert_eq!(wf_props["grid"]["minItems"].as_u64().unwrap(), 1);

        let metric_enum = wf_props["metric"]["enum"].as_array().unwrap();
        let metric_strs: Vec<&str> = metric_enum.iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(metric_strs, crate::validate::VALID_METRICS.to_vec());
    }
}
