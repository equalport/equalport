//! Runs random histories on two sides and compares them after every step. A
//! history that differs is reduced to a short one before it is reported.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::ops::Range;

use crate::rng::Rng;

/// Result of one operation, as text that can be compared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok(Vec<String>),
    Rejected(String),
}

impl Outcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Ok(_) => "ok",
            Self::Rejected(reason) => reason,
        }
    }
}

/// Every value that can be read, such as `balance(alice)`.
pub type State = BTreeMap<String, String>;

pub trait Side<Op> {
    fn apply(&mut self, op: &Op) -> Outcome;
    fn state(&mut self) -> State;
}

pub trait Spec: Sync {
    type Op: Clone + Debug + Send;

    fn side(&self, new: bool) -> impl Side<Self::Op>;
    fn sequence(&self, rng: &mut Rng, length: usize) -> Vec<Self::Op>;
    fn kind<'a>(&self, op: &'a Self::Op) -> &'a str;

    /// What differs between two accepted operations.
    fn accepted_difference(&self, old: &[String], new: &[String]) -> String;

    fn news(&self, signature: &str) -> News;

    /// Whether this refusal only comes from the made-up network. All it says is
    /// that the operation, or the read without one, needs another contract.
    fn made_up(&self, op: Option<&Self::Op>, reason: &str) -> bool;

    /// Stands in for an operation that only matters because it takes time.
    fn idle(&self) -> Self::Op;
}

/// Whether a difference was seen before.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum News {
    New,
    /// Reported already. What follows from it is no news, so the history ends.
    Reported,
    /// Meant, or changed by the upgrade itself. The history goes on without the
    /// values that differ.
    Expected,
}

/// Counts histories that ended at a known difference, in [`Coverage`].
pub const ENDED: &str = "(ended)";

/// Counts differences with a refusal that says nothing, see [`Spec::made_up`].
pub const LEFT_OUT: &str = "(left out)";

/// What a difference says when only one version needs a contract that is not there.
pub const NEEDS: &str = "now needs another contract";
pub const NO_LONGER_NEEDS: &str = "no longer needs another contract";

/// How the value of a read that was refused starts.
pub const REFUSED: &str = "refused: ";

/// How often each kind of operation ended in each outcome on the old side.
pub type Coverage = BTreeMap<(String, String), u64>;

#[derive(Clone, Debug)]
pub struct Mismatch<Op> {
    pub seed: u64,
    pub ops: Vec<Op>,
    /// The same text for differences that look alike, whatever the amounts.
    pub signature: String,
}

/// Runs one history and returns the index and signature of the first difference
/// that is not known.
fn compare<S: Spec>(spec: &S, ops: &[S::Op], coverage: &mut Coverage) -> Option<(usize, String)> {
    let (mut old, mut new) = (spec.side(false), spec.side(true));
    let mut ignored: Vec<String> = vec![];
    for (i, op) in ops.iter().enumerate() {
        let kind = spec.kind(op);
        let (a, b) = (old.apply(op), new.apply(op));
        *coverage.entry((kind.to_string(), a.label().to_string())).or_default() += 1;
        let made_up = [&a, &b].map(|o| matches!(o, Outcome::Rejected(why) if spec.made_up(Some(op), why)));
        if a != b && made_up != [false, false] {
            *coverage.entry((LEFT_OUT.into(), kind.to_string())).or_default() += 1;
        }
        if a != b && (a.is_ok() || b.is_ok() || made_up == [false, false]) {
            let signature = match (&a, &b) {
                (Outcome::Ok(_), _) if made_up[1] => format!("{kind}: {NEEDS}"),
                (_, Outcome::Ok(_)) if made_up[0] => format!("{kind}: {NO_LONGER_NEEDS}"),
                (Outcome::Ok(x), Outcome::Ok(y)) => {
                    format!("{kind}: different {}", spec.accepted_difference(x, y))
                }
                _ => format!("{kind}: old {}, new {}", a.label(), b.label()),
            };
            match spec.news(&signature) {
                News::New => return Some((i, signature)),
                // Only one side did it, so from here they differ anyway.
                _ if a.is_ok() != b.is_ok() => return ended(coverage, signature),
                News::Reported => return ended(coverage, signature),
                News::Expected => {}
            }
        }
        let (a, b) = (old.state(), new.state());
        let unknown = |value: &String| value.strip_prefix(REFUSED).is_some_and(|why| spec.made_up(None, why));
        let mut changed = vec![];
        for (name, [x, y]) in differences(&a, &b) {
            if x.is_some_and(unknown) || y.is_some_and(unknown) {
                *coverage.entry((LEFT_OUT.into(), name.clone())).or_default() += 1;
            }
            let signature = match (x, y) {
                (Some(x), Some(y)) if unknown(y) && !x.starts_with(REFUSED) => format!("{name}: {NEEDS}"),
                (Some(x), Some(y)) if unknown(x) && !y.starts_with(REFUSED) => format!("{name}: {NO_LONGER_NEEDS}"),
                (x, y) if x.is_some_and(unknown) || y.is_some_and(unknown) => continue,
                _ => {
                    if !changed.contains(&name) {
                        changed.push(name);
                    }
                    continue;
                }
            };
            if let News::New = spec.news(&signature) {
                return Some((i, signature));
            }
        }
        changed.retain(|name| !ignored.contains(name));
        if !changed.is_empty() {
            let signature = format!("{kind}: different {}", changed.join(", "));
            match spec.news(&signature) {
                News::New => return Some((i, signature)),
                News::Reported => return ended(coverage, signature),
                News::Expected => ignored.extend(changed),
            }
        }
    }
    None
}

fn ended(coverage: &mut Coverage, signature: String) -> Option<(usize, String)> {
    *coverage.entry((ENDED.into(), signature)).or_default() += 1;
    None
}

/// The reads that differ, by name, with both values. `balance(alice)` and
/// `balance(bob)` have the same name.
fn differences<'a>(a: &'a State, b: &'a State) -> Vec<(String, [Option<&'a String>; 2])> {
    let keys = a.keys().chain(b.keys().filter(|k| !a.contains_key(*k)));
    let rows = keys.map(|key| (function_of(key).to_string(), [a.get(key), b.get(key)]));
    rows.filter(|(_, [x, y])| x != y).collect()
}

/// `balance` in `balance(alice)`.
pub fn function_of(read: &str) -> &str {
    read.split('(').next().unwrap_or(read)
}

/// Tries every seed, and keeps one short history for every kind of difference.
pub fn survey<S: Spec>(
    spec: &S,
    seeds: Range<u64>,
    length: usize,
    threads: usize,
) -> (Coverage, Vec<Mismatch<S::Op>>) {
    let work = |thread: usize| {
        let (mut coverage, mut found) = (Coverage::new(), vec![]);
        for seed in seeds.clone().skip(thread).step_by(threads) {
            let mut ops = spec.sequence(&mut Rng::new(seed), length);
            if let Some((at, signature)) = compare(spec, &ops, &mut coverage) {
                ops.truncate(at + 1);
                found.push(Mismatch { seed, ops, signature });
            }
        }
        (coverage, found)
    };
    let results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads).map(|t| scope.spawn(move || work(t))).collect();
        handles.into_iter().map(|h| h.join().expect("worker panicked")).collect()
    });

    let (mut total, mut all) = (Coverage::new(), vec![]);
    for (coverage, found) in results {
        for (key, n) in coverage {
            *total.entry(key).or_default() += n;
        }
        all.extend(found);
    }
    // The shortest history of each kind takes the least work to reduce.
    all.sort_by_key(|m| (m.ops.len(), m.seed));
    let mut kinds: BTreeMap<String, Mismatch<S::Op>> = BTreeMap::new();
    for m in all {
        kinds.entry(m.signature.clone()).or_insert(m);
    }
    let mut out: Vec<_> = kinds.into_values().collect();
    out.iter_mut().for_each(|m| shrink(spec, m));
    (total, out)
}

/// Removes ever smaller chunks for as long as the history keeps failing in the
/// same way. What can not go because it takes time becomes a wait.
fn shrink<S: Spec>(spec: &S, m: &mut Mismatch<S::Op>) {
    let fails = |ops: &[S::Op]| {
        compare(spec, ops, &mut Coverage::new()).is_some_and(|(_, signature)| signature == m.signature)
    };
    let mut ops = m.ops.clone();
    let mut chunk = ops.len().div_ceil(2);
    loop {
        let (mut removed, mut start) = (false, 0);
        while start < ops.len() {
            let mut candidate = ops.clone();
            candidate.drain(start..(start + chunk).min(ops.len()));
            if fails(&candidate) {
                ops = candidate;
                removed = true;
            } else {
                start += chunk;
            }
        }
        if chunk > 1 {
            chunk = chunk.div_ceil(2);
        } else if !removed {
            break;
        }
    }
    for i in 0..ops.len() {
        let op = std::mem::replace(&mut ops[i], spec.idle());
        if !fails(&ops) {
            ops[i] = op;
        }
    }
    m.ops = ops;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two counters. The new one skips sevens, and refuses amounts over 90.
    struct Counters {
        known: &'static str,
    }
    struct Counter(u64, bool);

    impl Side<u64> for Counter {
        fn apply(&mut self, op: &u64) -> Outcome {
            if self.1 && *op > 90 {
                return Outcome::Rejected("limit".into());
            }
            if !self.1 || *op != 7 {
                self.0 += op;
            }
            Outcome::Ok(vec![])
        }
        fn state(&mut self) -> State {
            [("total()".to_string(), self.0.to_string())].into()
        }
    }

    impl Spec for Counters {
        type Op = u64;
        fn side(&self, new: bool) -> impl Side<u64> {
            Counter(0, new)
        }
        fn sequence(&self, rng: &mut Rng, length: usize) -> Vec<u64> {
            (0..length).map(|_| 1 + rng.below(100)).collect()
        }
        fn kind<'a>(&self, _: &'a u64) -> &'a str {
            "add"
        }
        fn accepted_difference(&self, _: &[String], _: &[String]) -> String {
            "events".into()
        }
        fn news(&self, signature: &str) -> News {
            if signature == self.known { News::Reported } else { News::New }
        }
        fn made_up(&self, _: Option<&u64>, _: &str) -> bool {
            false
        }
        fn idle(&self) -> u64 {
            0
        }
    }

    fn found(known: &'static str, threads: usize) -> Vec<(String, Vec<u64>)> {
        let found = survey(&Counters { known }, 0..200, 20, threads).1;
        found.into_iter().map(|m| (m.signature, m.ops)).collect()
    }

    #[test]
    fn every_kind_of_difference_gets_one_short_history() {
        let found = found("", 3);
        assert_eq!(found[0], ("add: different total".into(), vec![7]));
        assert_eq!(found[1].0, "add: old ok, new limit");
        assert_eq!(found[1].1.len(), 1);
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn a_known_difference_hides_nothing_else() {
        assert_eq!(found("add: old ok, new limit", 3), [("add: different total".into(), vec![7])]);
    }

    #[test]
    fn the_same_seeds_give_the_same_result() {
        assert_eq!(found("", 1), found("", 4));
    }
}
