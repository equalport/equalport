//! What a compiled contract says about itself: its functions, types and errors.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use soroban_sdk::xdr::{Limited, Limits, ReadXdr, ScSpecEntry, ScSpecTypeDef as Type, ScSpecUdtUnionCaseV0 as Case};

pub struct Contract {
    pub label: String,
    pub wasm: Vec<u8>,
    pub functions: Vec<Function>,
    pub types: BTreeMap<String, ScSpecEntry>,
    /// Names of the contract's own error numbers. Two enums can share a number.
    pub errors: BTreeMap<u32, Vec<String>>,
}

#[derive(Clone, PartialEq)]
pub struct Function {
    pub name: String,
    pub inputs: Vec<(String, Type)>,
    pub outputs: Vec<Type>,
}

impl Function {
    /// The same for callers: they do not see the names of the inputs.
    pub fn same_interface(&self, other: &Self) -> bool {
        self.inputs.iter().map(|i| &i.1).eq(other.inputs.iter().map(|i| &i.1))
            && self.outputs == other.outputs
    }

    pub fn signature(&self) -> String {
        let inputs: Vec<_> = self.inputs.iter().map(|(n, t)| format!("{n}: {}", type_name(t))).collect();
        let output = self.outputs.first().map_or(String::new(), |t| format!(" -> {}", type_name(t)));
        format!("{}({}){output}", self.name, inputs.join(", "))
    }
}

impl Contract {
    pub fn read(label: &str, wasm: Vec<u8>) -> Result<Self, String> {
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
