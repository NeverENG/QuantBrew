use qb_core::{CostModel, Side};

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
}
