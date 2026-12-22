#![no_std]
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, panic_with_error, token, Address, BytesN, Env};

#[contracttype]
pub enum Key { Admin, Next, Deal(u64) }

#[contracttype]
#[derive(Clone, Copy, PartialEq)]
#[repr(u32)]
pub enum State { Open = 0, Released = 1, Refunded = 2 }

#[contracttype]
#[derive(Clone)]
pub struct Deal {
    pub buyer: Address,
    pub seller: Address,
    pub token: Address,
    pub amount: i128,
    pub deadline: u64,
    pub state: State,
}

#[contracterror]
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Error { BadAmount = 1, BadDeadline = 2, NotFound = 3, Closed = 4, TooEarly = 5, TooLate = 6 }

#[contract]
pub struct Escrow;

#[contractimpl]
impl Escrow {
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().instance().set(&Key::Admin, &admin);
    }

    pub fn open(env: Env, buyer: Address, seller: Address, token: Address, amount: i128, deadline: u64) -> u64 {
        buyer.require_auth();
        if amount <= 0 { panic_with_error!(&env, Error::BadAmount); }
        if deadline <= env.ledger().timestamp() { panic_with_error!(&env, Error::BadDeadline); }
        token::Client::new(&env, &token).transfer(&buyer, &env.current_contract_address(), &amount);
        let id: u64 = env.storage().instance().get(&Key::Next).unwrap_or(0);
        env.storage().instance().set(&Key::Next, &(id + 1));
        save(&env, id, &Deal { buyer, seller, token, amount, deadline, state: State::Open });
        id
    }

    /// The buyer confirms delivery: the seller is paid.
    pub fn release(env: Env, id: u64) {
        let deal = open_deal(&env, id);
        let to = deal.seller.clone();
        close(&env, id, deal, State::Released, to);
    }

    /// After the deadline the buyer can take the money back.
    pub fn refund(env: Env, id: u64) {
        let deal = open_deal(&env, id);
        if deal.deadline >= env.ledger().timestamp() { panic_with_error!(&env, Error::TooEarly); }
        let to = deal.buyer.clone();
        close(&env, id, deal, State::Refunded, to);
    }

    /// New: the buyer gives the seller more time.
    pub fn extend(env: Env, id: u64, deadline: u64) {
        let mut deal = open_deal(&env, id);
        if deadline <= deal.deadline { panic_with_error!(&env, Error::BadDeadline); }
        deal.deadline = deadline;
        save(&env, id, &deal);
    }

    pub fn count(env: Env) -> u64 { env.storage().instance().get(&Key::Next).unwrap_or(0) }

    pub fn deal(env: Env, id: u64) -> Deal { load(&env, id) }

    pub fn upgrade(env: Env, hash: BytesN<32>) {
        let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
        admin.require_auth();
        env.deployer().update_current_contract_wasm(hash);
    }
}

fn load(env: &Env, id: u64) -> Deal {
    env.storage().persistent().get(&Key::Deal(id)).unwrap_or_else(|| panic_with_error!(env, Error::NotFound))
}

fn save(env: &Env, id: u64, deal: &Deal) {
    env.storage().persistent().set(&Key::Deal(id), deal);
    env.storage().persistent().extend_ttl(&Key::Deal(id), 100_000, 500_000);
}

fn open_deal(env: &Env, id: u64) -> Deal {
    let deal = load(env, id);
    deal.buyer.require_auth();
    if deal.state != State::Open { panic_with_error!(env, Error::Closed); }
    deal
}

fn close(env: &Env, id: u64, mut deal: Deal, state: State, to: Address) {
    deal.state = state;
    save(env, id, &deal);
    token::Client::new(env, &deal.token).transfer(&env.current_contract_address(), &to, &deal.amount);
}
