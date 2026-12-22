//! Builds a history with the old version, upgrades one of two copies in place,
//! goes on with the same calls on both, and compares.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use soroban_sdk::{
    testutils::storage::{Instance as _, Persistent as _},
    token::StellarAssetClient,
    xdr::{ScAddress, ScVal},
    Address, ContractExecutable, TryFromVal, TryIntoVal, Val, Vec as HostVec,
};

use crate::chain::{Chain, Failure, Receipt};
use crate::contract::{Contract, Function};
use crate::engine::{function_of, Outcome, Side, Spec, State};
use crate::rng::Rng;
use crate::values::{names_a_token, show, symbols, Names, Pool, START};

pub const PEOPLE: [&str; 4] = ["alice", "bob", "carol", "dave"];
const TOKENS: [&str; 2] = ["token_a", "token_b"];
const DAY: u64 = 86_400;
/// Reads with more combinations than this are only sampled.
const READS_PER_FUNCTION: usize = 16;
/// Accepted starts to choose from.
const STARTS: usize = 12;

/// Functions that replace the code. Random arguments make no sense for them.
pub fn replaces_code(f: &Function) -> bool {
    f.name.starts_with("upgrade") || f.name.starts_with("update_contract") || f.inputs.iter().any(|i| i.0.contains("wasm"))
}

#[derive(Clone)]
pub enum Op {
    Call(Call),
    Wait(u64),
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
            Self::Wait(seconds) => write!(f, "wait {} days", seconds / DAY),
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
    pub start: Start,
    pub with_tokens: bool,
    /// Calls to make right after the upgrade, such as a migration.
    pub after: Vec<Call>,
    /// Functions that change something, and all functions to try.
    pub changes: Vec<Function>,
    pub reads: Vec<Call>,
    pub symbols: Vec<String>,
    /// Differences that are already reported or were expected.
    pub seen: BTreeSet<String>,
    /// Which of those really happened.
    pub met: Mutex<BTreeSet<String>>,
    /// Reads that went wrong at the upgrade itself; every later step would show
    /// them again.
    pub lost_reads: BTreeSet<String>,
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
        let id = catch_unwind(AssertUnwindSafe(|| env.register(old.wasm.as_slice(), args)))
            .map_err(|_| "the constructor refused these arguments".to_string())?;
        let world = Self { chain, id, tokens };
        if let Some(first) = &start.first {
            world.call(first).map_err(|e| format!("{} was refused: {}", first.text, reason(&e)))?;
        }
        Ok(world)
    }

    fn call(&self, call: &Call) -> Result<Receipt, Failure> {
        self.chain.call(&self.id, &call.function, host_args(&self.chain, &call.args))
    }

    fn names(&self) -> Names {
        let people = self.chain.accounts.iter().map(address).zip(PEOPLE);
        let tokens = self.tokens.iter().map(address).zip(TOKENS);
        let mut names: Names = people.chain(tokens).map(|(a, n)| (a, n.to_string())).collect();
        names.push((address(&self.id), "this_contract".into()));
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
) -> Result<Start, String> {
    let first = ["initialize", "init", "__init"];
    let constructor = old.function("__constructor");
    let Some(f) = constructor.or_else(|| first.iter().find_map(|n| old.function(n))) else {
        return Ok(Start::default());
    };
    let pool = pool(old, names, &[]);
    for name in given.as_object().map(|o| o.keys()).into_iter().flatten() {
        if !f.inputs.iter().any(|i| i.0 == *name) {
            return Err(format!("--init: {} has no argument {name:?}", f.name));
        }
    }
    // The first ones that are accepted compete: a token with a cap of zero
    // starts too, but nothing can be done with it.
    let (mut last, mut accepted) = (String::new(), vec![]);
    for attempt in 0..300 {
        let mut rng = Rng::new(attempt);
        let (mut args, mut people) = (vec![], 0);
        for (name, t) in &f.inputs {
            use soroban_sdk::xdr::ScSpecTypeDef as Type;
            args.push(match given.get(name) {
                Some(json) => pool.read_json(t, json, names)?,
                // First a different person for every role, then anything.
                None if attempt == 0 && matches!(t, Type::Address) && !names_a_token(name) => {
                    people += 1;
                    ScVal::Address(pool.accounts[(people - 1) % PEOPLE.len()].clone())
                }
                None => pool.any(&mut rng, t, name).map_err(|e| format!("{}: {name}: {e}", f.name))?,
            });
        }
        let made = call(&f.name, args.clone(), names);
        let start = match constructor {
            Some(_) => Start { constructor: args, first: None },
            None => Start { constructor: vec![], first: Some(made.clone()) },
        };
        match World::new(old, &start, with_tokens) {
            Ok(world) => accepted.push((liveliness(old, world), start)),
            Err(why) => last = format!("{} ({why})", made.text),
        }
        if accepted.len() == STARTS || f.inputs.iter().all(|i| given.get(&i.0).is_some()) {
            break;
        }
    }
    let best = accepted.into_iter().rev().max_by_key(|(score, _)| *score);
    if let Some((_, start)) = best {
        return Ok(start);
    }
    Err(format!(
        "could not start the old version. Last try: {last}\n\
         Give the arguments yourself, for example --init '{{\"{}\": ...}}'\n  {}",
        f.inputs.first().map_or("name", |i| &i.0),
        f.signature()
    ))
}

fn pool<'a>(contract: &'a Contract, names: &Names, symbols: &[String]) -> Pool<'a> {
    let pick = |wanted: &[&str]| {
        names.iter().filter(|(_, n)| wanted.contains(&n.as_str())).map(|(a, _)| a.clone()).collect::<Vec<_>>()
    };
    Pool {
        types: &contract.types,
        accounts: pick(&PEOPLE),
        tokens: pick(&TOKENS),
        contract: pick(&["this_contract"]).pop(),
        symbols: symbols.to_vec(),
        favourites: vec![],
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
        let with_tokens = old.functions.iter().any(|f| f.inputs.iter().any(|(n, _)| names_a_token(n)))
            || old.types.values().any(|t| match t {
                soroban_sdk::xdr::ScSpecEntry::UdtStructV0(s) => {
                    s.fields.iter().any(|f| names_a_token(&f.name.to_utf8_string_lossy()))
                }
                _ => false,
            });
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
        let start = find_start(&old, with_tokens, init, &names)?;
        let world = World::new(&old, &start, with_tokens)?;
        let names = world.names();
        let mut found = vec![];
        world.stored().iter().for_each(|v| symbols(v, &mut found));
        let after = after.iter().map(|a| parse_after(&new, &names, a)).collect::<Result<_, _>>()?;

        let mut plan = Self {
            old, new, names, start, with_tokens, after,
            changes: vec![], reads: vec![], symbols: found,
            seen: expected, met: Mutex::default(), lost_reads: BTreeSet::new(), cost: Mutex::default(),
        };
        plan.sort_functions()?;
        Ok(plan)
    }

    /// Functions both versions have, with the same interface.
    fn shared(&self) -> Vec<Function> {
        let start = self.start.first.as_ref().map(|c| c.function.as_str());
        let keep = |f: &&Function| {
            f.name != "__constructor"
                && Some(f.name.as_str()) != start
                && !replaces_code(f)
                && self.new.function(&f.name).is_some_and(|n| n.same_interface(f))
        };
        self.old.functions.iter().filter(keep).cloned().collect()
    }

    /// Tries the old version, to learn which functions only read. A function
    /// only reads when it worked, wrote nothing, reported nothing and nobody
    /// had to sign.
    fn sort_functions(&mut self) -> Result<(), String> {
        let shared = self.shared();
        let pool = pool(&self.old, &self.names, &self.symbols);
        let (mut worked, mut changed) = (BTreeSet::new(), BTreeSet::new());
        for seed in 0..30 {
            let world = World::new(&self.old, &self.start, self.with_tokens)?;
            let mut rng = Rng::new(seed);
            for _ in 0..3 * shared.len().max(10) {
                if shared.is_empty() {
                    break;
                }
                let f = &shared[rng.below(shared.len() as u64) as usize];
                let call = random_call(&pool, &mut rng, f, &self.names)?;
                world.chain.advance(5);
                if let Ok(receipt) = world.call(&call) {
                    worked.insert(f.name.clone());
                    let written = world.chain.env.cost_estimate().resources().write_entries;
                    if written > 0 || !receipt.events.is_empty() || !receipt.signers.is_empty() {
                        changed.insert(f.name.clone());
                    }
                }
            }
        }
        for f in shared {
            if !worked.contains(&f.name) || changed.contains(&f.name) {
                self.changes.push(f);
                continue;
            }
            let mut rows: Vec<Vec<ScVal>> = vec![vec![]];
            for (name, t) in &f.inputs {
                let samples = pool.samples(t, name)?;
                rows = rows
                    .iter()
                    .flat_map(|row| samples.iter().map(|s| [row.as_slice(), std::slice::from_ref(s)].concat()))
                    .take(READS_PER_FUNCTION)
                    .collect();
            }
            self.reads.extend(rows.into_iter().map(|args| call(&f.name, args, &self.names)));
        }
        Ok(())
    }

    pub fn side(self: &Arc<Self>, new: bool) -> Running {
        let world = World::new(&self.old, &self.start, self.with_tokens).expect("it started before");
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
    fn upgrade(&mut self) -> Outcome {
        self.upgraded = true;
        if !self.new {
            return Outcome::Ok(vec![]);
        }
        let env = &self.world.chain.env;
        env.cost_estimate().budget().reset_unlimited();
        let wasm = soroban_sdk::Bytes::from_slice(env, &self.plan.new.wasm);
        let hash = env.deployer().upload_contract_wasm(wasm);
        env.as_contract(&self.world.id, || env.deployer().update_current_contract(ContractExecutable::Wasm(hash)));
        for call in &self.plan.after {
            if let Err(e) = self.world.call(call) {
                return Outcome::Rejected(format!("{} refused: {}", call.text, reason(&e)));
            }
        }
        Outcome::Ok(vec![])
    }

    fn receipt(&self, receipt: &Receipt) -> Vec<String> {
        let names = &self.plan.names;
        let list = |v: &[ScVal]| v.iter().map(|v| show(v, names)).collect::<Vec<_>>().join(", ");
        let signers: Vec<_> = receipt.signers.iter().map(|s| show(&ScVal::Address(address(s)), names)).collect();
        let mut out = vec![
            format!("signed by {}", if signers.is_empty() { "nobody".into() } else { signers.join(", ") }),
            format!("returned {}", show(&receipt.value, names)),
        ];
        for e in &receipt.events {
            let (name, topics) = e.topics.split_first().map_or(("".into(), &[][..]), |(n, t)| (show(n, names), t));
            out.push(format!("event {name}({}) {}", list(topics), show(&e.data, names)));
        }
        out
    }
}

impl Side<Op> for Running {
    fn apply(&mut self, op: &Op) -> Outcome {
        let call = match op {
            Op::Upgrade => return self.upgrade(),
            Op::Wait(seconds) => {
                self.world.chain.advance(*seconds);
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
                Outcome::Ok(self.receipt(&receipt))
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
            if self.plan.lost_reads.contains(&read.function) {
                continue;
            }
            let value = match self.world.call(read) {
                Ok(receipt) => show(&receipt.value, &self.plan.names),
                Err(e) => format!("refused: {}", reason(&e)),
            };
            state.insert(read.text.clone(), value);
        }
        for (token, name) in self.world.tokens.iter().zip(TOKENS) {
            let people = self.world.chain.accounts.iter().zip(PEOPLE);
            for (holder, who) in people.chain([(&self.world.id, "this_contract")]) {
                let balance = self.world.chain.balance(token, holder);
                state.insert(format!("{name} held({who})"), balance.to_string());
            }
        }
        state
    }
}

/// The plan as the engine sees it.
pub struct Compare(pub Arc<Plan>);

impl Spec for Compare {
    type Op = Op;

    fn side(&self, new: bool) -> impl Side<Op> {
        self.0.side(new)
    }

    /// The upgrade comes somewhere in the middle half.
    fn sequence(&self, rng: &mut Rng, length: usize) -> Vec<Op> {
        let plan = &self.0;
        let mut pool = pool(&plan.old, &plan.names, &plan.symbols);
        pool.choose_favourites(rng);
        let at = length / 4 + rng.below((length / 2).max(1) as u64) as usize;
        let mut ops = vec![];
        for i in 0..length {
            if i == at {
                ops.push(Op::Upgrade);
            }
            if plan.changes.is_empty() || rng.chance(4) {
                ops.push(Op::Wait(rng.pick(&[1, 7, 30]) * DAY));
                continue;
            }
            let f = &plan.changes[rng.below(plan.changes.len() as u64) as usize];
            ops.push(Op::Call(random_call(&pool, rng, f, &plan.names).expect("it worked before")));
        }
        ops
    }

    fn kind<'a>(&self, op: &'a Op) -> &'a str {
        match op {
            Op::Upgrade => "upgrade",
            Op::Wait(_) => "wait",
            Op::Call(call) => &call.function,
        }
    }

    fn accepted_difference(&self, old: &[String], new: &[String]) -> &'static str {
        match (old.first() == new.first(), old.get(1) == new.get(1)) {
            (false, _) => "signatures",
            (_, false) => "return value",
            _ => "events",
        }
    }

    fn known(&self, signature: &str) -> bool {
        let known = self.0.seen.contains(signature);
        if known {
            self.0.met.lock().expect("no panic while comparing").insert(signature.into());
        }
        known
    }
}

impl Plan {
    /// Functions that read something else right after the upgrade.
    pub fn changed_reads(self: &Arc<Self>, seed: u64, length: usize) -> BTreeSet<String> {
        let mut ops = Compare(self.clone()).sequence(&mut Rng::new(seed), length);
        let at = ops.iter().position(|op| matches!(op, Op::Upgrade)).expect("every history has one");
        ops.truncate(at + 1);
        trace(self, &ops).1.into_iter().map(|[read, ..]| function_of(&read).to_string()).collect()
    }
}

/// A step of a short sequence with what both sides did.
pub struct Step {
    pub op: String,
    pub outcomes: [Outcome; 2],
}

/// Runs a sequence again and keeps every step, and the reads that differ in the
/// end as (read, old, new).
pub fn trace(plan: &Arc<Plan>, ops: &[Op]) -> (Vec<Step>, Vec<[String; 3]>) {
    let mut sides = [plan.side(false), plan.side(true)];
    let steps = ops
        .iter()
        .map(|op| Step { op: format!("{op:?}"), outcomes: [sides[0].apply(op), sides[1].apply(op)] })
        .collect();
    let (old, new) = (sides[0].state(), sides[1].state());
    let differ = old.into_iter().filter_map(|(key, o)| {
        let n = new.get(&key).cloned().unwrap_or_default();
        (o != n).then_some([key, o, n])
    });
    (steps, differ.collect())
}
