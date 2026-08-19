use qb_core::{CostModel, Side};

/// 冲击滑点配置（M19，可选特性；触发原因：小票评估在即，`quantbrew evaluate` 标的
/// 大多是流动性远逊于 `configs/` 既有演示配置的小市值票，一口订单吃掉当天成交额
/// 相当比例是真实风险，需要用一个数字量化）。
///
/// `slippage = base_bps + impact_k × (订单金额 / 该标的当日成交额)`——协调者派发时
/// 的原话把这称为"CostModel 新增可选 impact 滑点"，但字面上没有改 `CostModel` trait
/// 本身：`CostModel::fee` 的签名是 `(side, notional) -> f64`（一笔手续费的钱数），
/// 结构上没法表达"改变成交价格"这件事，而滑点恰恰是价格层面的调整，不是费用；
/// 引擎本来就有一个独立于 `CostModel` 的 `slippage_bps`（平坦滑点，见 `Engine` 字段
/// 文档），这次冲击滑点是它的自然延伸——同一个"改变成交价"的机制里再叠加一项
/// 随订单规模变化的分量，而不是塞进那个只管手续费的 trait 里。这是本次的裁量决定，
/// 不是误读需求，回报里会说明。
///
/// 向后兼容："不配 impact 时与现状逐字节一致"——`Default` 给 `impact_k=0.0`，
/// `impact_bps()` 在 `impact_k<=0.0` 时恒返回 `0.0`：这不是"两条代码路径，其中一条
/// 什么都不做"，而是同一个公式在 `impact_k=0` 时数学上就是恒零，调用方
/// （`Engine::execute_order`）永远走同一行代码，不需要 `if let Some(impact) = ...`
/// 这种分支——比 `RiskOverlay` 的"配了才构造"更简单，因为冲击滑点是纯函数、不跨日
/// 带状态，没有"不用就不必构造"的性能顾虑。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImpactConfig {
    pub impact_k: f64,
    /// 封顶（bps，非负）。`None` = 不封顶——但配置层（`qb-cli::validate`）要求
    /// `impact_k > 0.0` 时必须显式给出封顶，不允许"开了冲击但没有上限"这种容易在
    /// 极端小票/大单组合下产生离谱滑点却无人发现的配置（裁量决定，见回报）。
    pub cap_bps: Option<f64>,
}

impl Default for ImpactConfig {
    fn default() -> Self {
        ImpactConfig {
            impact_k: 0.0,
            cap_bps: None,
        }
    }
}

impl ImpactConfig {
    /// 按"订单金额 / 当日成交额"算出这一笔的冲击滑点（bps，非负）。
    ///
    /// `order_notional`：用**未叠加任何滑点的原始价格**（`today_bar.open`）× 委托
    /// 股数估算，不是叠加滑点后的成交价——理由见 `qb-engine::lib` 里 `execute_order`
    /// 调用本函数那一行的注释（避免"滑点由自己的大小决定"的自指循环，也避免
    /// `shrink_buy` 的二分搜索假设"价格在搜索过程中不变"被打破）。
    ///
    /// `daily_amount<=0`（真实停牌日/数据缺口的 0 成交额）或
    /// `order_notional<=0`（不应发生，但防御性处理）时返回 `0.0`——显式决定，不是
    /// 疏漏：没有成交额做分母，"这笔订单占当天成交额的比例"这个概念本身没有定义，
    /// 让它贡献 0 冲击（退化到只有 base_bps）比让 `f64` 除零产生 `inf`/`NaN` 一路
    /// 传染进成交价、现金、权益曲线安全得多——冲击滑点是可选的锦上添花特性，缺数据
    /// 时优雅退化到"不加成"，不是拒单或 panic。
    pub fn impact_bps(&self, order_notional: f64, daily_amount: f64) -> f64 {
        if self.impact_k <= 0.0 || daily_amount <= 0.0 || order_notional <= 0.0 {
            return 0.0;
        }
        let raw = self.impact_k * (order_notional / daily_amount);
        match self.cap_bps {
            Some(cap) => raw.min(cap.max(0.0)),
            None => raw,
        }
    }
}

/// bps 费率成本模型：佣金（有最低值）+ 卖出印花税。
///
/// SPEC §4 称之为 "AShareCost"，但费率公式本身（佣金 bps + 最低佣金 + 卖出印花税 bps）
/// 与市场规则（T+1/涨跌停/整手）正交，crypto 场景复用同一结构体、把 `stamp_bps`/
/// `min_commission` 配成 0 即可，未单独实现 CryptoCost（裁量决定，见项目说明第 8 条）。
pub struct AShareCost {
    pub commission_bps: f64,
    pub min_commission: f64,
    /// 印花税只对卖出收取（SPEC §4）。ETF 应配置为 0。
    pub stamp_bps: f64,
}

impl Default for AShareCost {
    fn default() -> Self {
        AShareCost {
            commission_bps: 2.5,
            min_commission: 5.0,
            stamp_bps: 5.0,
        }
    }
}

impl CostModel for AShareCost {
    fn fee(&self, side: Side, notional: f64) -> f64 {
        let commission = (notional * self.commission_bps / 10_000.0).max(self.min_commission);
        let stamp = match side {
            Side::Buy => 0.0,
            Side::Sell => notional * self.stamp_bps / 10_000.0,
        };
        commission + stamp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buy_fee_floor_regime() {
        let cost = AShareCost::default();
        // notional=5,000: 5000*0.00025=1.25 < min_commission(5.0) -> 走最低佣金
        let fee = cost.fee(Side::Buy, 5_000.0);
        assert!((fee - 5.0).abs() < 1e-9);
    }

    #[test]
    fn buy_fee_proportional_regime() {
        let cost = AShareCost::default();
        // notional=100,000: 100000*0.00025=25.0 > min_commission(5.0) -> 走比例佣金
        let fee = cost.fee(Side::Buy, 100_000.0);
        assert!((fee - 25.0).abs() < 1e-9);
    }

    #[test]
    fn sell_fee_includes_stamp_duty() {
        let cost = AShareCost::default();
        // notional=100,000: 佣金 25.0 + 印花税 100000*0.0005=50.0 = 75.0
        let fee = cost.fee(Side::Sell, 100_000.0);
        assert!((fee - 75.0).abs() < 1e-9);
    }

    #[test]
    fn etf_cost_model_has_no_stamp_duty() {
        let cost = AShareCost {
            commission_bps: 2.5,
            min_commission: 5.0,
            stamp_bps: 0.0,
        };
        let fee = cost.fee(Side::Sell, 100_000.0);
        assert!((fee - 25.0).abs() < 1e-9);
    }

    #[test]
    fn default_impact_config_is_a_zero_no_op() {
        let cfg = ImpactConfig::default();
        assert_eq!(cfg.impact_k, 0.0);
        assert_eq!(cfg.cap_bps, None);
        // 即使传一笔"参与率"很夸张的订单，impact_k=0 时也恒返回 0——这是"不配 impact
        // 时与现状逐字节一致"的数学基础，不是靠额外的 if 分支实现的。
        assert_eq!(cfg.impact_bps(500_000.0, 1_000_000.0), 0.0);
    }

    /// 手算黄金测试：小票单日成交额 500 万元，一笔订单金额 50 万元（参与率 10%），
    /// impact_k=200，无封顶。
    /// impact_bps = 200 × (500,000 / 5,000,000) = 200 × 0.1 = 20.0 bps。
    #[test]
    fn golden_large_order_against_thin_turnover_hand_calculation() {
        let cfg = ImpactConfig {
            impact_k: 200.0,
            cap_bps: None,
        };
        let impact = cfg.impact_bps(500_000.0, 5_000_000.0);
        assert!(
            (impact - 20.0).abs() < 1e-9,
            "手算应为 20.0 bps，实得 {impact}"
        );
    }

    /// 同一笔订单，加一个 15 bps 的封顶——冲击应该被压到 15.0，不是原始的 20.0。
    #[test]
    fn golden_impact_is_clamped_to_configured_cap() {
        let cfg = ImpactConfig {
            impact_k: 200.0,
            cap_bps: Some(15.0),
        };
        let impact = cfg.impact_bps(500_000.0, 5_000_000.0);
        assert!(
            (impact - 15.0).abs() < 1e-9,
            "应该被封顶到 15.0，实得 {impact}"
        );
    }

    #[test]
    fn impact_is_zero_when_daily_amount_is_zero_not_inf_or_nan() {
        let cfg = ImpactConfig {
            impact_k: 200.0,
            cap_bps: None,
        };
        let impact = cfg.impact_bps(500_000.0, 0.0);
        assert_eq!(
            impact, 0.0,
            "0 成交额（真实停牌日/数据缺口）应该退化为 0 冲击，不是 inf/NaN"
        );
        assert!(!impact.is_nan() && impact.is_finite());
    }

    #[test]
    fn impact_is_zero_when_order_notional_is_zero_or_negative() {
        let cfg = ImpactConfig {
            impact_k: 200.0,
            cap_bps: None,
        };
        assert_eq!(cfg.impact_bps(0.0, 5_000_000.0), 0.0);
        assert_eq!(cfg.impact_bps(-100.0, 5_000_000.0), 0.0);
    }

    #[test]
    fn negative_cap_is_treated_as_zero_not_a_negative_slippage() {
        // 防御性：如果配置里不小心写了个负数封顶，不应该产生"负滑点"（相当于倒贴钱
        // 成交），钳到 0 而不是让 `raw.min(负数)` 直接把冲击变成负的。
        let cfg = ImpactConfig {
            impact_k: 200.0,
            cap_bps: Some(-5.0),
        };
        let impact = cfg.impact_bps(500_000.0, 5_000_000.0);
        assert_eq!(impact, 0.0);
    }
}
