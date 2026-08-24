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
      "description": "SPEC-M26-增量.md §4：mode 决定这一段其余字段怎么解释。mode 缺省/=\"files\" 时是现状（手写 symbol->CSV 映射，逐字节零回归）；mode=\"universe\" 时改为按清单目录+日线目录动态装配标的池（5000+ 标的规模，不再手写 files）。",
      "properties": {
        "mode": {
          "type": "string",
          "enum": ["files", "universe"],
          "default": "files",
          "description": "files（缺省）| universe（SPEC-M26-增量.md §4）"
        },
        "files": {
          "type": "object",
          "additionalProperties": { "type": "string" },
          "description": "symbol -> CSV 路径。mode=\"files\" 时必填且至少一个品种；mode=\"universe\" 时忽略（留空）。"
        },
        "data_dir": {
          "type": "string",
          "description": "mode=\"universe\" 必填：日线目录（`{symbol}_daily.csv` 命名约定）。mode=\"files\" 时忽略。"
        },
        "universe_manifest_dir": {
          "type": "string",
          "description": "mode=\"universe\" 时二选一之一（跟 history_manifest_dir 互斥）：清单快照目录（QuantScout `YYYY-MM-DD.csv` 归档约定），只取文件名最新的一份，套用到数据集整个历史区间（SPEC-M26-增量.md §8 阶段1，如实披露入场前视偏差）。mode=\"files\" 时忽略。"
        },
        "history_manifest_dir": {
          "type": "string",
          "description": "mode=\"universe\" 时二选一之一（跟 universe_manifest_dir 互斥）：清单快照目录，但消费目录里全部 `YYYY-MM-DD.csv` 月度清单快照，逐回测日取“≤该日最近的一份月度清单”确定当日成员（SPEC-M26-增量.md §8 阶段3：逐清单时点解析，覆盖 2015-01 起全部历史区间）。仍然只消除入场前视偏差，退市幸存者偏差 0 消除。mode=\"files\" 时忽略。"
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
      },
      "allOf": [
        {
          "if": {
            "properties": { "mode": { "const": "universe" } },
            "required": ["mode"]
          },
          "then": {
            "required": ["data_dir"],
            "oneOf": [
              {
                "required": ["universe_manifest_dir"],
                "not": { "required": ["history_manifest_dir"] }
              },
              {
                "required": ["history_manifest_dir"],
                "not": { "required": ["universe_manifest_dir"] }
              }
            ]
          },
          "else": {
            "required": ["files"],
            "properties": {
              "files": { "minProperties": 1 }
            }
          }
        }
      ]
    },
    "engine": {
      "type": "object",
      "required": ["initial_cash", "rules"],
      "properties": {
        "initial_cash": { "type": "number", "exclusiveMinimum": 0 },
        "rules": { "type": "string", "enum": ["ashare", "crypto"] },
        "slippage_bps": { "type": "number", "minimum": 0, "default": 0 },
        "cash_yield_annual_pct": {
          "type": "number",
          "minimum": 0,
          "maximum": 20,
          "description": "M25 闲置现金收益建模，可选：现金按日利率计息，daily = cash × (annual_pct/100) / 252（252 交易日年化约定）。只对正现金计息。缺省 = 不计息（与不配置这一项完全等价，零回归）。合法范围 [0,20]（防止手滑把百分比意图打成十进制小数，如误填 150）。"
        }
      }
    },
    "cost": {
      "type": "object",
      "required": ["commission_bps", "min_commission"],
      "properties": {
        "commission_bps": { "type": "number", "minimum": 0 },
        "min_commission": { "type": "number", "minimum": 0 },
        "stamp_bps": { "type": "number", "minimum": 0, "default": 0 },
        "impact_k": {
          "type": "number",
          "minimum": 0,
          "default": 0,
          "description": "M19 冲击滑点系数，可选：impact_bps = impact_k × (订单金额/该标的当日成交额)。缺省 0 = 不启用（与不配置这一项完全等价）。> 0 时必须同时给出 impact_cap_bps（校验时强制要求，防止无上限的冲击滑点在小票+大单场景下产生离谱数字）。"
        },
        "impact_cap_bps": {
          "type": "number",
          "minimum": 0,
          "description": "冲击滑点封顶（bps），可选。impact_k > 0 时必填。"
        }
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
    },
    "risk": {
      "$ref": "#/definitions/riskConfig",
      "description": "SPEC-M5-增量.md §3：风控叠加层，整段可选（缺省=无叠加层）。三项各自独立可选，但同一项内部的字段必须成对出现或成对不出现（max_drawdown/cooldown_days 一组，vol_target_annual/vol_lookback 一组）。同时作用于 strategy 与 benchmark。"
    },
    "exit": {
      "$ref": "#/definitions/exitConfig",
      "description": "SPEC-M24-增量.md §3/§8：止损/止盈退出插槽，整段可选（缺省=无插槽）。三类规则（stop_loss_pct/trailing_stop_pct/time_stop_days）各自独立可选。责任链里跟在风控叠加层之后（链序固定 [risk, exit]）。默认只作用于 strategy，不作用于 benchmark（同 [risk] 的 apply_to_benchmark 理由）。"
    },
    "paper": {
      "$ref": "#/definitions/paperConfig",
      "description": "SPEC-M6-增量.md §2：quantbrew paper 需要；run/walkforward 不需要。paper 复用 [strategy]/[benchmark]/[risk] 装配，本段只补起点日期与台账目录。"
    },
    "significance": {
      "$ref": "#/definitions/significanceConfig",
      "description": "SPEC-M7-增量.md：统计显著性检验（bootstrap 置信区间 + 多重检验校正），整段可选（缺省=不计算，run/walkforward 输出逐字节不变）。同时作用于 quantbrew run 与 walkforward。"
    }
  },
  "definitions": {
    "strategyConfig": {
      "type": "object",
      "required": ["kind"],
      "properties": {
        "kind": {
          "type": "string",
          "enum": ["sma_cross", "buy_and_hold", "cs_momentum", "equal_weight_hold", "factor_combo", "mean_reversion", "fixed_weight"]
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
          "description": "目标仓位权重，(0, 1]（equal_weight_hold/mean_reversion 里是总仓位，实际每标的权重=weight/N；factor_combo 同 cs_momentum 语义）"
        },
        "lookback": {
          "type": "integer",
          "minimum": 2,
          "description": "cs_momentum 需要：动量回看天数（下界 2）；mean_reversion 需要：z-score 窗口（下界 5，跟 zscore 因子共用下界，比这里的 schema 全局最小值更严，加载配置时按 mean_reversion 单独校验）"
        },
        "top_k": {
          "type": "integer",
          "minimum": 1,
          "description": "cs_momentum / factor_combo 需要：每次再平衡选取的标的数"
        },
        "rebalance_days": {
          "type": "integer",
          "minimum": 1,
          "description": "cs_momentum / factor_combo 需要：每隔多少个交易日再平衡一次"
        },
        "factors": {
          "type": "array",
          "minItems": 1,
          "items": { "$ref": "#/definitions/factorEntry" },
          "description": "仅 factor_combo 需要（SPEC-M5-增量.md §2）：[[strategy.factors]] 数组，每项一个因子（name/lookback/weight）。因子权重不要求归一，只有相对比例有意义。"
        },
        "entry_z": {
          "type": "number",
          "description": "仅 mean_reversion 需要（SPEC-M8-增量.md §2）：z <= entry_z 时建仓（超卖买入）。必须 < 0 且 < exit_z，加载配置时校验。"
        },
        "exit_z": {
          "type": "number",
          "description": "仅 mean_reversion 需要（SPEC-M8-增量.md §2）：z >= exit_z 时清仓（回归离场）。必须 > entry_z，加载配置时校验。"
        },
        "rank_buffer": {
          "type": "integer",
          "minimum": 0,
          "default": 0,
          "description": "cs_momentum / factor_combo 可选（SPEC-M9-增量.md §1）：排名缓冲带宽度，缺省 0（现行为，零回归）。已持仓标的跌出 top_k 后，只要名次仍在 top_(top_k+rank_buffer) 内就继续持有，用来抑制排名边界附近的高频进出。"
        },
        "min_hold_days": {
          "type": "integer",
          "minimum": 0,
          "default": 0,
          "description": "cs_momentum / factor_combo 可选（SPEC-M9-增量.md §1）：新建仓位最短持有交易日数，缺省 0（不限制，零回归）。"
        },
        "sizing_kind": {
          "type": "string",
          "enum": ["equal_weight", "inverse_volatility"],
          "default": "equal_weight",
          "description": "cs_momentum / factor_combo 可选（SPEC-M23-增量.md §5）：仓位算法种类，缺省 equal_weight（零回归，逐字节等价于不配置这个字段）。inverse_volatility 需要同时给出 sizing_lookback。"
        },
        "sizing_lookback": {
          "type": "integer",
          "minimum": 2,
          "description": "仅 sizing_kind=\"inverse_volatility\" 需要（SPEC-M23-增量.md §5）：波动率估计窗口（日收益率样本数，下界 2——样本标准差 ddof=1 至少需要 2 个样本）。历史不足这个窗口的入选标的退化为参与等权分摊，不报错。"
        },
        "symbol": {
          "type": "string",
          "description": "仅 [benchmark] 且 data.mode=\"files\" 时可设（#26 amihud 复测任务书第一步）：单独装配一份只含这一个标的的市场数据跑 buy_and_hold 基准，不复用策略侧（可能多标的）的市场数据。必须是 [data.files] 里已声明的标的之一；设置时 kind 必须是 \"buy_and_hold\"；universe 模式下不支持（该模式固定用 UNIVERSE_DEFAULT_BENCHMARK_SYMBOL）；[strategy]/walkforward.grid 也不支持这个字段（只对 benchmark 有意义）。未设置=现状零回归。"
        },
        "targets": {
          "type": "object",
          "additionalProperties": { "type": "number", "exclusiveMinimum": 0 },
          "minProperties": 1,
          "description": "仅 fixed_weight 需要（SPEC-M29-增量.md §1）：symbol -> 目标权重表，例如 { \"518880\" = 0.25, \"511010\" = 0.25 }。每个标的必须是 data.files 里已声明的标的之一（加载配置时校验，因为这条跨字段规则需要同时看到 data.files）。权重和 ∈ (0, 1.0]（差额为隐含现金留存，不需要显式声明）；每个标的的权重必须 > 0。首个可交易日建仓至目标权重，此后每 rebalance_days 个交易日重新广播同一份目标权重（漂移自然回正）。标的当日无 bar（停牌/未上市）时该标的当轮跳过，不影响其他标的。"
        }
      }
    },
    "factorEntry": {
      "type": "object",
      "required": ["name", "lookback", "weight"],
      "properties": {
        "name": {
          "type": "string",
          "enum": ["momentum", "reversal", "low_volatility", "zscore", "max", "amihud_illiq", "high_52w"],
          "description": "因子注册表：momentum/reversal/max/amihud_illiq/high_52w 的 lookback 下界是 2，low_volatility/zscore 的下界是 5（各自不同，加载配置时按具体因子校验）。SPEC-M27-增量.md §1：max=彩票效应(-窗口内最大日收益率，缺省 lookback=20)，amihud_illiq=非流动性(mean(|r|/amount)，amount<=0 跳过，有效样本<lookback/2 返回 None，缺省 20)，high_52w=52 周高点锚定(adj_close/rolling_max(adj_close)，缺省 252)"
        },
        "lookback": { "type": "integer", "minimum": 2, "description": "该因子自己的回看窗口；low_volatility/zscore 实际下界更高（5），schema 里只能表达全部因子共同的最小下界" },
        "weight": { "type": "number", "description": "该因子在综合分里的线性权重，有限且非零，不要求归一，可以为负（反向贡献）" }
      }
    },
    "riskConfig": {
      "type": "object",
      "description": "SPEC-M5-增量.md §3：三项独立可选。",
      "properties": {
        "max_drawdown": { "type": "number", "exclusiveMinimum": 0, "maximum": 1, "description": "组合回撤熔断阈值（相对权益峰值）；必须与 cooldown_days 一起配置" },
        "cooldown_days": { "type": "integer", "minimum": 1, "description": "熔断后冷静期（交易日）；必须与 max_drawdown 一起配置" },
        "vol_target_annual": { "type": "number", "exclusiveMinimum": 0, "description": "年化波动率目标；必须与 vol_lookback 一起配置" },
        "vol_lookback": { "type": "integer", "minimum": 2, "description": "实现波动率窗口（日）；必须与 vol_target_annual 一起配置" },
        "max_position_weight": { "type": "number", "exclusiveMinimum": 0, "maximum": 1, "description": "单标的目标权重上限，可单独配置" },
        "apply_to_benchmark": {
          "type": "boolean",
          "default": false,
          "description": "coordinator 裁决（M5 收尾）：默认 false，[risk] 只作用于 [strategy]，不作用于 [benchmark]（基准被熔断后永久空仓会失去作为参照系的可比性）。显式设 true 时两侧同风控，适用于\"同风控条件下策略 vs 等权\"的公平对比场景。"
        }
      }
    },
    "exitConfig": {
      "type": "object",
      "description": "SPEC-M24-增量.md §3/§8：三类规则独立可选，没有成对关系（每类各自只有一个数值参数）。",
      "properties": {
        "trigger": { "type": "string", "enum": ["low", "close"], "default": "low", "description": "触发价来源：low（缺省，贴近盘中止损单语义）| close（更保守）。三类规则统一用同一个触发价来源。" },
        "stop_loss_pct": { "type": "number", "exclusiveMinimum": 0, "maximum": 1, "description": "固定百分比止损：(entry_price - 触发价)/entry_price >= stop_loss_pct 时触发。entry_price 用原始价（Position.avg_cost 口径），公司行为发生当日跳过评估（除权陷阱护栏）。" },
        "trailing_stop_pct": { "type": "number", "exclusiveMinimum": 0, "maximum": 1, "description": "移动止盈：(highest_price - 触发价)/highest_price >= trailing_stop_pct 时触发。highest_price 是持有期内滚动最高（原始价）。" },
        "time_stop_days": { "type": "integer", "minimum": 1, "description": "时间止损：持有满 time_stop_days 个交易日后，若累计收益 <= 0（跑输即退，达标线固定为 0）则触发。" },
        "exit_cooldown_days": { "type": "integer", "minimum": 0, "default": 0, "description": "再入场冷静期（交易日），缺省 0 = 清仓后可立即重新入场。触发日/清仓日算第 1 天。" },
        "apply_to_benchmark": {
          "type": "boolean",
          "default": false,
          "description": "同 [risk] 的理由：默认 false，[exit] 只作用于 [strategy]，不作用于 [benchmark]。"
        }
      }
    },
    "paperConfig": {
      "type": "object",
      "description": "SPEC-M6-增量.md §2：quantbrew paper init/step/status 共用的配置段。",
      "required": ["inception_date", "ledger_dir"],
      "properties": {
        "inception_date": { "type": "string", "format": "date", "description": "模拟盘固定起点（每日重跑都从这天开始），TOML 日期字面量（YYYY-MM-DD，不加引号）" },
        "ledger_dir": { "type": "string", "description": "台账目录：ledger_dir/ledger.jsonl（+ --rebase 时的 ledger.jsonl.bak）；非空路径，相对于当前工作目录" }
      }
    },
    "significanceConfig": {
      "type": "object",
      "description": "SPEC-M7-增量.md：两个字段都可选，各自有缺省值——写 [significance]（空表）就等价于用默认的 2000 次重采样 + 种子 42。",
      "properties": {
        "bootstrap_samples": { "type": "integer", "minimum": 200, "maximum": 100000, "default": 2000, "description": "bootstrap 重采样次数" },
        "bootstrap_seed": { "type": "integer", "minimum": 0, "default": 42, "description": "自实现 LCG 的种子，确定性红线：同配置必须逐字节同输出" }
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
        "embargo_days": {
          "type": "integer",
          "minimum": 0,
          "default": 0,
          "description": "M19：训练窗尾与测试窗头之间空出的交易日数（隔离带，防止训练/测试边界附近的信息渗漏）。可选，缺省 0 = 不空出（与不配置这一项完全等价，零回归）。"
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

        // SPEC-M26-增量.md §4：`data.mode` 枚举跟 `qb_cli::config::DATA_MODE_NAMES`
        // 绑在一起（新增 mode 变体两处一起改）。
        let mode_enum = schema["properties"]["data"]["properties"]["mode"]["enum"]
            .as_array()
            .unwrap();
        let mode_strs: Vec<&str> = mode_enum.iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(mode_strs, crate::config::DATA_MODE_NAMES.to_vec());

        // files 的 minProperties=1 现在挂在"非 universe 分支"的条件校验里（`allOf`/
        // `else`），不是无条件的顶层约束——universe 模式下 files 允许留空。
        assert_eq!(
            schema["properties"]["data"]["allOf"][0]["else"]["properties"]["files"]
                ["minProperties"]
                .as_u64()
                .unwrap(),
            1
        );
        // universe 模式下 data_dir 无条件必填（跟 `validate::validate_common` 的分支
        // 校验绑在一起，不是各自演化）；universe_manifest_dir/history_manifest_dir
        // 是 SPEC-M26-增量.md §8 阶段1/阶段3 的二选一（`oneOf` 两支各自要求其中一个、
        // 排斥另一个），这里逐支断言字段名，不是只看顶层 `required`。
        let then_clause = &schema["properties"]["data"]["allOf"][0]["then"];
        let universe_required: Vec<&str> = then_clause["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(universe_required, vec!["data_dir"]);

        let one_of = then_clause["oneOf"].as_array().unwrap();
        assert_eq!(one_of.len(), 2);
        fn str_array(v: &serde_json::Value) -> Vec<&str> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap())
                .collect()
        }
        assert_eq!(
            str_array(&one_of[0]["required"]),
            vec!["universe_manifest_dir"]
        );
        assert_eq!(
            str_array(&one_of[0]["not"]["required"]),
            vec!["history_manifest_dir"]
        );
        assert_eq!(
            str_array(&one_of[1]["required"]),
            vec!["history_manifest_dir"]
        );
        assert_eq!(
            str_array(&one_of[1]["not"]["required"]),
            vec!["universe_manifest_dir"]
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
        assert_eq!(
            schema["properties"]["cost"]["properties"]["impact_k"]["minimum"]
                .as_f64()
                .unwrap(),
            crate::validate::MIN_NONNEGATIVE
        );
        assert_eq!(
            schema["properties"]["cost"]["properties"]["impact_cap_bps"]["minimum"]
                .as_f64()
                .unwrap(),
            crate::validate::MIN_NONNEGATIVE
        );
        // --- M25：engine.cash_yield_annual_pct 绑定 ---
        assert_eq!(
            schema["properties"]["engine"]["properties"]["cash_yield_annual_pct"]["minimum"]
                .as_f64()
                .unwrap(),
            crate::validate::CASH_YIELD_ANNUAL_PCT_MIN_INCLUSIVE
        );
        assert_eq!(
            schema["properties"]["engine"]["properties"]["cash_yield_annual_pct"]["maximum"]
                .as_f64()
                .unwrap(),
            crate::validate::CASH_YIELD_ANNUAL_PCT_MAX_INCLUSIVE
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
            strategy_props["weight"]["exclusiveMinimum"]
                .as_f64()
                .unwrap(),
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
            strategy_props["rebalance_days"]["minimum"]
                .as_u64()
                .unwrap(),
            qb_strategies::MIN_REBALANCE_DAYS as u64
        );
        // SPEC-M9-增量.md §1：rank_buffer/min_hold_days 没有专门的校验常量（任何
        // usize 都合法，0 是缺省值），这里直接钉住 schema 里写的字面值——0 既是
        // 下界也是缺省值，跟 `qb-cli::validate::build_strategy` 里的
        // `unwrap_or(0)` 保持一致。
        assert_eq!(
            strategy_props["rank_buffer"]["minimum"].as_u64().unwrap(),
            0
        );
        assert_eq!(
            strategy_props["rank_buffer"]["default"].as_u64().unwrap(),
            0
        );
        assert_eq!(
            strategy_props["min_hold_days"]["minimum"].as_u64().unwrap(),
            0
        );
        assert_eq!(
            strategy_props["min_hold_days"]["default"].as_u64().unwrap(),
            0
        );

        // SPEC-M23-增量.md §5：sizing_kind 的合法取值集合、sizing_lookback 的下界，
        // 跟 `qb_strategies::{SIZING_KIND_NAMES, MIN_SIZING_LOOKBACK}` 绑在一起。
        let sizing_kind_enum = strategy_props["sizing_kind"]["enum"].as_array().unwrap();
        let sizing_kind_strs: Vec<&str> = sizing_kind_enum
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(sizing_kind_strs, qb_strategies::SIZING_KIND_NAMES.to_vec());
        assert_eq!(
            strategy_props["sizing_lookback"]["minimum"]
                .as_u64()
                .unwrap(),
            qb_strategies::MIN_SIZING_LOOKBACK as u64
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
        assert_eq!(
            kind_strs,
            vec![
                "sma_cross",
                "buy_and_hold",
                "cs_momentum",
                "equal_weight_hold",
                "factor_combo",
                "mean_reversion",
                "fixed_weight"
            ]
        );

        // SPEC-M29-增量.md §1：targets 的单个权重下界跟 qb_strategies 的
        // WEIGHT_MIN_EXCLUSIVE 绑在一起（跟其它 exclusiveMinimum 绑定测试同一个模式）。
        assert_eq!(
            strategy_props["targets"]["additionalProperties"]["exclusiveMinimum"]
                .as_f64()
                .unwrap(),
            qb_strategies::WEIGHT_MIN_EXCLUSIVE
        );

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

        // --- SPEC-M5-增量.md §2/§3：factorEntry / riskConfig 绑定测试 ---

        let factor_name_enum = schema["definitions"]["factorEntry"]["properties"]["name"]["enum"]
            .as_array()
            .unwrap();
        let factor_name_strs: Vec<&str> = factor_name_enum
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            factor_name_strs,
            qb_strategies::FactorKind::ALL_NAMES.to_vec()
        );

        let risk_props = &schema["definitions"]["riskConfig"]["properties"];
        assert_eq!(
            risk_props["max_drawdown"]["exclusiveMinimum"]
                .as_f64()
                .unwrap(),
            crate::validate::MAX_DRAWDOWN_MIN_EXCLUSIVE
        );
        assert_eq!(
            risk_props["max_drawdown"]["maximum"].as_f64().unwrap(),
            crate::validate::MAX_DRAWDOWN_MAX_INCLUSIVE
        );
        assert_eq!(
            risk_props["cooldown_days"]["minimum"].as_u64().unwrap(),
            crate::validate::MIN_COOLDOWN_DAYS as u64
        );
        assert_eq!(
            risk_props["vol_target_annual"]["exclusiveMinimum"]
                .as_f64()
                .unwrap(),
            crate::validate::VOL_TARGET_ANNUAL_MIN_EXCLUSIVE
        );
        assert_eq!(
            risk_props["vol_lookback"]["minimum"].as_u64().unwrap(),
            crate::validate::MIN_VOL_LOOKBACK as u64
        );
        assert_eq!(
            risk_props["max_position_weight"]["exclusiveMinimum"]
                .as_f64()
                .unwrap(),
            crate::validate::MAX_POSITION_WEIGHT_MIN_EXCLUSIVE
        );
        assert_eq!(
            risk_props["max_position_weight"]["maximum"]
                .as_f64()
                .unwrap(),
            crate::validate::MAX_POSITION_WEIGHT_MAX_INCLUSIVE
        );
        // coordinator 裁决（M5 收尾）："[risk] 默认只作用于 strategy"——schema 里的
        // default 必须是 false，跟 `qb_cli::config::RiskConfig::apply_to_benchmark`
        // 的 `#[serde(default)]`（bool 的 `Default` 即 false）保持一致，不是凭空写的。
        assert_eq!(
            risk_props["apply_to_benchmark"]["type"].as_str().unwrap(),
            "boolean"
        );
        assert!(
            !risk_props["apply_to_benchmark"]["default"]
                .as_bool()
                .unwrap()
        );

        // --- SPEC-M24-增量.md §3/§8：exitConfig 绑定 ---
        assert_eq!(
            schema["properties"]["exit"]["$ref"].as_str().unwrap(),
            "#/definitions/exitConfig"
        );
        let exit_props = &schema["definitions"]["exitConfig"]["properties"];
        let trigger_enum: Vec<&str> = exit_props["trigger"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(trigger_enum, crate::validate::VALID_EXIT_TRIGGERS.to_vec());
        assert_eq!(
            exit_props["stop_loss_pct"]["exclusiveMinimum"]
                .as_f64()
                .unwrap(),
            crate::validate::STOP_LOSS_PCT_MIN_EXCLUSIVE
        );
        assert_eq!(
            exit_props["stop_loss_pct"]["maximum"].as_f64().unwrap(),
            crate::validate::STOP_LOSS_PCT_MAX_INCLUSIVE
        );
        assert_eq!(
            exit_props["trailing_stop_pct"]["exclusiveMinimum"]
                .as_f64()
                .unwrap(),
            crate::validate::TRAILING_STOP_PCT_MIN_EXCLUSIVE
        );
        assert_eq!(
            exit_props["trailing_stop_pct"]["maximum"].as_f64().unwrap(),
            crate::validate::TRAILING_STOP_PCT_MAX_INCLUSIVE
        );
        assert_eq!(
            exit_props["time_stop_days"]["minimum"].as_u64().unwrap(),
            crate::validate::MIN_TIME_STOP_DAYS as u64
        );
        assert_eq!(
            exit_props["apply_to_benchmark"]["type"].as_str().unwrap(),
            "boolean"
        );
        assert!(
            !exit_props["apply_to_benchmark"]["default"]
                .as_bool()
                .unwrap()
        );

        // --- SPEC-M6-增量.md §2：paperConfig 绑定 ---
        // 没有数值型边界要跟 validate.rs 的常量绑（inception_date/ledger_dir 都不是
        // 数字），但至少要保证 `$ref` 真的指向那份定义、必填字段跟
        // `validate::validate_paper_config` 的必需项一致——不然 schema 会骗 Agent
        // 生成一份"看起来合法、实际会被拒绝"的配置。
        assert_eq!(
            schema["properties"]["paper"]["$ref"].as_str().unwrap(),
            "#/definitions/paperConfig"
        );
        let paper_required = schema["definitions"]["paperConfig"]["required"]
            .as_array()
            .unwrap();
        let paper_required_strs: Vec<&str> =
            paper_required.iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(paper_required_strs, vec!["inception_date", "ledger_dir"]);
        assert_eq!(
            schema["definitions"]["paperConfig"]["properties"]["inception_date"]["type"]
                .as_str()
                .unwrap(),
            "string"
        );
        assert_eq!(
            schema["definitions"]["paperConfig"]["properties"]["ledger_dir"]["type"]
                .as_str()
                .unwrap(),
            "string"
        );

        // --- SPEC-M7-增量.md §3：significanceConfig 绑定 ---
        assert_eq!(
            schema["properties"]["significance"]["$ref"]
                .as_str()
                .unwrap(),
            "#/definitions/significanceConfig"
        );
        let sig_props = &schema["definitions"]["significanceConfig"]["properties"];
        assert_eq!(
            sig_props["bootstrap_samples"]["minimum"].as_u64().unwrap(),
            crate::validate::MIN_BOOTSTRAP_SAMPLES as u64
        );
        assert_eq!(
            sig_props["bootstrap_samples"]["maximum"].as_u64().unwrap(),
            crate::validate::MAX_BOOTSTRAP_SAMPLES as u64
        );
        assert_eq!(
            sig_props["bootstrap_samples"]["default"].as_u64().unwrap(),
            crate::significance::DEFAULT_BOOTSTRAP_SAMPLES as u64
        );
        assert_eq!(
            sig_props["bootstrap_seed"]["default"].as_u64().unwrap(),
            crate::significance::DEFAULT_BOOTSTRAP_SEED
        );
    }
}
