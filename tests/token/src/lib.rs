//! Soroban port of `evm/Token.sol`, to try the test kit on. Not for real use.
#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, Address,
    Env,
};

const DAY: u32 = 17_280;

#[contracterror]
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Error {
    NotOwner = 1,
    InsufficientBalance = 2,
    InsufficientAllowance = 3,
    NegativeAmount = 4,
}

#[contracttype]
enum Key {
    Owner,
    Supply,
    Balance(Address),
    Allowance(Address, Address),
}

#[contractevent(data_format = "single-value")]
pub struct Transfer {
    #[topic]
    pub from: Option<Address>,
    #[topic]
    pub to: Option<Address>,
    pub value: i128,
}

#[contractevent(data_format = "single-value")]
pub struct Approval {
    #[topic]
    pub owner: Address,
    #[topic]
    pub spender: Address,
    pub value: i128,
}

#[contract]
pub struct Token;

#[contractimpl]
impl Token {
    pub fn __constructor(e: Env, owner: Address) {
        e.storage().instance().set(&Key::Owner, &owner);
    }

    pub fn mint(e: Env, operator: Address, to: Address, value: i128) {
        operator.require_auth();
        check_amount(&e, value);
        if operator != Self::owner(e.clone()) {
            panic_with_error!(&e, Error::NotOwner);
        }
        set_supply(&e, Self::total_supply(e.clone()) + value);
        set_balance(&e, &to, Self::balance(e.clone(), to.clone()) + value);
        Transfer { from: None, to: Some(to), value }.publish(&e);
    }

    pub fn burn(e: Env, from: Address, value: i128) {
        from.require_auth();
        check_amount(&e, value);
        spend_balance(&e, &from, value);
        set_supply(&e, Self::total_supply(e.clone()) - value);
        Transfer { from: Some(from), to: None, value }.publish(&e);
    }

    pub fn approve(e: Env, owner: Address, spender: Address, value: i128) {
        owner.require_auth();
        check_amount(&e, value);
        set_allowance(&e, &owner, &spender, value);
        Approval { owner, spender, value }.publish(&e);
    }

    pub fn transfer(e: Env, from: Address, to: Address, value: i128) {
        from.require_auth();
        check_amount(&e, value);
        move_balance(&e, from, to, value);
    }

    pub fn transfer_from(e: Env, spender: Address, from: Address, to: Address, value: i128) {
        spender.require_auth();
        check_amount(&e, value);
        let allowance = Self::allowance(e.clone(), from.clone(), spender.clone());
        if allowance < value {
            panic_with_error!(&e, Error::InsufficientAllowance);
        }
        set_allowance(&e, &from, &spender, allowance - value);
        move_balance(&e, from, to, value);
    }

    pub fn owner(e: Env) -> Address {
        e.storage().instance().get(&Key::Owner).unwrap()
    }

    pub fn total_supply(e: Env) -> i128 {
        e.storage().instance().get(&Key::Supply).unwrap_or(0)
    }

    pub fn balance(e: Env, account: Address) -> i128 {
        e.storage().persistent().get(&Key::Balance(account)).unwrap_or(0)
    }

    pub fn allowance(e: Env, owner: Address, spender: Address) -> i128 {
        e.storage().persistent().get(&Key::Allowance(owner, spender)).unwrap_or(0)
    }
}

fn check_amount(e: &Env, value: i128) {
    if value < 0 {
        panic_with_error!(e, Error::NegativeAmount);
    }
}

fn set_supply(e: &Env, value: i128) {
    e.storage().instance().set(&Key::Supply, &value);
    e.storage().instance().extend_ttl(29 * DAY, 30 * DAY);
}

fn set_balance(e: &Env, account: &Address, value: i128) {
    let key = Key::Balance(account.clone());
    e.storage().persistent().set(&key, &value);
    e.storage().persistent().extend_ttl(&key, 29 * DAY, 30 * DAY);
}

fn set_allowance(e: &Env, owner: &Address, spender: &Address, value: i128) {
    let key = Key::Allowance(owner.clone(), spender.clone());
    e.storage().persistent().set(&key, &value);
    e.storage().persistent().extend_ttl(&key, 29 * DAY, 30 * DAY);
}

fn spend_balance(e: &Env, account: &Address, value: i128) {
    let balance = Token::balance(e.clone(), account.clone());
    if balance < value {
        panic_with_error!(e, Error::InsufficientBalance);
    }
    set_balance(e, account, balance - value);
}

fn move_balance(e: &Env, from: Address, to: Address, value: i128) {
    spend_balance(e, &from, value);
    set_balance(e, &to, Token::balance(e.clone(), to.clone()) + value);
    Transfer { from: Some(from), to: Some(to), value }.publish(e);
}
