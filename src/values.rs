//! Makes up arguments from the types in a contract's interface, and shows
//! values as text.

use std::cell::Cell;
use std::collections::BTreeMap;

use soroban_sdk::xdr::{
    Duration, Int128Parts, Int256Parts, ScAddress, ScBytes, ScError, ScMap, ScMapEntry, ScSpecEntry, ScSpecTypeDef as Type,
    ScSpecUdtUnionCaseV0 as Case, ScString, ScSymbol, ScVal, ScVec, TimePoint, UInt128Parts, UInt256Parts,
};

use crate::chain::{FIRST_LEDGER, LEDGER_SECONDS};
use crate::rng::Rng;

pub const START: u64 = 1_800_000_000;

/// Everything arguments are made of.
pub struct Pool<'a> {
    pub types: &'a BTreeMap<String, ScSpecEntry>,
    pub accounts: Vec<ScAddress>,
    pub tokens: Vec<ScAddress>,
    pub contract: Option<ScAddress>,
    /// Symbols found in the contract's own storage, such as role names.
    pub symbols: Vec<String>,
    /// Two accounts that one history is mostly about. Otherwise an approval and
    /// a transfer that uses it seldom meet.
    pub favourites: Vec<ScAddress>,
    /// How deep inside a type we are, because a type can contain itself.
    pub depth: Cell<u32>,
}

const DEEP: u32 = 6;

/// Whether an address with this name is probably a token contract.
pub fn names_a_token(name: &str) -> bool {
    const WORDS: [&str; 7] = ["token", "asset", "currency", "collateral", "underlying", "reserve", "sac"];
    let name = name.to_lowercase();
    WORDS.iter().any(|w| name.contains(w)) && !name.contains("owner")
}

/// Zero or one second would be over before the next call.
const DURATIONS: [&str; 11] = [
    "period", "duration", "interval", "lock", "delay", "window", "cooldown", "timeout", "term", "vesting", "cliff",
];

fn has(name: &str, words: &[&str]) -> bool {
    let name = name.to_lowercase();
    words.iter().any(|w| name.contains(w))
}

impl Pool<'_> {
    pub fn choose_favourites(&mut self, rng: &mut Rng) {
        // The first account is the one that got the first role at the start.
        let first = if rng.chance(50) { 0 } else { rng.below(self.accounts.len() as u64) as usize };
        let second = rng.below(self.accounts.len() as u64) as usize;
        self.favourites = vec![self.accounts[first].clone(), self.accounts[second].clone()];
    }

    /// An argument of type `t` for a parameter called `name`.
    pub fn any(&self, rng: &mut Rng, t: &Type, name: &str) -> Result<ScVal, String> {
        let depth = self.depth.get();
        if depth > 4 * DEEP {
            return Err("a type that never ends can not be made up".into());
        }
        self.depth.set(depth + 1);
        let made = self.inside(rng, t, name, depth > DEEP);
        self.depth.set(depth);
        made
    }

    fn inside(&self, rng: &mut Rng, t: &Type, name: &str, deep: bool) -> Result<ScVal, String> {
        Ok(match t {
            Type::Option(_) if deep => ScVal::Void,
            Type::Vec(_) if deep => list(vec![])?,
            Type::Map(_) if deep => map(vec![])?,
            Type::BytesN(b) if b.n > 65_536 => return Err("too many bytes".into()),
            Type::Error => ScVal::Error(ScError::Contract(rng.below(4) as u32)),
            Type::Bool => ScVal::Bool(rng.chance(50)),
            Type::Void => ScVal::Void,
            Type::Val => ScVal::U32(rng.below(4) as u32),
            Type::U32 if has(name, &["ledger"]) => {
                ScVal::U32(FIRST_LEDGER + rng.pick(&[0, 500, 100_000, 2_000_000]))
            }
            Type::U32 if has(name, &DURATIONS) => ScVal::U32(rng.pick(&[12, 720, 17_280, 518_400])),
            Type::U32 if has(name, &["decimal"]) => ScVal::U32(7),
            Type::U32 => ScVal::U32(rng.below(6) as u32),
            Type::I32 => ScVal::I32(rng.below(6) as i32 - 1),
            Type::U64 => ScVal::U64(self.time_or_count(rng, name)),
            Type::I64 => ScVal::I64(self.time_or_count(rng, name) as i64),
            Type::Timepoint => ScVal::Timepoint(TimePoint(START + rng.below(3_000_000))),
            Type::Duration => ScVal::Duration(Duration(rng.pick(&[0, 60, 86_400]))),
            Type::U128 | Type::U256 | Type::I128 | Type::I256 => {
                let negative = matches!(t, Type::I128 | Type::I256) && rng.chance(3);
                number(t, if negative { -1 } else { amount(rng) }).expect("fits")
            }
            Type::Bytes => bytes(&vec![rng.below(3) as u8; rng.pick(&[0, 4, 32])]),
            Type::BytesN(b) => bytes(&vec![1 + rng.below(3) as u8; b.n as usize]),
            Type::String => ScVal::String(ScString(text(rng.pick(&["", "a", "Some text"]))?)),
            Type::Symbol if self.symbols.is_empty() || rng.chance(20) => symbol(rng.pick(&["a", "b"]))?,
            Type::Symbol => symbol(&self.symbols[rng.below(self.symbols.len() as u64) as usize])?,
            Type::Address | Type::MuxedAddress => ScVal::Address(self.address(rng, name)),
            Type::Option(_) if rng.chance(30) => ScVal::Void,
            Type::Option(o) => self.any(rng, &o.value_type, name)?,
            Type::Vec(v) => {
                let items = (0..rng.below(4)).map(|_| self.any(rng, &v.element_type, name));
                list(items.collect::<Result<_, _>>()?)?
            }
            Type::Map(m) => {
                let one = |rng: &mut Rng| {
                    Ok::<_, String>((self.any(rng, &m.key_type, name)?, self.any(rng, &m.value_type, name)?))
                };
                map((0..rng.below(3)).map(|_| one(rng)).collect::<Result<_, _>>()?)?
            }
            Type::Tuple(t) => {
                list(t.value_types.iter().map(|t| self.any(rng, t, name)).collect::<Result<_, _>>()?)?
            }
            Type::Udt(u) => self.own_type(rng, &u.name.to_utf8_string_lossy(), name)?,
            other => return Err(format!("{} can not be made up", other.name())),
        })
    }

    fn own_type(&self, rng: &mut Rng, type_name: &str, name: &str) -> Result<ScVal, String> {
        match self.types.get(type_name) {
            Some(ScSpecEntry::UdtStructV0(s)) => {
                let field = |rng: &mut Rng, f: &soroban_sdk::xdr::ScSpecUdtStructFieldV0| {
                    let field = f.name.to_utf8_string_lossy();
                    // `tokens: Vec<Request { address, .. }>` is still about tokens.
                    let hint = if names_a_token(&field) { field.clone() } else { format!("{name} {field}") };
                    Ok::<_, String>((field, self.any(rng, &f.type_, &hint)?))
                };
                let fields: Vec<_> = s.fields.iter().map(|f| field(rng, f)).collect::<Result<_, _>>()?;
                // A struct without field names is a list.
                if fields.iter().all(|(n, _)| n.parse::<u32>().is_ok()) {
                    return list(fields.into_iter().map(|(_, v)| v).collect());
                }
                map(fields.into_iter().map(|(n, v)| Ok((symbol(&n)?, v))).collect::<Result<_, String>>()?)
            }
            Some(ScSpecEntry::UdtUnionV0(u)) if !u.cases.is_empty() => {
                let (case, types) = match &u.cases[rng.below(u.cases.len() as u64) as usize] {
                    Case::VoidV0(c) => (c.name.to_utf8_string_lossy(), vec![]),
                    Case::TupleV0(c) => (c.name.to_utf8_string_lossy(), c.type_.to_vec()),
                };
                let mut items = vec![symbol(&case)?];
                for t in &types {
                    items.push(self.any(rng, t, name)?);
                }
                list(items)
            }
            Some(ScSpecEntry::UdtEnumV0(e)) if !e.cases.is_empty() => {
                Ok(ScVal::U32(e.cases[rng.below(e.cases.len() as u64) as usize].value))
            }
            Some(ScSpecEntry::UdtErrorEnumV0(e)) if !e.cases.is_empty() => {
                let code = e.cases[rng.below(e.cases.len() as u64) as usize].value;
                Ok(ScVal::Error(ScError::Contract(code)))
            }
            _ => Err(format!("type {type_name} can not be made up")),
        }
    }

    /// For a start: the name of an address does not always say that it has to be
    /// a token, and a contract without its token refuses everything.
    pub fn any_or_token(&self, rng: &mut Rng, t: &Type, name: &str) -> Result<ScVal, String> {
        if matches!(t, Type::Address) && !self.tokens.is_empty() && rng.chance(25) {
            return Ok(ScVal::Address(self.tokens[rng.below(self.tokens.len() as u64) as usize].clone()));
        }
        self.any(rng, t, name)
    }

    fn address(&self, rng: &mut Rng, name: &str) -> ScAddress {
        let pick = |rng: &mut Rng, from: &[ScAddress]| from[rng.below(from.len() as u64) as usize].clone();
        if names_a_token(name) && !self.tokens.is_empty() && rng.chance(90) {
            return pick(rng, &self.tokens);
        }
        match &self.contract {
            Some(contract) if rng.chance(4) => contract.clone(),
            _ if !self.favourites.is_empty() && rng.chance(60) => pick(rng, &self.favourites),
            _ => pick(rng, &self.accounts),
        }
    }

    fn time_or_count(&self, rng: &mut Rng, name: &str) -> u64 {
        if has(name, &DURATIONS) {
            rng.pick(&[60, 3_600, 86_400, 2_592_000])
        } else if has(name, &["time", "deadline", "expir", "until", "start", "end", "maturity"]) {
            START + rng.pick(&[0, 60, 86_400, 2_600_000])
        } else {
            rng.pick(&[0, 1, 2, 3, 10, 86_400])
        }
    }

    /// Values to read a function with: every account, and a few of the rest.
    pub fn samples(&self, t: &Type, name: &str) -> Result<Vec<ScVal>, String> {
        if matches!(t, Type::Address | Type::MuxedAddress) {
            let from = if names_a_token(name) && !self.tokens.is_empty() { &self.tokens } else { &self.accounts };
            return Ok(from.iter().cloned().map(ScVal::Address).collect());
        }
        if matches!(t, Type::U32) && !has(name, &["ledger"]) {
            return Ok((0..6).map(ScVal::U32).collect());
        }
        let mut out = vec![];
        for seed in 0..12 {
            let value = self.any(&mut Rng::new(seed), t, name)?;
            if !out.contains(&value) && out.len() < 4 {
                out.push(value);
            }
        }
        Ok(out)
    }

    /// An argument written by the user as JSON. Accounts and tokens go by name.
    pub fn read_json(&self, t: &Type, json: &serde_json::Value, names: &Names) -> Result<ScVal, String> {
        let wrong = || format!("{json} is not a {}", crate::contract::type_name(t));
        let as_text = || json.as_str().ok_or_else(wrong);
        let whole = || match json {
            serde_json::Value::String(s) => s.parse::<i128>().map_err(|_| wrong()),
            other => other.to_string().parse().map_err(|_| wrong()),
        };
        Ok(match t {
            Type::Bool => ScVal::Bool(json.as_bool().ok_or_else(wrong)?),
            Type::U32 | Type::I32 | Type::U64 | Type::I64 | Type::U128 | Type::I128 | Type::U256 | Type::I256 => {
                number(t, whole()?).ok_or_else(wrong)?
            }
            Type::Address | Type::MuxedAddress => {
                let name = as_text()?;
                let known = names.iter().find(|(_, n)| n == name).map(|(a, _)| a.clone());
                let address = known.or_else(|| name.parse().ok());
                ScVal::Address(address.ok_or_else(|| {
                    let names: Vec<_> = names.iter().map(|n| n.1.as_str()).collect();
                    format!("{name:?} is not an address; use one of {}", names.join(", "))
                })?)
            }
            Type::String => ScVal::String(ScString(text(as_text()?)?)),
            Type::Symbol => symbol(as_text()?)?,
            Type::Bytes => bytes(&hex::decode(as_text()?).map_err(|_| wrong())?),
            Type::BytesN(b) => {
                let data = hex::decode(as_text()?).map_err(|_| wrong())?;
                if data.len() != b.n as usize {
                    return Err(wrong());
                }
                bytes(&data)
            }
            Type::Option(_) if json.is_null() => ScVal::Void,
            Type::Option(o) => self.read_json(&o.value_type, json, names)?,
            Type::Vec(v) => {
                let items = json.as_array().ok_or_else(wrong)?.iter();
                list(items.map(|i| self.read_json(&v.element_type, i, names)).collect::<Result<_, _>>()?)?
            }
            Type::Udt(u) => match self.types.get(&u.name.to_utf8_string_lossy()) {
                Some(ScSpecEntry::UdtStructV0(s)) => {
                    let mut fields = vec![];
                    for f in s.fields.iter() {
                        let name = f.name.to_utf8_string_lossy();
                        let value = json.get(&name).ok_or_else(|| format!("{json} has no {name}"))?;
                        fields.push((symbol(&name)?, self.read_json(&f.type_, value, names)?));
                    }
                    map(fields)?
                }
                Some(ScSpecEntry::UdtEnumV0(_)) => number(&Type::U32, whole()?).ok_or_else(wrong)?,
                // `"Gold"`, or `{"Limited": [5]}` for a case with values.
                Some(ScSpecEntry::UdtUnionV0(u)) => {
                    let empty = vec![];
                    let (wanted, values) = match json {
                        serde_json::Value::String(name) => (name, &empty),
                        serde_json::Value::Object(o) if o.len() == 1 => {
                            let (name, values) = o.iter().next().expect("one");
                            (name, values.as_array().ok_or_else(wrong)?)
                        }
                        _ => return Err(wrong()),
                    };
                    let case = u.cases.iter().map(|c| match c {
                        Case::VoidV0(c) => (c.name.to_utf8_string_lossy(), vec![]),
                        Case::TupleV0(c) => (c.name.to_utf8_string_lossy(), c.type_.to_vec()),
                    });
                    let (name, types) = case.clone().find(|c| c.0 == *wanted).ok_or_else(|| {
                        format!("{json} is not one of {}", case.map(|c| c.0).collect::<Vec<_>>().join(", "))
                    })?;
                    if types.len() != values.len() {
                        return Err(format!("{name} needs {} values, as in {{\"{name}\": [..]}}", types.len()));
                    }
                    let mut items = vec![symbol(&name)?];
                    for (t, value) in types.iter().zip(values) {
                        items.push(self.read_json(t, value, names)?);
                    }
                    list(items)?
                }
                _ => return Err(format!("a {} can not be given as JSON yet", crate::contract::type_name(t))),
            },
            other => return Err(format!("a {} can not be given as JSON yet", crate::contract::type_name(other))),
        })
    }
}

/// Mostly small and round, sometimes extreme.
fn amount(rng: &mut Rng) -> i128 {
    match rng.below(100) {
        0..=3 => 0,
        4..=9 => 1,
        10..=39 => rng.below(20) as i128,
        40..=69 => 100 * (1 + rng.below(20) as i128),
        70..=91 => 10_000_000 * (1 + rng.below(50) as i128),
        _ => 1 << rng.below(100),
    }
}

pub fn number(t: &Type, n: i128) -> Option<ScVal> {
    let (hi, lo) = ((n >> 64) as i64, n as u64);
    let sign = if n < 0 { u64::MAX } else { 0 };
    Some(match t {
        Type::U32 => ScVal::U32(n.try_into().ok()?),
        Type::I32 => ScVal::I32(n.try_into().ok()?),
        Type::U64 => ScVal::U64(n.try_into().ok()?),
        Type::I64 => ScVal::I64(n.try_into().ok()?),
        Type::I128 => ScVal::I128(Int128Parts { hi, lo }),
        Type::I256 => {
            ScVal::I256(Int256Parts { hi_hi: sign as i64, hi_lo: sign, lo_hi: hi as u64, lo_lo: lo })
        }
        Type::U128 if n >= 0 => ScVal::U128(UInt128Parts { hi: hi as u64, lo }),
        Type::U256 if n >= 0 => ScVal::U256(UInt256Parts { hi_hi: 0, hi_lo: 0, lo_hi: hi as u64, lo_lo: lo }),
        _ => return None,
    })
}

fn text<const N: u32>(s: &str) -> Result<soroban_sdk::xdr::StringM<N>, String> {
    s.try_into().map_err(|_| format!("{s:?} is too long"))
}

fn symbol(s: &str) -> Result<ScVal, String> {
    Ok(ScVal::Symbol(ScSymbol(text(s)?)))
}

fn bytes(b: &[u8]) -> ScVal {
    ScVal::Bytes(ScBytes(b.to_vec().try_into().expect("short")))
}

fn list(items: Vec<ScVal>) -> Result<ScVal, String> {
    Ok(ScVal::Vec(Some(ScVec(items.try_into().map_err(|_| "list too long")?))))
}

fn map(mut entries: Vec<(ScVal, ScVal)>) -> Result<ScVal, String> {
    entries.sort();
    entries.dedup_by(|a, b| a.0 == b.0);
    let entries: Vec<_> = entries.into_iter().map(|(key, val)| ScMapEntry { key, val }).collect();
    Ok(ScVal::Map(Some(ScMap(entries.try_into().map_err(|_| "map too long")?))))
}

pub type Names = Vec<(ScAddress, String)>;

pub fn show(value: &ScVal, names: &Names) -> String {
    let all = |items: &[ScVal]| items.iter().map(|i| show(i, names)).collect::<Vec<_>>().join(", ");
    match value {
        ScVal::Address(a) => match names.iter().find(|(known, _)| known == a) {
            Some((_, name)) => name.clone(),
            None => a.to_string(),
        },
        ScVal::Void => "none".into(),
        ScVal::Bool(b) => b.to_string(),
        ScVal::U32(n) => n.to_string(),
        ScVal::I32(n) => n.to_string(),
        ScVal::U64(n) | ScVal::Timepoint(TimePoint(n)) | ScVal::Duration(Duration(n)) => n.to_string(),
        ScVal::I64(n) => n.to_string(),
        ScVal::U128(n) => (((n.hi as u128) << 64) | n.lo as u128).to_string(),
        ScVal::I128(n) => (((n.hi as i128) << 64) | n.lo as i128).to_string(),
        ScVal::U256(n) if n.hi_hi == 0 && n.hi_lo == 0 => {
            (((n.lo_hi as u128) << 64) | n.lo_lo as u128).to_string()
        }
        ScVal::Bytes(b) => format!("0x{}", hex::encode(b.as_slice())),
        ScVal::String(s) => format!("{:?}", s.to_utf8_string_lossy()),
        ScVal::Symbol(s) => s.to_utf8_string_lossy(),
        ScVal::Vec(Some(items)) => format!("[{}]", all(items)),
        ScVal::Map(Some(entries)) => {
            let entry = |e: &ScMapEntry| format!("{}: {}", show(&e.key, names), show(&e.val, names));
            format!("{{{}}}", entries.iter().map(entry).collect::<Vec<_>>().join(", "))
        }
        other => format!("{other:?}"),
    }
}

/// The type of a value, which clients also depend on. Without it an amount that
/// turns from i128 into u128 looks the same.
pub fn shape(value: &ScVal) -> String {
    let all = |items: &[ScVal]| {
        let mut shapes: Vec<_> = items.iter().map(shape).collect();
        shapes.dedup();
        shapes.join(", ")
    };
    match value {
        ScVal::Vec(Some(items)) => format!("[{}]", all(items)),
        ScVal::Map(Some(entries)) => {
            let entry = |e: &ScMapEntry| match &e.key {
                ScVal::Symbol(s) => format!("{}: {}", s.to_utf8_string_lossy(), shape(&e.val)),
                key => format!("{}: {}", shape(key), shape(&e.val)),
            };
            let mut entries: Vec<_> = entries.iter().map(entry).collect();
            entries.dedup();
            format!("{{{}}}", entries.join(", "))
        }
        other => other.name().to_lowercase(),
    }
}

/// Every number inside `value` that can be a time or a length of time.
pub fn times(value: &ScVal, out: &mut Vec<u64>) {
    match value {
        ScVal::U64(n) | ScVal::Timepoint(TimePoint(n)) | ScVal::Duration(Duration(n)) => out.push(*n),
        // A ledger number, or a number of ledgers.
        ScVal::U32(n) if *n > FIRST_LEDGER => out.push(START + LEDGER_SECONDS * (*n - FIRST_LEDGER) as u64),
        ScVal::U32(n) if *n >= 12 => out.push(LEDGER_SECONDS * *n as u64),
        ScVal::Vec(Some(items)) => items.iter().for_each(|i| times(i, out)),
        ScVal::Map(Some(entries)) => entries.iter().for_each(|e| times(&e.val, out)),
        _ => {}
    }
}

/// Every whole number inside `value`.
pub fn numbers(value: &ScVal, out: &mut Vec<i128>) {
    match value {
        ScVal::U32(n) => out.push(*n as i128),
        ScVal::I32(n) => out.push(*n as i128),
        ScVal::U64(n) => out.push(*n as i128),
        ScVal::I64(n) => out.push(*n as i128),
        ScVal::I128(n) => out.push(((n.hi as i128) << 64) | n.lo as i128),
        ScVal::U128(n) if n.hi >> 63 == 0 => out.push(((n.hi as i128) << 64) | n.lo as i128),
        ScVal::Vec(Some(items)) => items.iter().for_each(|i| numbers(i, out)),
        ScVal::Map(Some(entries)) => entries.iter().for_each(|e| numbers(&e.val, out)),
        _ => {}
    }
}

/// Every symbol inside `value`.
pub fn symbols(value: &ScVal, out: &mut Vec<String>) {
    match value {
        ScVal::Symbol(s) => {
            let s = s.to_utf8_string_lossy();
            if !out.contains(&s) {
                out.push(s);
            }
        }
        ScVal::Vec(Some(items)) => items.iter().for_each(|i| symbols(i, out)),
        ScVal::Map(Some(entries)) => entries.iter().for_each(|e| symbols(&e.val, out)),
        _ => {}
    }
}
