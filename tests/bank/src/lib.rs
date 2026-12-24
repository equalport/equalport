//! A bank whose old version was built with an older SDK. The features are
//! mistakes in the new version.
#![no_std]
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, BytesN, Env};

#[contracterror]
#[derive(Clone, Copy)]
pub enum BankError {
    TooMuch = 1,
}

#[contracttype]
pub enum Key {
    Admin,
    Balance(Address),
}

#[contract]
pub struct Bank;

#[contractimpl]
impl Bank {
    pub fn __constructor(env: Env, admin: Address) {
        #[cfg(feature = "endless")]
        loop {
            env.storage().instance().set(&Key::Admin, &admin);
        }
        #[cfg(not(feature = "endless"))]
        env.storage().instance().set(&Key::Admin, &admin);
    }

    pub fn deposit(env: Env, from: Address, amount: u32) -> Result<(), BankError> {
        from.require_auth();
        let balance = Self::balance(env.clone(), from.clone());
        let balance = balance.checked_add(amount).ok_or(BankError::TooMuch)?;
        env.storage().persistent().set(&Key::Balance(from), &balance);
        Ok(())
    }

    #[cfg(not(feature = "no_withdraw"))]
    pub fn withdraw(env: Env, from: Address, amount: u32) -> Result<(), BankError> {
        #[cfg(not(feature = "open_withdraw"))]
        from.require_auth();
        let balance = Self::balance(env.clone(), from.clone());
        let balance = balance.checked_sub(amount).ok_or(BankError::TooMuch)?;
        env.storage().persistent().set(&Key::Balance(from), &balance);
        Ok(())
    }

    pub fn balance(env: Env, of: Address) -> u32 {
        env.storage().persistent().get(&Key::Balance(of)).unwrap_or(0)
    }

    pub fn upgrade(env: Env, hash: BytesN<32>) {
        #[cfg(not(feature = "open_upgrade"))]
        {
            let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
            admin.require_auth();
        }
        env.deployer().update_current_contract_wasm(hash);
    }
}
