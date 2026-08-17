//! qb-core: 领域类型与 trait 定义（SPEC-M1 §3）。
//!
//! 这是全 workspace 的地基 crate。签名即契约：`Symbol`/`Bar`/`Side`/`Order`/`Fill`/
//! `Rejection`/`Position`/`Portfolio`/`Signal`/`Ctx`/`Strategy`/`CostModel`/
//! `Validated`/`TradingRules` 的名字与字段均照抄 SPEC §3，不得改名。
//!
//! 本 crate 刻意保持零业务智能：不知道具体市场规则、不知道具体策略、不做任何 IO。

use std::collections::BTreeMap;
use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// 品种标识符。`#[serde(transparent)]` 使其在 JSON 中（含作为 BTreeMap key 时）
/// 直接序列化为普通字符串，而不是 `{"0": "..."}`。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Symbol(pub String);

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<&str> for Symbol {
    fn from(s: &str) -> Self {
        Symbol(s.to_string())
    }
}

impl From<String> for Symbol {
    fn from(s: String) -> Self {
        Symbol(s)
    }
}

/// 一根日线 bar。价格为前复权价（复权在数据侧完成，内核不再复权，见 SPEC §2）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub date: NaiveDate,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub amount: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Buy,
    Sell,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Side::Buy => write!(f, "buy"),
            Side::Sell => write!(f, "sell"),
        }
    }
}

/// 订单：由策略信号在 T 日收盘后生成，最早在 T+1 日开盘撮合。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Order {
    pub symbol: Symbol,
    pub side: Side,
    pub shares: f64,
    pub signal_date: NaiveDate,
}

/// 成交回报。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub symbol: Symbol,
    pub side: Side,
    pub shares: f64,
    pub price: f64,
    pub fee: f64,
    pub date: NaiveDate,
}

/// 拒单记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rejection {
    pub order: Order,
    pub reason: String,
    pub date: NaiveDate,
}

/// 单一品种持仓。`sellable` 是 T+1 规则的核心字段：今日可卖数量。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Position {
    pub shares: f64,
    pub avg_cost: f64,
    /// T+1: 今日可卖数量。买入当日不增加，隔夜（日终）解锁为 `shares`。
    pub sellable: f64,
}

/// 账户：现金 + 持仓集合。用 BTreeMap 保证遍历序确定（SPEC §0.2 禁止 HashMap 迭代序影响结果）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Portfolio {
    pub cash: f64,
    pub positions: BTreeMap<Symbol, Position>,
}

impl Portfolio {
    pub fn new(initial_cash: f64) -> Self {
        Portfolio {
            cash: initial_cash,
            positions: BTreeMap::new(),
        }
    }
}

/// 策略产出：目标仓位权重（declarative）。0.0 = 清仓，0.5 = 五成仓。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    pub symbol: Symbol,
    pub target_weight: f64,
}

/// 策略上下文：只读视图。策略拿不到未来数据——引擎只喂到当前 bar，这是架构级防前视保证。
pub struct Ctx<'a> {
    pub date: NaiveDate,
    /// 当日各品种 bar（只包含今天有行情的品种）。
    pub bars: &'a BTreeMap<Symbol, Bar>,
    pub portfolio: &'a Portfolio,
    pub equity: f64,
}

pub trait Strategy {
    fn on_session_close(&mut self, ctx: &Ctx) -> Vec<Signal>;
    fn name(&self) -> &str;
}

pub trait CostModel {
    /// 返回该笔成交的费用（绝对额，非 bps）。
    fn fee(&self, side: Side, notional: f64) -> f64;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Validated {
    Pass(Order),
    Adjusted(Order, String),
    Reject(String),
}

/// 手数取整、T+1 可卖检查、涨跌停检查——仅此三项（trait 文档即责任边界）。
/// 现金是否充足不属于本 trait 的职责：`validate` 拿不到账户现金，
/// 现金不足的缩量/拒绝逻辑由 qb-engine 在调用本 trait 之后单独处理
/// （见 qb-engine::run 内的注释与裁量说明）。
pub trait TradingRules {
    /// `prev_close` 为昨收，`today_bar` 为成交日（T+1）的 bar。
    fn validate(
        &self,
        order: &Order,
        position: Option<&Position>,
        prev_close: f64,
        today_bar: &Bar,
    ) -> Validated;
}

/// 浮点份额/金额比较的容差。账务全流程用 f64（PRD §11 悬而未决项 2 留给未来定点数评审），
/// 此处集中舍入/容差规则，避免误差散落各处。
pub const EPS: f64 = 1e-6;

pub fn approx_zero(x: f64) -> bool {
    x.abs() < EPS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_serializes_as_plain_string() {
        let s = Symbol::from("510300");
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, "\"510300\"");
    }

    #[test]
    fn symbol_works_as_btreemap_json_key() {
        let mut m: BTreeMap<Symbol, i32> = BTreeMap::new();
        m.insert(Symbol::from("510300"), 1);
        m.insert(Symbol::from("000001"), 2);
        let json = serde_json::to_string(&m).unwrap();
        // BTreeMap 保证按 key 排序输出，"000001" < "510300"。
        assert_eq!(json, r#"{"000001":2,"510300":1}"#);
    }

    #[test]
    fn side_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&Side::Buy).unwrap(), "\"buy\"");
        assert_eq!(serde_json::to_string(&Side::Sell).unwrap(), "\"sell\"");
    }
}
