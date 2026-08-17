//! QuantBrew demo: SMA cross strategy backtest over historic Binance market data.
//!
//! Runs a parameter sweep of fast/slow SMA windows as concurrent backtests,
//! then prints a trading summary for each parameter combination.

use barter::{
    backtest::{
        BacktestArgsConstant, BacktestArgsDynamic,
        market_data::{BacktestMarketData, MarketDataInMemory},
        run_backtests,
    },
    engine::{
        Engine, Processor,
        state::{
            EngineState,
            builder::EngineStateBuilder,
            global::DefaultGlobalData,
            instrument::{
                data::{DefaultInstrumentMarketData, InstrumentDataState},
                filter::InstrumentFilter,
            },
            order::in_flight_recorder::InFlightRequestRecorder,
            trading::TradingState,
        },
    },
    risk::DefaultRiskManager,
    statistic::time::Daily,
    strategy::{
        algo::AlgoStrategy,
        close_positions::{ClosePositionsStrategy, close_open_positions_with_market_orders},
        on_disconnect::OnDisconnectStrategy,
        on_trading_disabled::OnTradingDisabled,
    },
    system::config::SystemConfig,
};
use barter_data::{
    event::{DataKind, MarketEvent},
    streams::consumer::MarketStreamEvent,
};
use barter_execution::{
    AccountEvent,
    order::{
        OrderKey, OrderKind, TimeInForce,
        id::{ClientOrderId, StrategyId},
        request::{OrderRequestCancel, OrderRequestOpen, RequestOpen},
    },
};
use barter_instrument::{
    Side, asset::AssetIndex, exchange::{ExchangeId, ExchangeIndex}, index::IndexedInstruments,
    instrument::InstrumentIndex,
};
use rust_decimal::{Decimal, prelude::*};
use serde::Deserialize;
use smol_str::ToSmolStr;
use std::{
    collections::VecDeque,
    fs::File,
    io::{BufRead, BufReader},
    sync::Arc,
};

const CONFIG_PATH: &str = "barter/examples/config/quantbrew_backtest_config.json";
const FILE_PATH_MARKET_DATA: &str =
    "barter/examples/data/binance_spot_trades_l1_btcusdt_ethusdt_solusdt.json";

/// Largest slow window in the sweep — the price buffer keeps this many points.
const MAX_WINDOW: usize = 1600;

/// (fast, slow) SMA window combinations to sweep.
const SWEEP: [(usize, usize); 3] = [(100, 400), (200, 800), (400, 1600)];

/// Target notional (in quote asset) per entry order.
const ENTRY_NOTIONAL: u64 = 500;

#[derive(Deserialize)]
pub struct Config {
    pub risk_free_return: Decimal,
    pub system: SystemConfig,
}

/// In-memory market data that yields to the tokio scheduler between events.
///
/// Barter's stock `MarketDataInMemory` floods the engine feed in one go, so the
/// mock exchange (a separate task) can never interleave fill notifications with
/// market events — every fill arrives after Shutdown and is lost. Yielding after
/// each event gives execution tasks a chance to respond in-stream.
#[derive(Debug, Clone)]
struct YieldingMarketData<Kind> {
    inner: MarketDataInMemory<Kind>,
}

impl<Kind> BacktestMarketData for YieldingMarketData<Kind>
where
    Kind: Clone + Sync + Send + 'static,
{
    type Kind = Kind;

    async fn time_first_event(&self) -> Result<chrono::DateTime<chrono::Utc>, barter::error::BarterError> {
        self.inner.time_first_event().await
    }

    async fn stream(
        &self,
    ) -> Result<
        impl futures::Stream<Item = MarketStreamEvent<InstrumentIndex, Self::Kind>> + Send + 'static,
        barter::error::BarterError,
    > {
        use futures::StreamExt;
        let stream = self.inner.stream().await?.then(|event| async move {
            tokio::task::yield_now().await;
            event
        });
        Ok(stream)
    }
}

/// Per-instrument state: default market data tracking + rolling price buffer.
///
/// The buffer is updated incrementally (O(1) per event); strategies compute
/// SMAs of any window <= MAX_WINDOW from it, so one shared EngineState serves
/// every parameter combination in the sweep.
#[derive(Debug, Clone, Default)]
struct SmaInstrumentData {
    market: DefaultInstrumentMarketData,
    prices: VecDeque<f64>,
    sum_all: f64,
}

impl SmaInstrumentData {
    fn push_price(&mut self, price: f64) {
        self.prices.push_back(price);
        self.sum_all += price;
        if self.prices.len() > MAX_WINDOW {
            self.sum_all -= self.prices.pop_front().unwrap();
        }
    }

    fn sma(&self, window: usize) -> Option<f64> {
        if self.prices.len() < window {
            return None;
        }
        if window == self.prices.len() {
            return Some(self.sum_all / window as f64);
        }
        let sum: f64 = self.prices.iter().rev().take(window).sum();
        Some(sum / window as f64)
    }
}

impl InstrumentDataState for SmaInstrumentData {
    type MarketEventKind = DataKind;

    fn price(&self) -> Option<Decimal> {
        self.market.price()
    }
}

impl<InstrumentKey> Processor<&MarketEvent<InstrumentKey, DataKind>> for SmaInstrumentData {
    type Audit = ();

    fn process(&mut self, event: &MarketEvent<InstrumentKey, DataKind>) -> Self::Audit {
        self.market.process(event);
        if let Some(price) = self.market.price().and_then(|p| p.to_f64()) {
            self.push_price(price);
        }
    }
}

impl Processor<&AccountEvent> for SmaInstrumentData {
    type Audit = ();
    fn process(&mut self, _: &AccountEvent) -> Self::Audit {}
}

impl InFlightRequestRecorder for SmaInstrumentData {
    fn record_in_flight_cancel(&mut self, _: &OrderRequestCancel<ExchangeIndex, InstrumentIndex>) {}
    fn record_in_flight_open(&mut self, _: &OrderRequestOpen<ExchangeIndex, InstrumentIndex>) {}
}

/// Long-only SMA cross: enter long when fast SMA crosses above slow SMA,
/// exit when fast falls below slow.
#[derive(Debug, Clone)]
struct SmaCrossStrategy {
    id: StrategyId,
    fast: usize,
    slow: usize,
}

impl SmaCrossStrategy {
    fn new(fast: usize, slow: usize) -> Self {
        Self {
            id: StrategyId::new(format!("sma_cross_{fast}_{slow}")),
            fast,
            slow,
        }
    }
}

type State = EngineState<DefaultGlobalData, SmaInstrumentData>;

impl AlgoStrategy for SmaCrossStrategy {
    type State = State;

    fn generate_algo_orders(
        &self,
        state: &Self::State,
    ) -> (
        impl IntoIterator<Item = OrderRequestCancel<ExchangeIndex, InstrumentIndex>>,
        impl IntoIterator<Item = OrderRequestOpen<ExchangeIndex, InstrumentIndex>>,
    ) {
        let opens = state
            .instruments
            .instruments(&InstrumentFilter::None)
            .filter_map(|instrument| {
                // Wait for any in-flight orders before acting again
                if !instrument.orders.0.is_empty() {
                    return None;
                }
                let price = instrument.data.price()?;
                let fast = instrument.data.sma(self.fast)?;
                let slow = instrument.data.sma(self.slow)?;

                match (&instrument.position.current, fast > slow) {
                    // No position and fast above slow => enter long
                    (None, true) => {
                        let quantity = (Decimal::from(ENTRY_NOTIONAL) / price).round_dp(5);
                        Some(OrderRequestOpen {
                            key: OrderKey {
                                exchange: instrument.instrument.exchange,
                                instrument: instrument.key,
                                strategy: self.id.clone(),
                                cid: ClientOrderId::random(),
                            },
                            state: RequestOpen {
                                side: Side::Buy,
                                price,
                                quantity,
                                kind: OrderKind::Market,
                                time_in_force: TimeInForce::ImmediateOrCancel,
                            },
                        })
                    }
                    // Long position and fast below slow => exit
                    (Some(position), false) if position.side == Side::Buy => {
                        Some(OrderRequestOpen {
                            key: OrderKey {
                                exchange: instrument.instrument.exchange,
                                instrument: instrument.key,
                                strategy: self.id.clone(),
                                cid: ClientOrderId::random(),
                            },
                            state: RequestOpen {
                                side: Side::Sell,
                                price,
                                quantity: position.quantity_abs,
                                kind: OrderKind::Market,
                                time_in_force: TimeInForce::ImmediateOrCancel,
                            },
                        })
                    }
                    _ => None,
                }
            })
            .collect::<Vec<_>>();

        (std::iter::empty(), opens)
    }
}

impl ClosePositionsStrategy for SmaCrossStrategy {
    type State = State;

    fn close_positions_requests<'a>(
        &'a self,
        state: &'a Self::State,
        filter: &'a InstrumentFilter,
    ) -> (
        impl IntoIterator<Item = OrderRequestCancel<ExchangeIndex, InstrumentIndex>> + 'a,
        impl IntoIterator<Item = OrderRequestOpen<ExchangeIndex, InstrumentIndex>> + 'a,
    )
    where
        ExchangeIndex: 'a,
        AssetIndex: 'a,
        InstrumentIndex: 'a,
    {
        close_open_positions_with_market_orders(&self.id, state, filter, |_| {
            ClientOrderId::random()
        })
    }
}

impl<Clock, ExecutionTxs, Risk> OnDisconnectStrategy<Clock, State, ExecutionTxs, Risk>
    for SmaCrossStrategy
{
    type OnDisconnect = ();
    fn on_disconnect(_: &mut Engine<Clock, State, ExecutionTxs, Self, Risk>, _: ExchangeId) {}
}

impl<Clock, ExecutionTxs, Risk> OnTradingDisabled<Clock, State, ExecutionTxs, Risk>
    for SmaCrossStrategy
{
    type OnTradingDisabled = ();
    fn on_trading_disabled(_: &mut Engine<Clock, State, ExecutionTxs, Self, Risk>) {}
}

#[tokio::main]
async fn main() {
    barter::logging::init_logging();

    let Config {
        risk_free_return,
        system: SystemConfig {
            instruments,
            executions,
        },
    } = load_config();

    let instruments = IndexedInstruments::new(instruments);

    // Load historic market data events from file
    let market_events =
        market_data_from_file::<InstrumentIndex, DataKind>(FILE_PATH_MARKET_DATA);
    println!("Loaded {} market events", market_events.len());
    let market_data = YieldingMarketData {
        inner: MarketDataInMemory::new(Arc::new(market_events)),
    };
    let time_engine_start = market_data.time_first_event().await.unwrap();

    // Shared EngineState template (cloned per backtest)
    let engine_state =
        EngineStateBuilder::new(&instruments, DefaultGlobalData::default(), |_| {
            SmaInstrumentData::default()
        })
        .time_engine_start(time_engine_start)
        .trading_state(TradingState::Enabled)
        .build();

    let args_constant = Arc::new(BacktestArgsConstant {
        instruments,
        executions,
        market_data,
        summary_interval: Daily,
        engine_state,
    });

    // Parameter sweep: one concurrent backtest per (fast, slow) combination
    let args_dynamic_iter = SWEEP.map(|(fast, slow)| BacktestArgsDynamic {
        id: format!("sma_{fast}_{slow}").to_smolstr(),
        risk_free_return,
        strategy: SmaCrossStrategy::new(fast, slow),
        risk: DefaultRiskManager::<State>::default(),
    });

    let summary = run_backtests(args_constant, args_dynamic_iter)
        .await
        .unwrap();

    println!(
        "\nNum Backtests: {} | Duration: {:?}",
        summary.num_backtests, summary.duration
    );

    for backtest in &summary.summaries {
        println!("\n========== Backtest: {} ==========", backtest.id);
        backtest.trading_summary.print_summary();
    }
}

fn load_config() -> Config {
    let file = File::open(CONFIG_PATH).expect("Failed to open config file");
    serde_json::from_reader(BufReader::new(file)).expect("Failed to parse config file")
}

fn market_data_from_file<InstrumentKey, Kind>(
    file_path: &str,
) -> Vec<MarketStreamEvent<InstrumentKey, Kind>>
where
    InstrumentKey: for<'de> Deserialize<'de>,
    Kind: for<'de> Deserialize<'de>,
{
    let file = File::open(file_path).unwrap();
    BufReader::new(file)
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect()
}
