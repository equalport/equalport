#![no_std]
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, panic_with_error, Address, BytesN, Env, Map, String, Symbol, Vec};

#[contracttype]
pub enum Key { Admin, Asset(Symbol), Names(Address) }

#[contracttype]
#[derive(Clone, Copy, PartialEq)]
#[repr(u32)]
pub enum Status { Active = 0, Frozen = 1, Retired = 2 }

#[contracttype]
#[derive(Clone, PartialEq)]
pub enum Kind { Domain, Device(u32), Document(String) }

#[contracttype]
#[derive(Clone)]
pub struct Asset {
    pub owners: Vec<Address>,
    pub kind: Kind,
    pub notes: Map<Symbol, String>,
    pub status: Status,
}

#[contracterror]
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Error { Taken = 1, NotFound = 2, NotOwner = 3, NotActive = 4, AlreadyOwner = 5, LastOwner = 6, Retired = 7 }

#[contract]
pub struct Registry;

#[contractimpl]
impl Registry {
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().instance().set(&Key::Admin, &admin);
    }

    pub fn register(env: Env, owner: Address, name: Symbol, kind: Kind, notes: Map<Symbol, String>) {
        owner.require_auth();
        if env.storage().persistent().has(&Key::Asset(name.clone())) { panic_with_error!(&env, Error::Taken); }
        let owners = Vec::from_array(&env, [owner.clone()]);
        save(&env, &name, &Asset { owners, kind, notes, status: Status::Active });
        index_add(&env, owner, name);
    }

    pub fn add_owner(env: Env, caller: Address, name: Symbol, owner: Address) {
        let mut asset = active(&env, &caller, &name);
        if asset.owners.contains(&owner) { panic_with_error!(&env, Error::AlreadyOwner); }
        asset.owners.push_back(owner.clone());
        save(&env, &name, &asset);
        index_add(&env, owner, name);
    }

    pub fn leave(env: Env, caller: Address, name: Symbol) {
        let mut asset = owned(&env, &caller, &name);
        if asset.owners.len() == 1 { panic_with_error!(&env, Error::LastOwner); }
        asset.owners.remove(asset.owners.first_index_of(&caller).unwrap());
        save(&env, &name, &asset);
        index_remove(&env, caller, name);
    }

    pub fn note(env: Env, caller: Address, name: Symbol, field: Symbol, text: String) {
        let mut asset = active(&env, &caller, &name);
        asset.notes.set(field, text);
        save(&env, &name, &asset);
    }

    /// Frozen can be undone, Retired can not.
    pub fn set_status(env: Env, caller: Address, name: Symbol, status: Status) {
        let mut asset = owned(&env, &caller, &name);
        if asset.status == Status::Retired { panic_with_error!(&env, Error::Retired); }
        asset.status = status;
        save(&env, &name, &asset);
    }

    pub fn asset(env: Env, name: Symbol) -> Option<Asset> {
        env.storage().persistent().get(&Key::Asset(name))
    }

    /// New
    pub fn is_owner(env: Env, name: Symbol, who: Address) -> bool {
        Self::asset(env, name).is_some_and(|a| a.owners.contains(&who))
    }

    /// New
    pub fn erase_note(env: Env, caller: Address, name: Symbol, field: Symbol) {
        let mut asset = active(&env, &caller, &name);
        asset.notes.remove(field);
        save(&env, &name, &asset);
    }

    pub fn names(env: Env, owner: Address) -> Vec<Symbol> { index(&env, &owner) }

    pub fn upgrade(env: Env, hash: BytesN<32>) {
        let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
        admin.require_auth();
        env.deployer().update_current_contract_wasm(hash);
    }
}

fn save(env: &Env, name: &Symbol, asset: &Asset) {
    env.storage().persistent().set(&Key::Asset(name.clone()), asset);
}

fn owned(env: &Env, caller: &Address, name: &Symbol) -> Asset {
    caller.require_auth();
    let asset: Asset = env.storage().persistent().get(&Key::Asset(name.clone()))
        .unwrap_or_else(|| panic_with_error!(env, Error::NotFound));
    if !asset.owners.contains(caller) { panic_with_error!(env, Error::NotOwner); }
    asset
}

fn index(env: &Env, owner: &Address) -> Vec<Symbol> {
    env.storage().persistent().get(&Key::Names(owner.clone())).unwrap_or(Vec::new(env))
}

fn index_add(env: &Env, owner: Address, name: Symbol) {
    let mut names = index(env, &owner);
    names.push_back(name);
    env.storage().persistent().set(&Key::Names(owner), &names);
}

fn index_remove(env: &Env, owner: Address, name: Symbol) {
    let mut names = index(env, &owner);
    if let Some(i) = names.first_index_of(&name) { names.remove(i); }
    env.storage().persistent().set(&Key::Names(owner), &names);
}

fn active(env: &Env, caller: &Address, name: &Symbol) -> Asset {
    let asset = owned(env, caller, name);
    match asset.status {
        Status::Active => asset,
        _ => panic_with_error!(env, Error::NotActive),
    }
}
