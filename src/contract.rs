//! What a compiled contract says about itself: its functions, types and errors.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use soroban_sdk::xdr::{
    Limited, Limits, ReadXdr, ScEnvMetaEntry, ScSpecEntry, ScSpecTypeDef as Type, ScSpecUdtUnionCaseV0 as Case,
};

/// The newest protocol of the network in this program. See Cargo.toml.
const PROTOCOL: u32 = 30;


pub struct Contract {
    pub label: String,
    pub wasm: Vec<u8>,
    pub functions: Vec<Function>,
    pub types: BTreeMap<String, ScSpecEntry>,
    /// Names of the contract's own error numbers. Two enums can share a number.
    pub errors: BTreeMap<u32, Vec<String>>,
}

#[derive(Clone)]
pub struct Function {
    pub name: String,
    pub inputs: Vec<(String, Type)>,
    pub outputs: Vec<Type>,
}

impl Function {
    pub fn signature(&self) -> String {
        let inputs: Vec<_> = self.inputs.iter().map(|(n, t)| format!("{n}: {}", type_name(t))).collect();
        let output = self.outputs.first().map_or(String::new(), |t| format!(" -> {}", type_name(t)));
        format!("{}({}){output}", self.name, inputs.join(", "))
    }
}

impl Contract {
    pub fn read(label: &str, wasm: Vec<u8>) -> Result<Self, String> {
        // Another protocol can bring functions of the host that are not here.
        let meta = custom_section(&wasm, "contractenvmetav0").unwrap_or_default();
        let mut meta = Limited::new(meta.as_slice(), Limits { depth: 200, len: 1 << 10 });
        if let Ok(ScEnvMetaEntry::ScEnvMetaKindInterfaceVersion(v)) = ScEnvMetaEntry::read_xdr(&mut meta) {
            if v.protocol > PROTOCOL {
                return Err(format!(
                    "{label}: built for protocol {} of the network, and this version of equalport knows {PROTOCOL} \
                     and older. See if there is a newer one: https://github.com/equalport/equalport/releases",
                    v.protocol
                ));
            }
        }
        let spec = custom_section(&wasm, "contractspecv0")
            .ok_or_else(|| format!("{label}: not a Soroban contract, or its interface was stripped"))?;
        let mut contract = Self {
            label: label.into(),
            wasm: vec![],
            functions: vec![],
            types: BTreeMap::new(),
            errors: BTreeMap::new(),
        };
        let mut input = Limited::new(spec.as_slice(), Limits { depth: 200, len: 16 << 20 });
        for entry in ScSpecEntry::read_xdr_iter(&mut input) {
            let entry = entry.map_err(|e| format!("{label}: the interface can not be read: {e}"))?;
            let name = match &entry {
                ScSpecEntry::FunctionV0(f) => {
                    let inputs = f.inputs.iter().map(|i| (i.name.to_utf8_string_lossy(), i.type_.clone()));
                    contract.functions.push(Function {
                        name: f.name.to_utf8_string_lossy(),
                        inputs: inputs.collect(),
                        outputs: f.outputs.to_vec(),
                    });
                    continue;
                }
                ScSpecEntry::UdtErrorEnumV0(e) => {
                    for case in e.cases.iter() {
                        let names = contract.errors.entry(case.value).or_default();
                        let name = case.name.to_utf8_string_lossy();
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                    e.name.to_utf8_string_lossy()
                }
                ScSpecEntry::UdtStructV0(t) => t.name.to_utf8_string_lossy(),
                ScSpecEntry::UdtUnionV0(t) => t.name.to_utf8_string_lossy(),
                ScSpecEntry::UdtEnumV0(t) => t.name.to_utf8_string_lossy(),
                // An event can have the name of a type. The prefix keeps them apart.
                ScSpecEntry::EventV0(t) => format!("event_{}", t.name.to_utf8_string_lossy()),
            };
            contract.types.insert(name, entry);
        }
        contract.check_names()?;
        contract.functions.sort_by(|a, b| a.name.cmp(&b.name));
        contract.wasm = wasm;
        Ok(contract)
    }

    /// The names end up on a screen and in pull requests, and a hostile file can
    /// put anything there.
    fn check_names(&self) -> Result<(), String> {
        let mut names: Vec<String> = self.errors.values().flatten().chain(self.types.keys()).cloned().collect();
        for f in &self.functions {
            names.push(f.name.clone());
            names.extend(f.inputs.iter().map(|i| i.0.clone()));
        }
        for t in self.types.values() {
            names.extend(members(t).into_iter().map(|m| m.0));
        }
        let plain = |n: &&String| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        match names.iter().find(|n| !plain(n)) {
            Some(bad) => Err(format!("{}: {bad:?} is not a name a contract can have", self.label)),
            None => Ok(()),
        }
    }

    pub fn function(&self, name: &str) -> Option<&Function> {
        self.functions.iter().find(|f| f.name == name)
    }

    /// Whether callers can use this function of the contract in the same way in
    /// the other version. They do not see the names of the inputs and types.
    pub fn same_interface(&self, f: &Function, other: &Self) -> bool {
        let same = |a: &Type, b: &Type| self.same_type(a, other, b);
        let output = |f: &Function| f.outputs.first().map_or(Type::Void, returned);
        other.function(&f.name).is_some_and(|o| {
            f.inputs.len() == o.inputs.len()
                && f.inputs.iter().zip(&o.inputs).all(|(a, b)| same(&a.1, &b.1))
                && same(&output(f), &output(o))
        })
    }

    fn same_type(&self, a: &Type, other: &Self, b: &Type) -> bool {
        let same = |a: &Type, b: &Type| self.same_type(a, other, b);
        match (a, b) {
            (Type::Option(a), Type::Option(b)) => same(&a.value_type, &b.value_type),
            (Type::Vec(a), Type::Vec(b)) => same(&a.element_type, &b.element_type),
            (Type::Map(a), Type::Map(b)) => same(&a.key_type, &b.key_type) && same(&a.value_type, &b.value_type),
            (Type::Tuple(a), Type::Tuple(b)) => {
                a.value_types.len() == b.value_types.len()
                    && a.value_types.iter().zip(b.value_types.iter()).all(|(a, b)| same(a, b))
            }
            (Type::Udt(x), Type::Udt(y)) => {
                // What is in a type is compared while running, so one name is enough.
                x == y || {
                    let find = |c: &Self, t: &Type| c.types.get(&type_name(t)).map(|t| (t.discriminant(), members(t)));
                    find(self, a).is_some_and(|t| Some(t) == find(other, b))
                }
            }
            _ => a == b,
        }
    }

    /// Whether it can call other contracts: it imports `call` or `try_call` of
    /// the host, named `_` and `0` in module `d`.
    pub fn calls_others(&self) -> bool {
        self.wasm.windows(5).any(|w| w == b"\x01d\x01_\0" || w == b"\x01d\x010\0")
    }

    pub fn sha256(&self) -> String {
        hex::encode(Sha256::digest(&self.wasm))
    }

    /// `error #104 (InsufficientBalance)`, or the text itself when it is not an
    /// error number.
    pub fn explain(&self, reason: &str) -> String {
        let number = reason.strip_prefix("error #").and_then(|n| n.parse().ok());
        match number.and_then(|n: u32| self.errors.get(&n)) {
            Some(names) => format!("{reason} ({})", names.join(" or ")),
            None if number.is_some() => format!("{reason} (not from this contract, so from one it calls)"),
            None => reason.into(),
        }
    }
}

/// What a caller gets back. An error is a number, whatever its type is called, and
/// the empty value is written in two ways, depending on the version of the SDK.
fn returned(t: &Type) -> Type {
    match t {
        Type::Result(r) => returned(&r.ok_type),
        Type::Tuple(t) if t.value_types.is_empty() => Type::Void,
        t => t.clone(),
    }
}

/// The fields or cases of a type of the contract, with what they hold.
pub fn members(t: &ScSpecEntry) -> Vec<(String, String)> {
    let types = |t: &[Type]| t.iter().map(type_name).collect::<Vec<_>>().join(", ");
    match t {
        ScSpecEntry::UdtStructV0(s) => {
            s.fields.iter().map(|f| (f.name.to_utf8_string_lossy(), type_name(&f.type_))).collect()
        }
        ScSpecEntry::UdtUnionV0(u) => {
            let case = |c: &Case| match c {
                Case::VoidV0(c) => (c.name.to_utf8_string_lossy(), String::new()),
                Case::TupleV0(c) => (c.name.to_utf8_string_lossy(), types(&c.type_)),
            };
            u.cases.iter().map(case).collect()
        }
        ScSpecEntry::UdtEnumV0(e) => {
            e.cases.iter().map(|c| (c.name.to_utf8_string_lossy(), c.value.to_string())).collect()
        }
        ScSpecEntry::UdtErrorEnumV0(e) => {
            e.cases.iter().map(|c| (c.name.to_utf8_string_lossy(), c.value.to_string())).collect()
        }
        ScSpecEntry::EventV0(e) => {
            e.params.iter().map(|p| (p.name.to_utf8_string_lossy(), type_name(&p.type_))).collect()
        }
        _ => vec![],
    }
}

pub fn type_name(t: &Type) -> String {
    match t {
        Type::Option(o) => format!("Option<{}>", type_name(&o.value_type)),
        Type::Result(r) => format!("Result<{}>", type_name(&r.ok_type)),
        Type::Vec(v) => format!("Vec<{}>", type_name(&v.element_type)),
        Type::Map(m) => format!("Map<{}, {}>", type_name(&m.key_type), type_name(&m.value_type)),
        Type::Tuple(t) => {
            format!("({})", t.value_types.iter().map(type_name).collect::<Vec<_>>().join(", "))
        }
        Type::BytesN(b) => format!("BytesN<{}>", b.n),
        Type::Udt(u) => u.name.to_utf8_string_lossy(),
        Type::U32 | Type::I32 | Type::U64 | Type::I64 | Type::U128 | Type::I128 | Type::U256
        | Type::I256 | Type::Bool => t.name().to_lowercase(),
        other => other.name().into(),
    }
}

/// Contents of a named custom section; several with one name follow each other.
fn custom_section(wasm: &[u8], wanted: &str) -> Option<Vec<u8>> {
    if !wasm.starts_with(b"\0asm") {
        return None;
    }
    let mut found: Option<Vec<u8>> = None;
    let mut at = 8;
    while at < wasm.len() {
        let id = wasm[at];
        at += 1;
        let size = leb128(wasm, &mut at)?;
        let end = at.checked_add(size)?;
        let mut body = at;
        if id == 0 {
            let length = leb128(wasm, &mut body)?;
            let start = body.checked_add(length)?;
            if wasm.get(body..start)? == wanted.as_bytes() {
                found.get_or_insert_default().extend(wasm.get(start..end)?);
            }
        }
        at = end;
    }
    found
}

fn leb128(bytes: &[u8], at: &mut usize) -> Option<usize> {
    let mut value = 0;
    for shift in (0..35).step_by(7) {
        let byte = *bytes.get(*at)? as usize;
        *at += 1;
        value |= (byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}
