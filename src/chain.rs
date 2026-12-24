//! A Stellar network in memory. Contracts run as the WebAssembly that would be
//! deployed, on the same host code as the real network.

use std::panic::{catch_unwind, AssertUnwindSafe};

use soroban_sdk::{
    testutils::{Address as _, AuthorizedInvocation, EnvTestConfig, Events as _, Ledger as _},
    xdr::{ContractEventBody, ScError, ScErrorCode, ScErrorType, ScVal},
    Address, Env, Error, Symbol, TryFromVal, Val, Vec,
};

/// Ledgers close about every five seconds.
pub const LEDGER_SECONDS: u64 = 5;
pub const FIRST_LEDGER: u32 = 1_000;

/// What one transaction may use on the main network is 400 million instructions.
/// The memory limit is wider than there, because only runaway loops matter here.
const INSTRUCTIONS: u64 = 400_000_000;
const MEMORY: u64 = 400_000_000;
pub const TOO_MUCH: &str = "more work than the network allows";
/// Refusals that come from the made-up network: an address or a hash behind which
/// there would be a contract in practice.
pub const NOT_THERE: &str = "a call to a contract that is not on this made-up network";
pub const NOT_IN_TOKEN: &str = "a call to a token with a function that tokens do not have";
pub const TO_ITSELF: &str = "a call from the contract to itself";

pub struct Chain {
    start: u64,
    pub env: Env,
    pub accounts: std::vec::Vec<Address>,
}

pub struct Receipt {
    pub value: ScVal,
    pub events: std::vec::Vec<Event>,
    /// Everyone who had to sign, and for what.
    pub signers: std::vec::Vec<(Address, AuthorizedInvocation)>,
}

pub struct Event {
    pub topics: std::vec::Vec<ScVal>,
    pub data: ScVal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// An error number of the contract itself.
    Contract(u32),
    /// Refused by the network: no signature, overflow, a trap, a limit.
    Host(String),
}

impl Chain {
    pub fn new(time: u64, accounts: usize) -> Self {
        let env = Env::new_with_config(EnvTestConfig { capture_snapshot_at_drop: false });
        env.mock_all_auths_allowing_non_root_auth();
        env.cost_estimate().budget().reset_unlimited();
        env.cost_estimate().disable_resource_limits();
        // Set by hand, because the defaults differ between SDK versions. The
        // lifetimes are those of the main network, read on 2026-12-22 with
        // `stellar network settings`.
        env.ledger().set_timestamp(time);
        env.ledger().set_sequence_number(FIRST_LEDGER);
        env.ledger().set_min_temp_entry_ttl(17_280);
        env.ledger().set_min_persistent_entry_ttl(2_073_600);
        env.ledger().set_max_entry_ttl(3_110_400);
        let accounts = (0..accounts).map(|_| Address::generate(&env)).collect();
        Self { start: time, env, accounts }
    }

    /// Moves time on, together with the number of ledgers that would close.
    pub fn advance(&self, seconds: u64) {
        let ledger = self.env.ledger();
        let time = ledger.timestamp() + seconds;
        ledger.set_timestamp(time);
        ledger.set_sequence_number(FIRST_LEDGER + ((time - self.start) / LEDGER_SECONDS) as u32);
    }

    /// Moves time on so far that the next call comes at this time.
    pub fn wait_until(&self, time: u64) {
        let now = self.env.ledger().timestamp() + LEDGER_SECONDS;
        self.advance(time.saturating_sub(now));
    }

    /// Puts a contract on the network, and runs its constructor.
    pub fn deploy(&self, wasm: &[u8], args: Vec<Val>) -> Result<Address, Failure> {
        self.env.cost_estimate().budget().reset_limits(INSTRUCTIONS, MEMORY);
        let id = catch_unwind(AssertUnwindSafe(|| self.env.register(wasm, args)));
        self.env.cost_estimate().budget().reset_unlimited();
        id.map_err(|_| Failure::Host(self.reason()))
    }

    pub fn call(&self, contract: &Address, function: &str, args: Vec<Val>) -> Result<Receipt, Failure> {
        self.env.cost_estimate().budget().reset_limits(INSTRUCTIONS, MEMORY);
        let result = catch_unwind(AssertUnwindSafe(|| self.invoke(contract, function, args)));
        // The SDK itself panics when the limit is reached in one of its own steps.
        let result = result.unwrap_or_else(|_| Err(Failure::Host(TOO_MUCH.into())));
        self.env.cost_estimate().budget().reset_unlimited();
        let value = result?;
        let events = self.env.events().all().filter_by_contract(contract);
        let events = events.events().iter().map(|e| {
            let ContractEventBody::V0(body) = &e.body;
            Event { topics: body.topics.to_vec(), data: body.data.clone() }
        });
        let events = events.collect();
        let signers = self.env.auths().into_iter().collect();
        let value = ScVal::try_from_val(&self.env, &value).expect("readable value");
        Ok(Receipt { value, events, signers })
    }

    fn invoke(&self, contract: &Address, function: &str, args: Vec<Val>) -> Result<Val, Failure> {
        let name = Symbol::new(&self.env, function);
        match self.env.try_invoke_contract::<Val, Error>(contract, &name, args) {
            Ok(value) => Ok(value.expect("Val converts to Val")),
            Err(Ok(e)) if e.is_type(ScErrorType::Contract) => Err(Failure::Contract(e.get_code())),
            Err(_) => Err(Failure::Host(self.reason())),
        }
    }

    /// The caller only learns that a call failed. Why is in the diagnostics.
    fn reason(&self) -> String {
        let events = self.env.host().get_diagnostic_events().expect("diagnostics").0;
        let error = events.iter().find_map(|e| {
            let ContractEventBody::V0(body) = &e.event.body;
            match &body.topics[..] {
                [ScVal::Symbol(name), ScVal::Error(error), ..] if name.0.as_slice() == b"error" => {
                    Some((error, &body.data))
                }
                _ => None,
            }
        });
        let says = |text: &str| error.is_some_and(|(_, data)| format!("{data:?}").contains(text));
        if says("non-existing value for contract instance") || says("Wasm does not exist") {
            return NOT_THERE.into();
        }
        if says("symbol not found in slice of strs") {
            return NOT_IN_TOKEN.into();
        }
        if says("re-entry is not allowed") {
            return TO_ITSELF.into();
        }
        match error.map(|e| e.0) {
            Some(ScError::Budget(_)) => TOO_MUCH.into(),
            Some(ScError::Auth(_)) => "a missing signature".into(),
            Some(ScError::WasmVm(ScErrorCode::InvalidAction)) => "a crash".into(),
            Some(ScError::Storage(ScErrorCode::MissingValue)) => "a missing stored value".into(),
            Some(error) => format!("{error:?}"),
            None => "no reason given".into(),
        }
    }

    pub fn balance(&self, token: &Address, of: &Address) -> i128 {
        self.env.cost_estimate().budget().reset_unlimited();
        soroban_sdk::token::TokenClient::new(&self.env, token).balance(of)
    }
}
