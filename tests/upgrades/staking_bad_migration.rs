#![no_std]
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, panic_with_error, token, Address, BytesN, Env};

const SCALE: i128 = 1_000_000_000_000;

#[contracttype]
pub enum Key { Admin, Token, Rate, Total, Acc, Last, Stake(Address), Pool }

#[contracttype]
#[derive(Clone)]
pub struct Pool { pub total: i128, pub acc: i128, pub last: u64 }

#[contracttype]
#[derive(Clone)]
pub struct Stake {
    pub amount: i128,
    pub paid: i128,
    pub owed: i128,
}

#[contracterror]
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Error { BadAmount = 1, NotEnough = 2, NothingToClaim = 3, BadRate = 4, Migrated = 5 }

#[contract]
pub struct Staking;

#[contractimpl]
impl Staking {
    /// rate = reward per second for the whole pool
    pub fn __constructor(env: Env, admin: Address, token: Address, rate: i128) {
        if rate < 0 { panic_with_error!(&env, Error::BadRate); }
        let s = env.storage().instance();
        s.set(&Key::Admin, &admin);
        s.set(&Key::Token, &token);
        s.set(&Key::Rate, &rate);
        s.set(&Key::Pool, &Pool { total: 0, acc: 0, last: env.ledger().timestamp() });
    }

    /// Run once after the upgrade: moves the three pool values to one entry.
    pub fn migrate(env: Env) {
        let s = env.storage().instance();
        let admin: Address = s.get(&Key::Admin).unwrap();
        admin.require_auth();
        if s.has(&Key::Pool) { panic_with_error!(&env, Error::Migrated); }
        let pool = Pool {
            total: s.get(&Key::Total).unwrap_or(0),
            acc: s.get(&Key::Acc).unwrap_or(0),
            last: s.get(&Key::Last).unwrap(),
        };
        s.set(&Key::Pool, &pool);
        s.remove(&Key::Total);
        s.remove(&Key::Acc);
        s.remove(&Key::Last);
    }

    pub fn stake(env: Env, from: Address, amount: i128) {
        from.require_auth();
        if amount <= 0 { panic_with_error!(&env, Error::BadAmount); }
        let mut stake = settle(&env, &from);
        coin(&env).transfer(&from, &env.current_contract_address(), &amount);
        stake.amount += amount;
        env.storage().persistent().set(&Key::Stake(from), &stake);
        set_total(&env, total(&env) + amount);
    }

    pub fn unstake(env: Env, from: Address, amount: i128) {
        from.require_auth();
        if amount <= 0 { panic_with_error!(&env, Error::BadAmount); }
        let mut stake = settle(&env, &from);
        if stake.amount < amount { panic_with_error!(&env, Error::NotEnough); }
        stake.amount -= amount;
        env.storage().persistent().set(&Key::Stake(from.clone()), &stake);
        set_total(&env, total(&env) - amount);
        coin(&env).transfer(&env.current_contract_address(), &from, &amount);
    }

    pub fn claim(env: Env, from: Address) -> i128 {
        from.require_auth();
        let mut stake = settle(&env, &from);
        let owed = stake.owed;
        if owed == 0 { panic_with_error!(&env, Error::NothingToClaim); }
        stake.owed = 0;
        env.storage().persistent().set(&Key::Stake(from.clone()), &stake);
        coin(&env).transfer(&env.current_contract_address(), &from, &owed);
        owed
    }

    pub fn set_rate(env: Env, rate: i128) {
        let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
        admin.require_auth();
        if rate < 0 { panic_with_error!(&env, Error::BadRate); }
        accrue(&env);
        env.storage().instance().set(&Key::Rate, &rate);
    }

    pub fn staked(env: Env, of: Address) -> i128 { stake_of(&env, &of).amount }

    pub fn pending(env: Env, of: Address) -> i128 {
        let stake = stake_of(&env, &of);
        stake.owed + earned(&stake, acc_now(&env))
    }

    pub fn total_staked(env: Env) -> i128 { total(&env) }

    pub fn upgrade(env: Env, hash: BytesN<32>) {
        let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
        admin.require_auth();
        env.deployer().update_current_contract_wasm(hash);
    }
}

fn coin(env: &Env) -> token::Client<'_> {
    token::Client::new(env, &env.storage().instance().get(&Key::Token).unwrap())
}

fn pool(env: &Env) -> Pool {
    env.storage().instance().get(&Key::Pool).unwrap_or(Pool { total: 0, acc: 0, last: env.ledger().timestamp() })
}

fn total(env: &Env) -> i128 { pool(env).total }

fn set_total(env: &Env, total: i128) {
    let pool = Pool { total, ..pool(env) };
    env.storage().instance().set(&Key::Pool, &pool);
}

fn stake_of(env: &Env, of: &Address) -> Stake {
    env.storage().persistent().get(&Key::Stake(of.clone())).unwrap_or(Stake { amount: 0, paid: 0, owed: 0 })
}

fn acc_now(env: &Env) -> i128 {
    let pool = pool(env);
    let rate: i128 = env.storage().instance().get(&Key::Rate).unwrap();
    if pool.total == 0 { return pool.acc; }
    pool.acc + (env.ledger().timestamp() - pool.last) as i128 * rate * SCALE / pool.total
}

fn accrue(env: &Env) -> i128 {
    let acc = acc_now(env);
    let pool = Pool { acc, last: env.ledger().timestamp(), ..pool(env) };
    env.storage().instance().set(&Key::Pool, &pool);
    acc
}

fn earned(stake: &Stake, acc: i128) -> i128 {
    stake.amount * (acc - stake.paid) / SCALE
}

fn settle(env: &Env, of: &Address) -> Stake {
    let acc = accrue(env);
    let mut stake = stake_of(env, of);
    stake.owed += earned(&stake, acc);
    stake.paid = acc;
    stake
}
