//! What the cloud files of a repository give, hold back, keep and lock. Every `*.tf` file and policy file of the tree is
//! read before and after, so moving a block to another file changes nothing.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use hcl::expr::{Expression, TraversalOperator};
use hcl::structure::{Block, Body};
use serde_json::Value;

use super::cost::costs;
use super::hcl_value::{Budget, Names, Reader, list, plain};
use super::policy::{Ban, Grant, Principal, Statement};
use super::tree::Files;
use super::{Hit, Kind, MAX_FILE};

/// The work that reading one tree, and comparing the two, may take (nodes and bytes).
const MAX_WORK: usize = 32 << 20;

/// How many `moved` blocks in a row are followed.
const MAX_MOVES: usize = 64;

/// The arguments that attach a named policy.
const ATTACHES: [&str; 4] = [
    "policy_arn",
    "policy_arns",
    "managed_policy_arn",
    "managed_policy_arns",
];

pub(super) fn applies(path: &str) -> bool {
    path.ends_with(".tf") || is_policy_file(path)
}

fn is_policy_file(path: &str) -> bool {
    path.ends_with(".json") && path.to_ascii_lowercase().contains("polic")
}

/// How often something is there, and one file that holds it.
struct Seen {
    count: usize,
    path: String,
}

struct Tally<K>(BTreeMap<K, Seen>);

impl<K> Default for Tally<K> {
    fn default() -> Tally<K> {
        Tally(BTreeMap::new())
    }
}

impl<K: Ord> Tally<K> {
    fn add(&mut self, key: K, path: &str) {
        let seen = self.0.entry(key).or_insert_with(|| Seen {
            count: 0,
            path: path.to_string(),
        });
        seen.count += 1;
    }

    /// Puts what was counted under another key here, on top of what is there.
    fn merge(&mut self, key: K, more: Seen) {
        match self.0.entry(key) {
            Entry::Occupied(mut e) => e.get_mut().count += more.count,
            Entry::Vacant(e) => {
                e.insert(more);
            }
        }
    }

    fn count(&self, key: &K) -> usize {
        self.0.get(key).map_or(0, |s| s.count)
    }

    /// A file that holds it (empty when it is not there).
    fn path(&self, key: &K) -> &str {
        self.0.get(key).map_or("", |s| &s.path)
    }

    /// What is there more often than in `other`, with a file that holds it.
    fn more_than<'a>(&'a self, other: &'a Tally<K>) -> impl Iterator<Item = (&'a K, &'a str)> {
        let more = move |(k, s): &(&K, &Seen)| s.count > other.count(k);
        self.0.iter().filter(more).map(|(k, s)| (k, &s.path[..]))
    }
}

/// A setting that decides whether a resource can go away.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Flag {
    /// It can be destroyed with the data in it.
    ForceDestroy,
    /// The tool refuses to destroy it.
    PreventDestroy,
    /// What is written under it cannot be deleted before a date.
    Lock,
}

/// How long a lock holds: the days, and the text it is written as. A time that the files do not show has the most days.
type Period = (u64, String);

/// One tree. A resource is named by its address (`aws_s3_bucket.logs`, `module.network`).
#[derive(Default)]
struct Side {
    unreadable: Vec<String>,
    grants: Tally<Grant>,
    bans: Tally<Ban>,
    resources: Tally<String>,
    flags: Tally<(Flag, String)>,
    /// How long the locks of a resource hold.
    periods: BTreeMap<String, Vec<Period>>,
    /// The named policies that each resource attaches, with the file.
    attached: Vec<(String, Grant, String)>,
    /// `removed` blocks that leave the real resource as it is.
    released: Tally<String>,
    /// `moved` blocks: from, to.
    moved: BTreeMap<String, String>,
    /// `import` blocks: the resource is there already, it only comes under management.
    imported: Tally<String>,
}

pub(super) fn hits(old: &Files, new: &Files) -> Vec<Hit> {
    let budgets = [Budget::new(MAX_WORK), Budget::new(MAX_WORK)];
    let mut a = Side::read(old, &budgets[0]);
    let mut b = Side::read(new, &budgets[1]);
    a.follow_moves(&b);
    // a resource that this change only takes under management; a finished import excuses nothing
    let imports: BTreeSet<String> = b
        .resources
        .more_than(&a.resources)
        .filter(|(r, _)| a.resources.count(r) == 0 && a.imported.count(r) == 0)
        .filter(|(r, _)| b.imported.count(r) >= b.resources.count(r))
        .map(|(r, _)| r.clone())
        .collect();
    a.grant_attached(&BTreeSet::new());
    b.grant_attached(&imports);
    let unreadable: BTreeSet<&String> = a.unreadable.iter().chain(&b.unreadable).collect();
    let mut out: Vec<Hit> = unreadable
        .into_iter()
        // a file that was there before, just as it is, is not part of the change
        .filter(|p| old.get(*p) != new.get(*p))
        .map(|p| Hit::cannot_read(p))
        .collect();
    let compare = Budget::new(MAX_WORK);
    more_rights(&a, &b, &compare, &mut out);
    for (r, path) in a.resources.more_than(&b.resources) {
        let lost = a.resources.count(r) - b.resources.count(r);
        if b.released.count(r) < a.released.count(r) + lost {
            let why = format!("{r} goes away");
            out.push(Hit::new(Kind::DataLoss, path, &why));
        }
    }
    for ((flag, r), path) in b.flags.more_than(&a.flags) {
        let (kind, why) = match flag {
            Flag::ForceDestroy => (Kind::DataLoss, "can now be destroyed with its data"),
            Flag::Lock => (
                Kind::Lock,
                "gets a lock that nobody can lift before its date",
            ),
            Flag::PreventDestroy => continue,
        };
        out.push(Hit::new(kind, path, &format!("{r} {why}")));
    }
    for (r, periods) in &b.periods {
        let before = a.periods.get(r).map_or(&[][..], |p| p);
        // a lock that was not there before is a hit already
        if periods.iter().zip(before).any(|(p, old)| longer(p, old)) {
            let why = format!("{r} is locked for longer");
            out.push(Hit::new(Kind::Lock, b.resources.path(r), &why));
        }
    }
    for ((flag, r), path) in a.flags.more_than(&b.flags) {
        if *flag == Flag::PreventDestroy && b.resources.count(r) > 0 {
            let why = format!("{r} can now be destroyed (prevent_destroy is gone)");
            out.push(Hit::new(Kind::DataLoss, path, &why));
        }
    }
    for (r, path) in b.resources.more_than(&a.resources) {
        let kind = r.split('.').next().unwrap_or_default();
        if kind != "module" && !imports.contains(r) && costs(kind) {
            let why = format!("{r} can cost money while nobody uses it");
            out.push(Hit::new(Kind::Cost, path, &why));
        }
    }
    if budgets.iter().chain([&compare]).any(Budget::is_spent) {
        out.push(Hit::cannot_read("*.tf"));
    }
    out
}

/// The rights that `b` has and `a` had not, and the bans that are gone. What a wider right already gave, or a wider ban
/// still holds back, is no change. It stops when the budget is used up; the caller reports that.
fn more_rights(a: &Side, b: &Side, budget: &Budget, out: &mut Vec<Hit>) {
    for (g, path) in b.grants.more_than(&a.grants) {
        if budget.is_spent() {
            return;
        }
        let still = |x: &Grant| b.grants.count(x) >= a.grants.count(x);
        let had = a
            .grants
            .0
            .keys()
            .any(|x| x != g && x.covers(g, budget) && still(x));
        let narrowed = g
            .without_condition()
            .is_some_and(|x| a.grants.count(&x) > b.grants.count(&x));
        if !had && !narrowed {
            out.push(Hit::new(Kind::Permission, path, &g.to_string()));
        }
    }
    let all_but = b.grants.0.keys().any(Grant::is_all_but);
    for (x, path) in a.bans.more_than(&b.bans) {
        if budget.is_spent() {
            return;
        }
        let held = b.bans.0.keys().any(|y| y != x && y.covers(x, budget));
        // an exception goes away with the rule it belongs to
        let moot = matches!(x, Ban::LeftOut(_)) && !all_but;
        if !held && !moot {
            out.push(Hit::new(Kind::Permission, path, &x.to_string()));
        }
    }
}

impl Side {
    fn read(files: &Files, budget: &Budget) -> Side {
        let mut side = Side::default();
        let mut bodies: Vec<(&str, Body)> = Vec::new();
        for (path, text) in files {
            if text.len() > MAX_FILE {
                side.unreadable.push(path.clone());
            } else if is_policy_file(path) {
                match serde_json::from_str::<Value>(text) {
                    Ok(doc) => side.documents(&doc, path, budget),
                    Err(_) => side.unreadable.push(path.clone()),
                }
            } else {
                match budget.spend_parse(text).then(|| hcl::parse(text)) {
                    Some(Ok(body)) => bodies.push((path, body)),
                    Some(Err(_)) | None => side.unreadable.push(path.clone()),
                }
            }
        }
        let mut names: BTreeMap<&str, Names> = BTreeMap::new();
        for (path, body) in &bodies {
            let own = names.entry(folder(path)).or_default();
            for block in body.blocks() {
                match (block.identifier(), block.labels()) {
                    ("locals", _) => own.extend(
                        block
                            .body()
                            .attributes()
                            .map(|x| (format!("local.{}", x.key()), x.expr().clone())),
                    ),
                    ("variable", [name, ..]) => {
                        let default = attribute(block.body(), "default");
                        // no value is known for a variable whose default is null
                        if let Some(d) = default.filter(|d| **d != Expression::Null) {
                            own.insert(format!("var.{}", name.as_str()), d.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
        for (path, body) in &bodies {
            let reader = Reader {
                names: &names[folder(path)],
                budget,
                each: Vec::new(),
            };
            for block in body.blocks() {
                side.top(block, path, &reader);
            }
        }
        for periods in side.periods.values_mut() {
            periods.sort_unstable_by(|x, y| y.cmp(x));
        }
        side
    }

    /// Counts the attached policies as rights, but not those of the resources in `except`.
    fn grant_attached(&mut self, except: &BTreeSet<String>) {
        for (r, grant, path) in std::mem::take(&mut self.attached) {
            if !except.contains(&r) {
                self.grants.add(grant, &path);
            }
        }
    }

    /// A block at the top of a file.
    fn top<'a>(&mut self, block: &'a Block, path: &str, reader: &Reader<'a>) {
        let body = block.body();
        let resource = match (block.identifier(), block.labels()) {
            ("resource", [kind, name]) => Some(format!("{}.{}", kind.as_str(), name.as_str())),
            ("module", [name]) => Some(format!("module.{}", name.as_str())),
            ("moved", _) => {
                let end = |k| address(attribute(body, k)?);
                if let (Some(from), Some(to)) = (end("from"), end("to")) {
                    self.moved.insert(from, to);
                }
                None
            }
            ("import", _) => {
                if let Some(to) = attribute(body, "to").and_then(address) {
                    self.imported.add(to, path);
                }
                None
            }
            ("removed", _) => {
                let keeps = body.blocks().any(|b| {
                    b.identifier() == "lifecycle"
                        && attribute(b.body(), "destroy") == Some(&Expression::Bool(false))
                });
                if let Some(from) = attribute(body, "from").and_then(address).filter(|_| keeps) {
                    self.released.add(from, path);
                }
                None
            }
            _ => None,
        };
        if let Some(r) = &resource {
            self.resources.add(r.clone(), path);
        }
        self.block(block, path, reader, resource.as_deref(), true);
    }

    /// The rights and flags in a block and in the blocks inside it. `resource` is the address of the resource or module
    /// around it.
    fn block<'a>(
        &mut self,
        block: &'a Block,
        path: &str,
        reader: &Reader<'a>,
        resource: Option<&str>,
        is_top: bool,
    ) {
        let body = block.body();
        let mut reader = reader.clone();
        reader.each.extend(attribute(body, "for_each"));
        let has = |k| attribute(body, k).is_some();
        let looks_up_policy = is_top
            && block.identifier() == "data"
            && matches!(block.labels(), [kind, ..] if kind.as_str() == "aws_iam_policy");
        if block.identifier() == "statement"
            || (block.identifier() == "content" && (has("actions") || has("not_actions")))
        {
            self.statement(statement(body, &reader), path, reader.budget);
        }
        let mut locked = false;
        let mut period: Period = (0, String::new());
        for a in body.attributes() {
            let value = reader.value(a.expr());
            self.documents(&value, path, reader.budget);
            if a.key() == "permissions_boundary" && value != Value::Null {
                self.bans.add(Ban::Boundary(plain(&value)), path);
            }
            // whoever attaches it only names the data block, so the policy counts here
            if looks_up_policy && ["name", "arn"].contains(&a.key()) {
                let grant = Grant::Attached(policy_name(&plain(&value)).to_string());
                self.grants.add(grant, path);
            }
            let Some(r) = resource else { continue };
            // the address is copied
            reader.budget.spend(r.len());
            if let Some(flag) = flag(r, a.key(), &value) {
                self.flags.add((flag, r.to_string()), path);
                locked |= flag == Flag::Lock;
            }
            if let Some(days_each) = days_each(a.key()) {
                let text = plain(&value);
                let days = text.parse::<u64>().ok();
                let days = days.map_or(u64::MAX, |n| n.saturating_mul(days_each));
                period.0 = period.0.saturating_add(days);
                period.1.push_str(&format!("{} {text} ", a.key()));
            }
            if is_top && ATTACHES.contains(&a.key()) {
                for p in list(Some(&value)) {
                    if !reader.budget.spend(r.len() + path.len()) {
                        break;
                    }
                    let grant = Grant::Attached(policy_name(&p).to_string());
                    self.attached.push((r.to_string(), grant, path.to_string()));
                }
            }
        }
        if let Some(r) = resource.filter(|_| locked) {
            self.periods.entry(r.to_string()).or_default().push(period);
        }
        for inner in body.blocks() {
            self.block(inner, path, &reader, resource, false);
        }
    }

    /// The policy documents in a value, as objects or as JSON text.
    fn documents(&mut self, value: &Value, path: &str, budget: &Budget) {
        match value {
            Value::Object(o) if o.contains_key("Statement") => self.document(value, path, budget),
            Value::Object(o) => o.values().for_each(|v| self.documents(v, path, budget)),
            Value::Array(a) => a.iter().for_each(|v| self.documents(v, path, budget)),
            Value::String(s) if s.contains("\"Statement\"") || s.contains("Statement =") => {
                match serde_json::from_str::<Value>(s) {
                    Ok(doc @ Value::Object(_)) => self.document(&doc, path, budget),
                    _ => self.grants.add(Grant::Unread(s.clone()), path),
                }
            }
            Value::String(_) | Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    fn document(&mut self, doc: &Value, path: &str, budget: &Budget) {
        for s in Statement::of_document(doc).unwrap_or_default() {
            match s {
                Ok(s) => self.statement(s, path, budget),
                Err(text) => self.grants.add(Grant::Unread(text), path),
            }
        }
    }

    fn statement(&mut self, s: Statement, path: &str, budget: &Budget) {
        let (grants, bans) = s.rights(budget);
        grants.into_iter().for_each(|g| self.grants.add(g, path));
        bans.into_iter().for_each(|b| self.bans.add(b, path));
    }

    /// Whether the resource is there, or the module that it is in.
    fn has(&self, address: &str) -> bool {
        self.resources.0.contains_key(address) || in_module(&self.resources, address)
    }

    /// Names the resources of this tree as the `moved` blocks of `new` do, so that a move is no change.
    fn follow_moves(&mut self, new: &Side) {
        let end = |from: &str| {
            let mut at = from;
            // a chain of moves; the limit stops a circle
            for _ in 0..MAX_MOVES {
                let Some(next) = new.moved.get(at) else { break };
                at = next;
            }
            (at != from && new.has(at)).then(|| at.to_string())
        };
        let resources = std::mem::take(&mut self.resources);
        let out_of_modules: Vec<String> = new
            .moved
            .iter()
            // a move that was done before took nothing out in this change
            .filter(|(from, to)| self.moved.get(*from) != Some(*to))
            .filter(|(from, _)| in_module(&resources, from))
            .filter_map(|(from, _)| end(from))
            .collect();
        for (r, seen) in resources.0 {
            self.resources.merge(end(&r).unwrap_or(r), seen);
        }
        for ((flag, r), seen) in std::mem::take(&mut self.flags).0 {
            let key = (flag, end(&r).unwrap_or(r));
            self.flags.merge(key, seen);
        }
        for (r, periods) in std::mem::take(&mut self.periods) {
            let all = self.periods.entry(end(&r).unwrap_or(r)).or_default();
            all.extend(periods);
            all.sort_unstable_by(|x, y| y.cmp(x));
        }
        for r in out_of_modules {
            self.resources.add(r, "*.tf");
        }
        // what moved into a module is there, but the tree does not show it
        let inside: Vec<String> = self.resources.0.keys().cloned().collect();
        for r in inside {
            if !new.resources.0.contains_key(&r) && in_module(&new.resources, &r) {
                self.resources.0.remove(&r);
            }
        }
    }
}

/// Whether `address` is inside one of the modules in `resources`.
fn in_module(resources: &Tally<String>, address: &str) -> bool {
    let inside = address.strip_prefix("module.");
    let module = inside.and_then(|x| x.split_once('.'));
    module.is_some_and(|(m, _)| resources.0.contains_key(&format!("module.{m}")))
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn attribute<'a>(body: &'a Body, key: &str) -> Option<&'a Expression> {
    body.attributes().find(|a| a.key() == key).map(|a| a.expr())
}

/// The address in `aws_s3_bucket.logs[0]` without the index. None for anything else.
fn address(e: &Expression) -> Option<String> {
    let Expression::Traversal(t) = e else {
        return None;
    };
    let Expression::Variable(root) = &t.expr else {
        return None;
    };
    let mut out = root.as_str().to_string();
    for step in &t.operators {
        if let TraversalOperator::GetAttr(name) = step {
            out.push('.');
            out.push_str(name.as_str());
        }
    }
    Some(out)
}

/// A `statement` block of a policy document.
fn statement<'a>(body: &'a Body, reader: &Reader<'a>) -> Statement {
    let get = |b: &Body, key| attribute(b, key).map(|e| reader.value(e));
    let all = |key| list(get(body, key).as_ref());
    let mut principals = Vec::new();
    let mut left_out = Vec::new();
    let mut conditions = Vec::new();
    let mut part = |kind: &str, body: &Body, reader: &Reader| {
        let get = |key| attribute(body, key).map(|e| reader.value(e));
        let ids = list(get("identifiers").as_ref());
        match kind {
            "principals" => {
                let kind = get("type").as_ref().map(plain).unwrap_or_default();
                principals.extend(ids.into_iter().map(|i| Principal::new(&kind, i)));
            }
            "not_principals" => {
                let kind = get("type").as_ref().map(plain).unwrap_or_default();
                left_out.extend(ids.iter().map(|i| format!("{kind} {i}")));
            }
            "condition" => conditions.extend(
                body.attributes()
                    .map(|a| format!("{} {}", a.key(), plain(&reader.value(a.expr())))),
            ),
            _ => {}
        }
    };
    for b in body.blocks() {
        match (b.identifier(), b.labels()) {
            // `dynamic "principals"` makes such blocks from its `content`
            ("dynamic", [kind, ..]) => {
                let mut reader = reader.clone();
                reader.each.extend(attribute(b.body(), "for_each"));
                for content in b.body().blocks().filter(|c| c.identifier() == "content") {
                    part(kind.as_str(), content.body(), &reader);
                }
            }
            (kind, _) => part(kind, b.body(), reader),
        }
    }
    if !left_out.is_empty() {
        principals.push(Principal::AllBut(left_out));
    }
    let effect = get(body, "effect").as_ref().map(plain);
    Statement {
        effect: effect.unwrap_or_else(|| "Allow".to_string()),
        actions: all("actions"),
        not_actions: all("not_actions"),
        resources: all("resources"),
        not_resources: all("not_resources"),
        principals,
        condition: conditions.join(", "),
    }
}

/// The name in the ARN of a policy, without the account. Any other text stays whole: in an expression that the files do
/// not resolve, a part could hide a change of the rest.
fn policy_name(arn: &str) -> &str {
    let one = |c: char| c.is_ascii_alphanumeric() || ":/._+=,@-".contains(c);
    if arn.starts_with("arn:") && arn.chars().all(one) {
        arn.rsplit('/').next().unwrap_or(arn)
    } else {
        arn
    }
}

/// How many days one unit of an argument is that says how long a lock holds.
fn days_each(key: &str) -> Option<u64> {
    match key {
        "days" | "min_retention_days" => Some(1),
        "years" => Some(365),
        // a date is never a number, so every other date counts as longer
        "object_lock_retain_until_date" => Some(1),
        _ => None,
    }
}

/// Whether `new` holds longer than `old`. When one of them is not known, any other text counts.
fn longer(new: &Period, old: &Period) -> bool {
    let unknown = new.0 == u64::MAX || old.0 == u64::MAX;
    new.0 > old.0 || (unknown && new.1 != old.1)
}

/// The flag that an argument of the resource or module `address` sets.
fn flag(address: &str, key: &str, value: &Value) -> Option<Flag> {
    let text = plain(value);
    // a value that the files do not show counts as on
    let on = !matches!(text.as_str(), "false" | "null" | "Disabled");
    match key {
        "force_destroy" if on => Some(Flag::ForceDestroy),
        "prevent_destroy" if text == "true" => Some(Flag::PreventDestroy),
        "object_lock_enabled" | "complete_lock" | "changeable_for_days" if on => Some(Flag::Lock),
        "mode" | "object_lock_mode" if text == "COMPLIANCE" => Some(Flag::Lock),
        // the other mode of S3 can be lifted
        "mode" if address.starts_with("aws_s3_") && text != "GOVERNANCE" => Some(Flag::Lock),
        "object_lock_mode" if on && text != "GOVERNANCE" => Some(Flag::Lock),
        _ => None,
    }
}
