#![no_std]
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, panic_with_error, token, Address, BytesN, Env};

#[contracttype]
pub enum Key { Admin, Token, Period, Price, Earned, Sub(Address) }

/// price = what was paid for each period, start = start of the first unsettled period
#[contracttype]
#[derive(Clone)]
pub struct Sub {
    pub start: u64,
    pub until: u64,
    pub price: i128,
}

#[contracterror]
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Error { BadPrice = 1, BadPeriods = 2, NoSubscription = 3, NothingEarned = 4 }

#[contract]
pub struct Subscription;

#[contractimpl]
impl Subscription {
    pub fn __constructor(env: Env, merchant: Address, token: Address, period: u64, price: i128) {
        if price <= 0 { panic_with_error!(&env, Error::BadPrice); }
        if period == 0 { panic_with_error!(&env, Error::BadPeriods); }
        let s = env.storage().instance();
        s.set(&Key::Admin, &merchant);
        s.set(&Key::Token, &token);
        s.set(&Key::Period, &period);
        s.set(&Key::Price, &price);
    }

    /// Pay for 1 to 24 periods in advance. Renewing early keeps the time that is left.
    pub fn subscribe(env: Env, user: Address, periods: u32) -> u64 {
        user.require_auth();
        pay_for(&env, user.clone(), user, periods)
    }

    /// New: pay for somebody else.
    pub fn gift(env: Env, from: Address, user: Address, periods: u32) -> u64 {
        from.require_auth();
        pay_for(&env, from, user, periods)
    }

    /// Stop. Periods that did not start yet are paid back, the rest is for the merchant.
    pub fn cancel(env: Env, user: Address) -> i128 {
        user.require_auth();
        let sub = sub_of(&env, &user).unwrap_or_else(|| panic_with_error!(&env, Error::NoSubscription));
        let now = env.ledger().timestamp();
        let all = (sub.until - sub.start) / period(&env);
        let used = ((now - sub.start) / period(&env) + 1).min(all);
        let back = (all - used) as i128 * sub.price;
        env.storage().persistent().remove(&Key::Sub(user.clone()));
        env.storage().instance().set(&Key::Earned, &(earned(&env) + used as i128 * sub.price));
        if back > 0 { coin(&env).transfer(&env.current_contract_address(), &user, &back); }
        back
    }

    pub fn collect(env: Env) -> i128 {
        let merchant = merchant(&env);
        merchant.require_auth();
        let amount = earned(&env);
        if amount == 0 { panic_with_error!(&env, Error::NothingEarned); }
        env.storage().instance().set(&Key::Earned, &0i128);
        coin(&env).transfer(&env.current_contract_address(), &merchant, &amount);
        amount
    }

    /// Only for new subscriptions: a running one keeps its price.
    pub fn set_price(env: Env, price: i128) {
        merchant(&env).require_auth();
        if price <= 0 { panic_with_error!(&env, Error::BadPrice); }
        env.storage().instance().set(&Key::Price, &price);
    }

    pub fn is_active(env: Env, user: Address) -> bool {
        sub_of(&env, &user).is_some_and(|s| s.until > env.ledger().timestamp())
    }

    pub fn paid_until(env: Env, user: Address) -> u64 { sub_of(&env, &user).map_or(0, |s| s.until) }

    pub fn price(env: Env) -> i128 { price(&env) }

    pub fn upgrade(env: Env, hash: BytesN<32>) {
        let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
        admin.require_auth();
        env.deployer().update_current_contract_wasm(hash);
    }
}

fn merchant(env: &Env) -> Address { env.storage().instance().get(&Key::Admin).unwrap() }
fn price(env: &Env) -> i128 { env.storage().instance().get(&Key::Price).unwrap() }
fn period(env: &Env) -> u64 { env.storage().instance().get(&Key::Period).unwrap() }
fn earned(env: &Env) -> i128 { env.storage().instance().get(&Key::Earned).unwrap_or(0) }
fn sub_of(env: &Env, user: &Address) -> Option<Sub> { env.storage().persistent().get(&Key::Sub(user.clone())) }
fn coin(env: &Env) -> token::Client<'_> {
    token::Client::new(env, &env.storage().instance().get(&Key::Token).unwrap())
}

fn pay_for(env: &Env, from: Address, user: Address, periods: u32) -> u64 {
    if !(1..=24).contains(&periods) { panic_with_error!(env, Error::BadPeriods); }
    let now = env.ledger().timestamp();
    let mut sub = sub_of(env, &user).filter(|s| s.until > now)
        .unwrap_or_else(|| Sub { start: now, until: now, price: price(env) });
    sub.until += period(env) * periods as u64;
    coin(env).transfer(&from, &env.current_contract_address(), &(sub.price * periods as i128));
    env.storage().persistent().set(&Key::Sub(user), &sub);
    sub.until
}
