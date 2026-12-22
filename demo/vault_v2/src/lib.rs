//! Demo: version 2 adds rewards to every position. A position stored by version 1
//! has no such field, so version 2 can not read it. That mistake is there on
//! purpose.
#![no_std]
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, panic_with_error, Address, Env};

#[contracttype]
pub enum Key {
    Position(Address),
    Total,
}

#[contracttype]
pub struct Position {
    amount: i128,
    since: u64,
    rewards: i128,
}

#[contracterror]
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Error {
    InvalidAmount = 1,
    InsufficientBalance = 2,
}

#[contract]
pub struct Vault;

#[contractimpl]
impl Vault {
    pub fn deposit(env: Env, from: Address, amount: i128) {
        from.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        change(&env, from, amount);
    }

    pub fn withdraw(env: Env, from: Address, amount: i128) {
        from.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        if Self::balance(env.clone(), from.clone()) < amount {
            panic_with_error!(&env, Error::InsufficientBalance);
        }
        change(&env, from, -amount);
    }

    pub fn balance(env: Env, of: Address) -> i128 {
        position(&env, &of).map_or(0, |p| p.amount)
    }

    pub fn rewards(env: Env, of: Address) -> i128 {
        position(&env, &of).map_or(0, |p| p.rewards)
    }

    pub fn total(env: Env) -> i128 {
        env.storage().persistent().get(&Key::Total).unwrap_or(0)
    }
}

fn position(env: &Env, of: &Address) -> Option<Position> {
    env.storage().persistent().get(&Key::Position(of.clone()))
}

fn change(env: &Env, who: Address, by: i128) {
    let total = Vault::total(env.clone()) + by;
    let (amount, rewards) = position(env, &who).map_or((0, 0), |p| (p.amount, p.rewards));
    let position = Position { amount: amount + by, since: env.ledger().timestamp(), rewards };
    env.storage().persistent().set(&Key::Total, &total);
    env.storage().persistent().set(&Key::Position(who), &position);
}
