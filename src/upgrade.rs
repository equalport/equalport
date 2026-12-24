//! Builds a history with the old version, upgrades one of two copies in place,
//! goes on with the same calls on both, and compares.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use soroban_sdk::{
    testutils::{
        storage::{Instance as _, Persistent as _},
        AuthorizedFunction, AuthorizedInvocation,
    },
    token::StellarAssetClient,
    xdr::{ScAddress, ScBytes, ScSpecTypeDef as Type, ScVal},
    Address, BytesN, ContractExecutable, TryFromVal, TryIntoVal, Val, Vec as HostVec,
};

use crate::chain::{Chain, Failure, Receipt, NOT_IN_TOKEN, NOT_THERE, TOO_MUCH, TO_ITSELF};
use crate::contract::{Contract, Function};
use crate::engine::{function_of, News, Outcome, Side, Spec, State, REFUSED};
use crate::report::Finding;
use crate::rng::Rng;
use crate::values::{names_a_token, number, numbers, shape, show, symbols, times, Names, Pool, START};

pub const PEOPLE: [&str; 4] = ["alice", "bob", "carol", "dave"];
const TOKENS: [&str; 2] = ["token_a", "token_b"];
const DAY: u64 = 86_400;
/// Reads with more combinations than this are only sampled.
const READS_PER_FUNCTION: usize = 16;
/// Accepted starts to choose from, and how many of them are used.
const STARTS: usize = 24;
const STARTS_USED: usize = 3;
/// Reads after every step, for all functions together.
const READS: usize = 400;
/// Calls to a function that replaces the code, and the code they put there.
const REPLACING: u64 = 30;
const OTHER: &[u8] = include_bytes!("../demo/vault_v1.wasm");
/// The contract that is compared.
const ITSELF: &str = "this_contract";
/// The hash of the code of either version, see [`Running::without_hash`].
const OWN_CODE: &str = "its_own_code";

/// Functions that replace the code. Random arguments make no sense for them. They
/// need the hash of the new code, which `upgrade_delay` does not.
pub fn replaces_code(f: &Function) -> bool {
    let named = f.name.starts_with("upgrade") || f.name.starts_with("update_contract");
    let hash = f.inputs.iter().any(|i| is_hash(&i.1));
    f.name == "upgrade" || (hash && !starts(&f.name) && (named || f.inputs.iter().any(|i| i.0.contains("wasm"))))
}

fn is_hash(t: &Type) -> bool {
    matches!(t, Type::BytesN(b) if b.n == 32)
}

/// Whether a function with this name is the first call of a contract.
fn starts(name: &str) -> bool {
    name == "__constructor" || FIRST.contains(&name)
}
/// How contracts without a constructor call it.
const FIRST: [&str; 3] = ["initialize", "init", "__init"];

/// How titles name a function. `upgrade: different cap` is about what the upgrade
/// itself changed, and `upgrade(): removed` about a function with that name.
fn titled(f: &Function) -> String {
    if replaces_code(f) { format!("{}()", f.name) } else { f.name.clone() }
}

#[derive(Clone)]
pub enum Op {
    /// Starts over with other arguments, by their place in the plan. Only at the
    /// beginning of a history.
    Start(usize, String),
    Call(Call),
    Wait(u64),
    /// Waits until the next call comes at this time.
    Until(u64),
    Upgrade,
}

#[derive(Clone)]
pub struct Call {
    pub function: String,
    pub args: Vec<ScVal>,
    pub text: String,
}

impl std::fmt::Debug for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Call(call) => write!(f, "{}", call.text),
            Self::Start(_, text) => write!(f, "start with {text}"),
            Self::Wait(seconds) if seconds % DAY == 0 => write!(f, "wait {} days", seconds / DAY),
            Self::Wait(seconds) => write!(f, "wait {seconds} seconds"),
            Self::Until(time) => write!(f, "wait until time {time}"),
            Self::Upgrade => write!(f, "UPGRADE"),
        }
    }
}

/// How the contract starts: arguments of the constructor, or a first call.
#[derive(Clone, Default)]
pub struct Start {
    pub constructor: Vec<ScVal>,
    pub first: Option<Call>,
}

pub struct Plan {
    pub old: Contract,
    pub new: Contract,
    pub names: Names,
    /// The hashes of both versions, as values are shown.
    pub hashes: [String; 2],
    /// Ways to start, the liveliest first.
    pub starts: Vec<Start>,
    pub with_tokens: bool,
    /// Calls to make right after the upgrade, such as a migration.
    pub after: Vec<Call>,
    /// Functions that change something, and all functions to try.
    pub changes: Vec<Function>,
    /// Functions whose arguments can not be made up, and why.
    pub unsupported: Vec<(String, String)>,
    pub reads: Vec<Call>,
    pub symbols: Vec<String>,
    /// Differences that the user meant, and which of those really happened.
    pub expected: BTreeSet<String>,
    pub met: Mutex<BTreeSet<String>>,
    /// Differences that are already reported.
    pub seen: BTreeSet<String>,
    /// Reads that the upgrade itself changed; every later step would show them
    /// again.
    pub upgrade_reads: BTreeSet<String>,
    /// Processor instructions per function: calls, and the sum for each side.
    pub cost: Mutex<[BTreeMap<String, (u64, i64)>; 2]>,
}

struct World {
    chain: Chain,
    id: Address,
    tokens: Vec<Address>,
}

fn address(a: &Address) -> ScAddress {
    a.into()
}

impl World {
    fn new(old: &Contract, start: &Start, with_tokens: bool) -> Result<Self, String> {
        let chain = Chain::new(START, PEOPLE.len());
        let env = &chain.env;
        let mut tokens = vec![];
        if with_tokens {
            for _ in TOKENS {
                let token = env.register_stellar_asset_contract_v2(chain.accounts[0].clone()).address();
                for person in &chain.accounts {
                    StellarAssetClient::new(env, &token).mint(person, &1_000_000_000_000);
                }
                tokens.push(token);
            }
        }
        let args: HostVec<Val> = host_args(&chain, &start.constructor);
        let id = chain.deploy(&old.wasm, args).map_err(|e| format!("the constructor was refused: {}", reason(&e)))?;
        let world = Self { chain, id, tokens };
        if let Some(first) = &start.first {
            world.call(first).map_err(|e| format!("{} was refused: {}", first.text, reason(&e)))?;
        }
        Ok(world)
    }

    fn call(&self, call: &Call) -> Result<Receipt, Failure> {
        self.chain.call(&self.id, &call.function, host_args(&self.chain, &call.args))
    }

    /// Whether this call, which was just accepted, writes. The network also
    /// writes when it restores what was not used for months, so only a second
    /// time counts.
    fn writes(&self, call: &Call) -> bool {
        let wrote = || self.chain.env.cost_estimate().resources().write_entries > 0;
        wrote() && (self.call(call).is_err() || wrote())
    }

    fn names(&self) -> Names {
        let people = self.chain.accounts.iter().map(address).zip(PEOPLE);
        let tokens = self.tokens.iter().map(address).zip(TOKENS);
        let mut names: Names = people.chain(tokens).map(|(a, n)| (a, n.to_string())).collect();
        names.push((address(&self.id), ITSELF.into()));
        names
    }

    fn stored(&self) -> Vec<ScVal> {
        let env = &self.chain.env;
        let maps = env.as_contract(&self.id, || [env.storage().instance().all(), env.storage().persistent().all()]);
        let all = maps.iter().flat_map(|m| m.iter().flat_map(|(k, v)| [k, v]).collect::<Vec<_>>());
        all.filter_map(|v| ScVal::try_from_val(env, &v).ok()).collect()
    }
}

fn host_args(chain: &Chain, args: &[ScVal]) -> HostVec<Val> {
    let env = &chain.env;
    let args = args.iter().map(|a| -> Val { a.try_into_val(env).expect("a valid value") });
    HostVec::from_iter(env, args)
}

fn reason(failure: &Failure) -> String {
    match failure {
        Failure::Contract(code) => format!("error #{code}"),
        Failure::Host(text) => text.clone(),
    }
}

pub fn call(function: &str, args: Vec<ScVal>, names: &Names) -> Call {
    let shown: Vec<_> = args.iter().map(|a| show(a, names)).collect();
    Call { function: function.into(), text: format!("{function}({})", shown.join(", ")), args }
}

/// How much can be done in this world: different functions that accept
/// something first, then how often.
fn liveliness(old: &Contract, world: World) -> (usize, usize) {
    let names = world.names();
    let mut found = vec![];
    world.stored().iter().for_each(|v| symbols(v, &mut found));
    let pool = pool(old, &names, &found);
    let functions: Vec<_> =
        old.functions.iter().filter(|f| f.name != "__constructor" && !replaces_code(f)).collect();
    let (mut rng, mut worked, mut total) = (Rng::new(1), BTreeSet::new(), 0);
    for _ in 0..12 * functions.len() {
        let f = functions[rng.below(functions.len() as u64) as usize];
        let Ok(call) = random_call(&pool, &mut rng, f, &names) else { continue };
        world.chain.advance(5);
        if world.call(&call).is_ok() {
            worked.insert(&f.name);
            total += 1;
        }
    }
    (worked.len(), total)
}

/// Finds arguments the contract accepts at its start. `given` are the ones the
/// user chose, by name.
fn find_start(
    old: &Contract,
    with_tokens: bool,
    given: &serde_json::Value,
    names: &Names,
) -> Result<Vec<Start>, String> {
    let constructor = old.function("__constructor");
    let Some(f) = constructor.or_else(|| FIRST.iter().find_map(|n| old.function(n))) else {
        return match given.as_object() {
            Some(o) if o.is_empty() => Ok(vec![Start::default()]),
            _ => Err("--init: the old version has no constructor and no initialize function".into()),
        };
    };
    let pool = pool(old, names, &[]);
    let object = given.as_object().ok_or("--init needs names and values, such as {\"admin\": \"alice\"}")?;
    for name in object.keys() {
        if !f.inputs.iter().any(|i| i.0 == *name) {
            return Err(format!("--init: {} has no argument {name:?}", f.name));
        }
    }
    // The first ones that are accepted compete: a token with a cap of zero
    // starts too, but nothing can be done with it.
    let (mut last, mut accepted, mut too_much) = (String::new(), vec![], 0);
    for attempt in 0..300 {
        let mut rng = Rng::new(attempt);
        let (mut args, mut people) = (vec![], 0);
        for (name, t) in &f.inputs {
            args.push(match given.get(name) {
                Some(json) => pool.read_json(t, json, names)?,
                // First a different person for every role, then anything.
                None if attempt == 0 && matches!(t, Type::Address) && !names_a_token(name) => {
                    people += 1;
                    ScVal::Address(pool.accounts[(people - 1) % PEOPLE.len()].clone())
                }
                None => pool.any_or_token(&mut rng, t, name).map_err(|e| format!("{}: {name}: {e}", f.name))?,
            });
        }
        // Nobody starts with the same owner twice, but later it is worth a try.
        let twice = |((name, t), arg): (&(String, Type), &ScVal)| {
            given.get(name).is_none() && matches!(t, Type::Vec(_)) && repeats(arg)
        };
        if attempt < 200 && f.inputs.iter().zip(&args).any(twice) {
            continue;
        }
        let made = call(&f.name, args.clone(), names);
        let start = match constructor {
            Some(_) => Start { constructor: args, first: None },
            None => Start { constructor: vec![], first: Some(made.clone()) },
        };
        match World::new(old, &start, with_tokens) {
            Ok(world) => accepted.push((liveliness(old, world), start)),
            Err(why) => {
                too_much += usize::from(why.ends_with(TOO_MUCH));
                last = format!("{} ({why})", made.text);
            }
        }
        // Reaching the limit of the network takes long, so do not go on with that.
        let hopeless = too_much == 5 && accepted.is_empty();
        if hopeless || accepted.len() == STARTS || f.inputs.iter().all(|i| given.get(&i.0).is_some()) {
            break;
        }
    }
    if !accepted.is_empty() {
        accepted.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        return Ok(accepted.into_iter().take(STARTS_USED).map(|(_, start)| start).collect());
    }
    Err(format!(
        "could not start the old version. Last try: {last}\n\
         Give the arguments yourself, for example --init '{{\"{}\": ...}}'\n  {}",
        f.inputs.first().map_or("name", |i| &i.0),
        f.signature()
    ))
}

/// Whether a list has the same item twice.
fn repeats(list: &ScVal) -> bool {
    let ScVal::Vec(Some(items)) = list else { return false };
    items.iter().enumerate().any(|(i, item)| items[..i].contains(item))
}

fn pool<'a>(contract: &'a Contract, names: &Names, symbols: &[String]) -> Pool<'a> {
    let pick = |wanted: &[&str]| {
        names.iter().filter(|(_, n)| wanted.contains(&n.as_str())).map(|(a, _)| a.clone()).collect::<Vec<_>>()
    };
    Pool {
        types: &contract.types,
        accounts: pick(&PEOPLE),
        tokens: pick(&TOKENS),
        contract: pick(&[ITSELF]).pop(),
        symbols: symbols.to_vec(),
        favourites: vec![],
        depth: Default::default(),
    }
}

/// `migrate` or `migrate {"operator": "alice"}`.
fn parse_after(new: &Contract, names: &Names, text: &str) -> Result<Call, String> {
    let (name, json) = text.trim().split_once(' ').unwrap_or((text.trim(), "{}"));
    let f = new.function(name).ok_or_else(|| format!("--after: the new version has no function {name}"))?;
    let json: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("--after {name}: {e}"))?;
    let pool = pool(new, names, &[]);
    let args = f.inputs.iter().map(|(n, t)| {
        let given = json.get(n).ok_or_else(|| format!("--after: {} needs {n:?}", f.signature()))?;
        pool.read_json(t, given, names)
    });
    Ok(call(name, args.collect::<Result<_, _>>()?, names))
}

impl Plan {
    pub fn new(
        old: Contract,
        new: Contract,
        init: &serde_json::Value,
        after: &[String],
        expected: BTreeSet<String>,
    ) -> Result<Self, String> {
        let with_tokens = old.calls_others() || new.calls_others();
        // Addresses are made in a fixed order, so they are the same every time.
        let blank = Chain::new(START, PEOPLE.len());
        let mut names: Names =
            blank.accounts.iter().map(address).zip(PEOPLE).map(|(a, n)| (a, n.to_string())).collect();
        if with_tokens {
            for name in TOKENS {
                let token = blank.env.register_stellar_asset_contract_v2(blank.accounts[0].clone());
                names.push((address(&token.address()), name.into()));
            }
        }
        for contract in [&old, &new] {
            let upload = || {
                let wasm = soroban_sdk::Bytes::from_slice(&blank.env, &contract.wasm);
                blank.env.deployer().upload_contract_wasm(wasm)
            };
            catch_unwind(AssertUnwindSafe(upload))
                .map_err(|_| format!("{}: the network would refuse this file", contract.label))?;
        }
        let starts = find_start(&old, with_tokens, init, &names)?;
        let world = World::new(&old, &starts[0], with_tokens)?;
        let names = world.names();
        let mut found = vec![];
        world.stored().iter().for_each(|v| symbols(v, &mut found));
        let after = after.iter().map(|a| parse_after(&new, &names, a)).collect::<Result<_, _>>()?;

        let mut plan = Self {
            hashes: [&old, &new].map(|version| format!("0x{}", version.sha256())),
            old,
            new,
            names,
            starts,
            with_tokens,
            after,
            changes: vec![],
            unsupported: vec![],
            reads: vec![],
            symbols: found,
            expected,
            met: Mutex::default(),
            seen: BTreeSet::new(),
            upgrade_reads: BTreeSet::new(),
            cost: Mutex::default(),
        };
        plan.sort_functions()?;
        Ok(plan)
    }

    /// Functions both versions have, with the same interface.
    fn shared(&self) -> Vec<Function> {
        let keep = |f: &&Function| {
            f.name != "__constructor"
                && !replaces_code(f)
                && self.old.same_interface(f, &self.new)
        };
        self.old.functions.iter().filter(keep).cloned().collect()
    }

    /// Tries the old version, to learn which functions only read. A function
    /// only reads when it worked, wrote nothing, reported nothing and nobody
    /// had to sign.
    fn sort_functions(&mut self) -> Result<(), String> {
        let mut shared = self.shared();
        let pool = pool(&self.old, &self.names, &self.symbols);
        let mut unsupported = vec![];
        shared.retain(|f| {
            let tries = (0..20).map(|seed| random_call(&pool, &mut Rng::new(seed), f, &self.names).map(|_| ()));
            let samples = f.inputs.iter().map(|(name, t)| pool.samples(t, name).map(|_| ()));
            let problem = tries.chain(samples).find_map(Result::err);
            unsupported.extend(problem.iter().map(|why| (f.name.clone(), why.clone())));
            problem.is_none()
        });
        let (mut worked, mut changed) = (BTreeSet::new(), BTreeSet::new());
        for seed in 0..30 {
            let start = &self.starts[seed as usize % self.starts.len()];
            let world = World::new(&self.old, start, self.with_tokens)?;
            let mut rng = Rng::new(seed);
            for _ in 0..3 * shared.len().max(10) {
                if shared.is_empty() {
                    break;
                }
                let f = &shared[rng.below(shared.len() as u64) as usize];
                let call = random_call(&pool, &mut rng, f, &self.names)?;
                // Some functions only do something after a while.
                world.chain.advance(if rng.chance(10) { rng.pick(&[1, 7, 30]) * DAY } else { 5 });
                if let Ok(receipt) = world.call(&call) {
                    worked.insert(f.name.clone());
                    if world.writes(&call) || !receipt.events.is_empty() || !receipt.signers.is_empty() {
                        changed.insert(f.name.clone());
                    }
                }
            }
        }
        let reading = shared.iter().filter(|f| worked.contains(&f.name) && !changed.contains(&f.name)).count();
        let per_function = (READS / reading.max(1)).clamp(1, READS_PER_FUNCTION);
        for f in shared {
            if !worked.contains(&f.name) || changed.contains(&f.name) {
                self.changes.push(f);
                continue;
            }
            let samples: Vec<Vec<ScVal>> =
                f.inputs.iter().map(|(name, t)| pool.samples(t, name)).collect::<Result<_, _>>()?;
            // Different combinations, spread over all arguments.
            let (mut rng, mut rows) = (Rng::new(0), vec![]);
            let all = samples.iter().map(Vec::len).fold(1, usize::saturating_mul);
            for i in 0..20 * per_function {
                let row: Vec<ScVal> = match &samples[..] {
                    [only] => vec![only[i % only.len()].clone()],
                    _ => samples.iter().map(|s| s[rng.below(s.len() as u64) as usize].clone()).collect(),
                };
                if !rows.contains(&row) {
                    rows.push(row);
                }
                if rows.len() == per_function.min(all) {
                    break;
                }
            }
            self.reads.extend(rows.into_iter().map(|args| call(&f.name, args, &self.names)));
        }
        self.unsupported = unsupported;
        Ok(())
    }

    /// Whether a difference was reported or meant.
    fn news(&self, signature: &str) -> News {
        let mut meant: Vec<&String> = self.expected.iter().filter(|e| *e == signature).collect();
        let mut known = !meant.is_empty();
        if let Some((kind, names)) = signature.split_once(": different ") {
            // `upgrade: different cap, name` also covers a history where only the
            // cap differs, and two lines can cover one difference together.
            let covered = names.split(", ").map(|name| {
                let covers = |e: &&String| {
                    e.split_once(": different ").is_some_and(|(k, n)| k == kind && n.split(", ").any(|n| n == name))
                };
                let before = meant.len();
                meant.extend(self.expected.iter().filter(covers));
                meant.len() > before || (kind == "upgrade" && self.upgrade_reads.contains(name))
            });
            known |= covered.fold(true, |all, one| all & one);
        }
        if !known {
            return if self.seen.contains(signature) { News::Reported } else { News::New };
        }
        self.met.lock().expect("no panic while comparing").extend(meant.into_iter().cloned());
        News::Expected
    }

    /// Calls the functions that replace the code on both sides, right after the
    /// upgrade, with other code that exists. With the code of the new version one
    /// side could say that it already has it. In a history these functions would
    /// replace the versions that are compared. Returns which ones were accepted by both, and
    /// the differences.
    pub fn check_replacing(self: &Arc<Self>) -> (BTreeSet<String>, Vec<Finding>) {
        let (mut accepted, mut findings) = (BTreeSet::new(), vec![]);
        let pool = pool(&self.old, &self.names, &self.symbols);
        let hash = ScVal::Bytes(ScBytes(Sha256::digest(OTHER).to_vec().try_into().expect("32 bytes")));
        for f in &self.old.functions {
            if !replaces_code(f) || !self.old.same_interface(f, &self.new) || !f.inputs.iter().any(|i| is_hash(&i.1)) {
                continue;
            }
            let mut seen = BTreeSet::new();
            for seed in 0..REPLACING {
                let Ok(mut call) = random_call(&pool, &mut Rng::new(seed), f, &self.names) else { break };
                for (arg, (_, t)) in call.args.iter_mut().zip(&f.inputs) {
                    if is_hash(t) {
                        *arg = hash.clone();
                    }
                }
                let call = self::call(&f.name, call.args, &self.names);
                let i = seed as usize % self.starts.len();
                let mut ops = vec![Op::Start(i, self.start_text(i)), Op::Upgrade, Op::Call(call)];
                if i == 0 {
                    ops.remove(0);
                }
                let mut sides = [self.side(false), self.side(true)];
                let mut steps = vec![];
                for op in &ops {
                    let outcomes = sides.each_mut().map(|side| {
                        side.upload(OTHER);
                        side.apply(op)
                    });
                    steps.push(Step { op: format!("{op:?}"), outcomes });
                }
                let [old, new] = &steps.last().expect("a call").outcomes;
                let what = match (old, new) {
                    (Outcome::Ok(a), Outcome::Ok(b)) => {
                        accepted.insert(f.name.clone());
                        if a == b {
                            continue;
                        }
                        format!("different {}", accepted_difference(a, b))
                    }
                    (Outcome::Rejected(_), Outcome::Rejected(_)) => continue,
                    (Outcome::Rejected(why), _) | (_, Outcome::Rejected(why)) if made_up(why) => continue,
                    _ => format!("old {}, new {}", old.label(), new.label()),
                };
                let what = format!("{}: {what}", titled(f));
                if self.news(&what) == News::New && seen.insert(what.clone()) {
                    findings.push(Finding { what, seed: None, steps, reads: vec![] });
                }
            }
        }
        (accepted, findings)
    }

    /// Functions that callers can no longer use as before.
    pub fn check_interface(&self) -> Vec<Finding> {
        let mut findings = vec![];
        for f in self.old.functions.iter().filter(|f| f.name != "__constructor") {
            let (what, new) = match self.new.function(&f.name) {
                None => ("removed", "no longer there".into()),
                Some(n) if !self.old.same_interface(f, &self.new) => ("another interface", n.signature()),
                Some(_) => continue,
            };
            let what = format!("{}: {what}", titled(f));
            if self.news(&what) == News::New {
                let reads = vec![[f.name.clone(), f.signature(), new]];
                findings.push(Finding { what, seed: None, steps: vec![], reads });
            }
        }
        findings
    }

    pub fn side(self: &Arc<Self>, new: bool) -> Running {
        let world = World::new(&self.old, &self.starts[0], self.with_tokens).expect("it started before");
        Running { plan: self.clone(), world, new, upgraded: false }
    }
}

fn random_call(pool: &Pool, rng: &mut Rng, f: &Function, names: &Names) -> Result<Call, String> {
    let args = f.inputs.iter().map(|(name, t)| pool.any(rng, t, name));
    let args = args.collect::<Result<_, _>>().map_err(|e| format!("{}: {e}", f.name))?;
    Ok(call(&f.name, args, names))
}

/// One of the two copies.
pub struct Running {
    plan: Arc<Plan>,
    world: World,
    new: bool,
    upgraded: bool,
}

impl Running {
    /// Puts code on the network.
    fn upload(&self, wasm: &[u8]) -> BytesN<32> {
        let env = &self.world.chain.env;
        env.cost_estimate().budget().reset_unlimited();
        env.deployer().upload_contract_wasm(soroban_sdk::Bytes::from_slice(env, wasm))
    }

    fn upgrade(&mut self) -> Outcome {
        self.upgraded = true;
        if !self.new {
            return Outcome::Ok(vec![]);
        }
        let hash = self.upload(&self.plan.new.wasm);
        let env = &self.world.chain.env;
        env.as_contract(&self.world.id, || env.deployer().update_current_contract(ContractExecutable::Wasm(hash)));
        for call in &self.plan.after {
            if let Err(e) = self.world.call(call) {
                return Outcome::Rejected(format!("{} refused: {}", call.text, reason(&e)));
            }
        }
        Outcome::Ok(vec![])
    }

    /// A contract that shows the hash of its own code shows another one after every
    /// upgrade, and that says nothing.
    fn without_hash(&self, text: String) -> String {
        self.plan.hashes.iter().fold(text, |text, hash| text.replace(hash, OWN_CODE))
    }

    /// Who signed, what came back, the types of that, and the events.
    fn receipt(&self, receipt: &Receipt, call: &str) -> Vec<String> {
        let names = &self.plan.names;
        let signed = |(who, what): &(Address, AuthorizedInvocation)| {
            let (what, inner) = self.signed(what);
            let who = show(&ScVal::Address(address(who)), names);
            // Signing for the call itself goes without saying.
            let what = if what == call { String::new() } else { format!(" for {what}") };
            let inner: String = inner.iter().map(|i| format!(" and {i}")).collect();
            format!("{who}{what}{inner}")
        };
        let mut signers: Vec<_> = receipt.signers.iter().map(signed).collect();
        signers.sort();
        // Asking the same person twice for this very call is asking once.
        signers.dedup_by(|a, b| a == b && !a.contains(' '));
        let (mut types, mut events) = (vec![shape(&receipt.value)], vec![]);
        for e in &receipt.events {
            let list = |v: &[ScVal]| v.iter().map(|v| show(v, names)).collect::<Vec<_>>().join(", ");
            let (name, topics) =
                e.topics.split_first().map_or(("".into(), &[][..]), |(n, t)| (show(n, names), t));
            events.push(format!("event {name}({}) {}", list(topics), show(&e.data, names)));
            types.extend(topics.iter().chain([&e.data]).map(shape));
        }
        let mut out = vec![
            format!("signed by {}", if signers.is_empty() { "nobody".into() } else { signers.join(", ") }),
            format!("returned {}", show(&receipt.value, names)),
            format!("types {}", types.join(", ")),
        ];
        out.extend(events);
        out.into_iter().map(|line| self.without_hash(line)).collect()
    }

    /// A signed call as text, and the calls inside it.
    fn signed(&self, what: &AuthorizedInvocation) -> (String, Vec<String>) {
        let (env, names) = (&self.world.chain.env, &self.plan.names);
        let text = match &what.function {
            AuthorizedFunction::Contract((contract, function, args)) => {
                let args: Vec<_> = args
                    .iter()
                    .map(|a| ScVal::try_from_val(env, &a).map_or("?".into(), |a| show(&a, names)))
                    .collect();
                let on = match *contract == self.world.id {
                    true => String::new(),
                    false => format!("{}.", show(&ScVal::Address(address(contract)), names)),
                };
                format!("{on}{}({})", show(&ScVal::from(function), names), args.join(", "))
            }
            other => format!("{other:?}"),
        };
        let inner = what.sub_invocations.iter().flat_map(|i| {
            let (text, inner) = self.signed(i);
            [text].into_iter().chain(inner)
        });
        (text, inner.collect())
    }
}

impl Side<Op> for Running {
    fn apply(&mut self, op: &Op) -> Outcome {
        let call = match op {
            Op::Upgrade => return self.upgrade(),
            Op::Start(i, _) => {
                let plan = &self.plan;
                self.world = World::new(&plan.old, &plan.starts[*i], plan.with_tokens).expect("it started before");
                return Outcome::Ok(vec![]);
            }
            Op::Wait(seconds) => {
                self.world.chain.advance(*seconds);
                return Outcome::Ok(vec![]);
            }
            Op::Until(time) => {
                self.world.chain.wait_until(*time);
                return Outcome::Ok(vec![]);
            }
            Op::Call(call) => call,
        };
        self.world.chain.advance(5);
        match self.world.call(call) {
            Ok(receipt) => {
                if self.upgraded {
                    let spent = self.world.chain.env.cost_estimate().resources().instructions;
                    let mut cost = self.plan.cost.lock().expect("no panic while counting");
                    let entry = cost[self.new as usize].entry(call.function.clone()).or_default();
                    *entry = (entry.0 + 1, entry.1 + spent);
                }
                Outcome::Ok(self.receipt(&receipt, &call.text))
            }
            Err(e) => Outcome::Rejected(reason(&e)),
        }
    }

    /// Before the upgrade both copies run the same code, so there is nothing to
    /// compare yet.
    fn state(&mut self) -> State {
        let mut state = State::new();
        if !self.upgraded {
            return state;
        }
        for read in &self.plan.reads {
            let value = match self.world.call(read) {
                Ok(receipt) => {
                    // A read that starts to ask for a signature, to report or
                    // to write is not the same read any more.
                    let mut parts = self.receipt(&receipt, &read.text);
                    if self.world.writes(read) {
                        parts.push("writes".into());
                    }
                    parts.remove(1);
                    state.insert(format!("{} besides its value", read.text), parts.join("; "));
                    self.without_hash(show(&receipt.value, &self.plan.names))
                }
                Err(e) => {
                    let value = format!("{REFUSED}{}", reason(&e));
                    if made_up(&reason(&e)) {
                        state.insert(format!("{} besides its value", read.text), value.clone());
                    }
                    value
                }
            };
            state.insert(read.text.clone(), value);
        }
        for (token, name) in self.world.tokens.iter().zip(TOKENS) {
            let people = self.world.chain.accounts.iter().zip(PEOPLE);
            for (holder, who) in people.chain([(&self.world.id, ITSELF)]) {
                let balance = self.world.chain.balance(token, holder);
                state.insert(format!("{name} held({who})"), balance.to_string());
            }
        }
        state
    }
}

fn made_up(reason: &str) -> bool {
    reason == NOT_THERE || reason == NOT_IN_TOKEN
}

/// Which parts of a receipt differ.
fn accepted_difference(old: &[String], new: &[String]) -> String {
    let differs = |i: usize| old.get(i) != new.get(i);
    let events = old.get(3..) != new.get(3..);
    let parts = [
        (differs(0), "signatures"),
        (differs(1), "return value"),
        (events, "events"),
        (differs(2) && !differs(1) && !events, "types"),
    ];
    parts.iter().filter(|p| p.0).map(|p| p.1).collect::<Vec<_>>().join(", ")
}

/// The plan as the engine sees it.
pub struct Compare(pub Arc<Plan>);

impl Spec for Compare {
    type Op = Op;

    fn side(&self, new: bool) -> impl Side<Op> {
        self.0.side(new)
    }

    /// The upgrade comes early, or somewhere in the middle half. Some contracts,
    /// such as an auction, are over soon, so half of the histories let no extra
    /// time pass before it.
    fn sequence(&self, rng: &mut Rng, length: usize) -> Vec<Op> {
        let plan = &self.0;
        let mut pool = pool(&plan.old, &plan.names, &plan.symbols);
        pool.choose_favourites(rng);
        let mut ops = vec![];
        let start = if rng.chance(50) { 0 } else { rng.below(plan.starts.len() as u64) as usize };
        if start > 0 {
            ops.push(Op::Start(start, plan.start_text(start)));
        }
        // Mistakes hide at the very second something ends. So remember every time
        // that was used, and every length of time counted from each call.
        let (mut now, mut spans) = (START, vec![]);
        let started = &plan.starts[start];
        let args = started.constructor.iter().chain(started.first.iter().flat_map(|c| &c.args));
        args.for_each(|a| times(a, &mut spans));
        // The same calls run on the old version while they are made up, because the
        // best arguments are the values that the contract shows: exactly the
        // lowest bid, or the whole balance.
        let world = World::new(&plan.old, started, plan.with_tokens).expect("it started before");
        let mut moments: Vec<u64> = spans.iter().copied().filter(|t| *t >= START).collect();
        spans.retain(|t| (30..START).contains(t));

        let at = match rng.chance(40) {
            true => 1 + rng.below(8.min(length as u64 / 2)) as usize,
            false => length / 4 + rng.below((length / 2).max(1) as u64) as usize,
        };
        let calm = rng.chance(50);
        for i in 0..length {
            if i == at {
                ops.push(Op::Upgrade);
            }
            let time_passes = i >= at || !calm;
            if plan.changes.is_empty() || (time_passes && rng.chance(4)) {
                let seconds = rng.pick(&[1, 7, 30]) * DAY;
                now += seconds;
                world.chain.advance(seconds);
                ops.push(Op::Wait(seconds));
                continue;
            }
            if time_passes && rng.chance(12) {
                let soon = now + 10..now + 400 * DAY;
                let soon: Vec<u64> = moments.iter().copied().filter(|m| soon.contains(m)).collect();
                if !soon.is_empty() {
                    let time = rng.pick(&soon) + rng.pick(&[0, 1, 2]) - 1;
                    world.chain.wait_until(time);
                    ops.push(Op::Until(time));
                    now = time - 5;
                }
            }
            let f = &plan.changes[rng.below(plan.changes.len() as u64) as usize];
            let mut call = random_call(&pool, rng, f, &plan.names).expect("it worked before");
            now += 5;
            world.chain.advance(5);
            if !plan.reads.is_empty() && rng.chance(35) {
                let read = &plan.reads[rng.below(plan.reads.len() as u64) as usize];
                let mut shown = vec![];
                if let Ok(receipt) = world.call(read) {
                    numbers(&receipt.value, &mut shown);
                    moments.extend(shown.iter().filter_map(|n| u64::try_from(*n).ok()).filter(|n| *n >= START));
                }
                let places: Vec<usize> =
                    (0..f.inputs.len()).filter(|i| number(&f.inputs[*i].1, 1).is_some()).collect();
                if !shown.is_empty() && !places.is_empty() {
                    let place = rng.pick(&places);
                    let value = rng.pick(&shown).saturating_add(rng.pick(&[0, 0, 0, 1, -1]));
                    if let Some(value) = number(&f.inputs[place].1, value) {
                        call.args[place] = value;
                        call = self::call(&f.name, call.args, &plan.names);
                    }
                }
            }
            let _ = world.call(&call);
            let mut used = spans.clone();
            call.args.iter().for_each(|a| times(a, &mut used));
            moments.extend(used.iter().map(|t| if *t < START { now + t } else { *t }));
            ops.push(Op::Call(call));
        }
        ops
    }

    fn kind<'a>(&self, op: &'a Op) -> &'a str {
        match op {
            Op::Upgrade => "upgrade",
            Op::Wait(_) | Op::Until(_) => "wait",
            Op::Start(..) => "start",
            Op::Call(call) => &call.function,
        }
    }

    fn accepted_difference(&self, old: &[String], new: &[String]) -> String {
        accepted_difference(old, new)
    }

    fn news(&self, signature: &str) -> News {
        self.0.news(signature)
    }

    fn made_up(&self, op: Option<&Op>, reason: &str) -> bool {
        // A contract that calls itself by mistake is worth a report. One that got its
        // own address where it needs another contract is not.
        let itself = |call: &Call| call.text.contains(ITSELF);
        made_up(reason) || (reason == TO_ITSELF && matches!(op, Some(Op::Call(call)) if itself(call)))
    }

    fn idle(&self) -> Op {
        Op::Wait(5)
    }
}

impl Plan {
    /// `constructor(admin: alice, cap: 1000)`
    pub fn start_text(&self, i: usize) -> String {
        let start = &self.starts[i];
        let (name, args) = match &start.first {
            Some(first) => (first.function.as_str(), &first.args),
            None => ("__constructor", &start.constructor),
        };
        let inputs = self.old.function(name).map_or(&[][..], |f| &f.inputs);
        let args = inputs.iter().zip(args).map(|((n, _), a)| format!("{n}: {}", show(a, &self.names)));
        format!("{}({})", name.trim_start_matches('_'), args.collect::<Vec<_>>().join(", "))
    }
}

/// A step of a short sequence with what both sides did.
pub struct Step {
    pub op: String,
    pub outcomes: [Outcome; 2],
}

/// Runs a history again and keeps every step, and the reads that differ in the
/// end as (read, old, new). Unless the upgrade is the last step, that leaves out
/// what the upgrade had already changed by itself.
pub fn trace(plan: &Arc<Plan>, ops: &[Op]) -> (Vec<Step>, Vec<[String; 3]>) {
    let mut sides = [plan.side(false), plan.side(true)];
    let differ = |sides: &mut [Running; 2]| -> Vec<[String; 3]> {
        let (old, new) = (sides[0].state(), sides[1].state());
        let keys: BTreeSet<_> = old.keys().chain(new.keys()).collect();
        let get = |s: &State, key: &String| s.get(key).cloned().unwrap_or("nothing".into());
        let rows = keys.iter().map(|key| [key.to_string(), get(&old, key), get(&new, key)]);
        let unknown = |v: &String| v.strip_prefix(REFUSED).is_some_and(made_up);
        let refused = |v: &String| v.starts_with(REFUSED);
        let left_out = |[read, o, n]: &[String; 3]| {
            (unknown(o) || unknown(n)) && (read.ends_with(" besides its value") || (refused(o) && refused(n)))
        };
        rows.filter(|r| r[1] != r[2] && !left_out(r)).collect()
    };
    let (mut steps, mut before, mut waited) = (vec![], BTreeSet::new(), 0);
    for (i, op) in ops.iter().enumerate() {
        let outcomes = [sides[0].apply(op), sides[1].apply(op)];
        if let Op::Wait(seconds) = op {
            waited += seconds;
            if matches!(ops.get(i + 1), Some(Op::Wait(_))) {
                continue;
            }
        }
        let text = if waited > 0 { format!("{:?}", Op::Wait(waited)) } else { format!("{op:?}") };
        waited = 0;
        steps.push(Step { op: text, outcomes });
        if matches!(op, Op::Upgrade) && i + 1 < ops.len() {
            before = differ(&mut sides).iter().map(|r| function_of(&r[0]).to_string()).collect();
        }
    }
    let mut reads = differ(&mut sides);
    reads.retain(|r| !before.contains(function_of(&r[0])));
    (steps, reads)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::xdr::ScSpecTypeBytesN;

    #[test]
    fn only_some_functions_replace_the_code() {
        let hash = || Type::BytesN(ScSpecTypeBytesN { n: 32 });
        let replaces = |name: &str, input: &str, t| {
            replaces_code(&Function { name: name.into(), inputs: vec![(input.into(), t)], outputs: vec![] })
        };
        assert!(replaces("upgrade", "to", Type::Address));
        assert!(replaces("upgrade_contract", "hash", hash()));
        assert!(replaces("deploy", "wasm_hash", hash()));
        assert!(!replaces("upgrade_delay", "seconds", Type::U64));
        assert!(!replaces("__constructor", "wasm_hash", hash()));
        assert!(!replaces("initialize", "wasm_hash", hash()));
    }
}
