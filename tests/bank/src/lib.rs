//! A bank whose old version was built with an older SDK. The features are
//! mistakes in the new version.
#![no_std]
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, BytesN, Env};
#[cfg(feature = "audited")]
use soroban_sdk::{vec, IntoVal, Symbol, Val};
#[cfg(feature = "current")]
use soroban_sdk::Executable;

#[contracterror]
#[derive(Clone, Copy)]
pub enum BankError {
    TooMuch = 1,
    #[cfg(feature = "current")]
    AlreadyCurrent = 2,
}

#[cfg(feature = "current")]
#[contracttype]
pub enum Kind {
    Open,
    Limited(u32),
}

#[contracttype]
pub enum Key {
    Admin,
    Balance(Address),
    #[cfg(feature = "current")]
    Limit,
}

#[contract]
pub struct Bank;

#[contractimpl]
impl Bank {
    pub fn __constructor(env: Env, admin: Address, #[cfg(feature = "current")] kind: Kind) {
        #[cfg(feature = "current")]
        env.storage().instance().set(&Key::Limit, &kind);
        #[cfg(feature = "endless")]
        loop {
            env.storage().instance().set(&Key::Admin, &admin);
        }
        #[cfg(not(feature = "endless"))]
        env.storage().instance().set(&Key::Admin, &admin);
    }

    pub fn deposit(env: Env, from: Address, amount: u32) -> Result<(), BankError> {
        from.require_auth();
        #[cfg(feature = "audited")]
        {
            let auditor: Address = env.storage().instance().get(&Key::Admin).unwrap();
            let args = vec![&env, amount.into_val(&env)];
            env.invoke_contract::<Val>(&auditor, &Symbol::new(&env, "deposited"), args);
        }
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

    #[cfg(feature = "current")]
    pub fn kind(env: Env) -> Kind {
        env.storage().instance().get(&Key::Limit).unwrap()
    }

    /// The hash of the code that runs now.
    #[cfg(feature = "current")]
    pub fn code(env: Env) -> BytesN<32> {
        match env.current_contract_address().executable() {
            Some(Executable::Wasm(hash)) => hash,
            _ => unreachable!(),
        }
    }

    #[cfg(feature = "current")]
    pub fn upgrade(env: Env, hash: BytesN<32>) -> Result<(), BankError> {
        let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
        admin.require_auth();
        if env.current_contract_address().executable() == Some(Executable::Wasm(hash.clone())) {
            return Err(BankError::AlreadyCurrent);
        }
        env.deployer().update_current_contract_wasm(hash);
        Ok(())
    }

    #[cfg(not(feature = "current"))]
    pub fn upgrade(env: Env, hash: BytesN<32>) {
        #[cfg(not(feature = "open_upgrade"))]
        {
            let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
            admin.require_auth();
        }
        env.deployer().update_current_contract_wasm(hash);
    }
}
