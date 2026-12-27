//! The value of an HCL expression as far as the files show it: `local.x` and `var.x` are replaced by what the same
//! folder says, and what stays open keeps its text, together with the values it is made of, so that a change of
//! those values changes the text.

use std::cell::Cell;
use std::collections::BTreeMap;

use hcl::expr::{Expression, Traversal, TraversalOperator};
use hcl::template::{Element, Template};
use serde_json::Value;

/// `local.a` that names `local.b` and so on: how many steps are followed.
const MAX_REFERENCES: usize = 8;

/// What is left of the work that one tree may take. Values that name each other can grow without end; when the budget
/// is used up the answer is not complete.
pub(super) struct Budget(Cell<usize>);

impl Budget {
    pub fn new(size: usize) -> Budget {
        Budget(Cell::new(size))
    }

    /// False when there is not enough left (and then nothing is left).
    pub fn spend(&self, n: usize) -> bool {
        let left = self.0.get().checked_sub(n);
        self.0.set(left.unwrap_or(0));
        left.is_some()
    }

    /// Gives up: the answer is not complete.
    pub fn exhaust(&self) {
        self.0.set(0);
    }

    /// Pays for parsing `text` as HCL. The parser compares each key of an object with all the others, and each item of
    /// an object has a `=` or a `:`.
    pub fn spend_parse(&self, text: &str) -> bool {
        let signs = text.bytes().filter(|b| matches!(b, b'=' | b':')).count();
        self.spend(text.len() * 4 + signs * signs / 8)
    }

    pub fn is_spent(&self) -> bool {
        self.0.get() == 0
    }
}

/// The locals and the defaults of the variables of one folder, by `local.<name>` and `var.<name>`.
pub(super) type Names = BTreeMap<String, Expression>;

/// Reads the expressions of one block.
#[derive(Clone)]
pub(super) struct Reader<'a> {
    pub names: &'a Names,
    pub budget: &'a Budget,
    /// The `for_each` of the block and of the blocks around it: what `each.value` and the like stand for.
    pub each: Vec<&'a Expression>,
}

impl Reader<'_> {
    pub fn value(&self, e: &Expression) -> Value {
        self.at(e, 0)
    }

    fn at(&self, e: &Expression, depth: usize) -> Value {
        // a node takes more work than a byte of text
        if !self.budget.spend(8) {
            return Value::Null;
        }
        match e {
            Expression::Null => Value::Null,
            Expression::Bool(b) => Value::Bool(*b),
            Expression::Number(n) => Value::String(n.to_string()),
            Expression::String(s) => self.text(s.clone()),
            Expression::Array(a) => self.join(a, depth),
            Expression::Object(o) => o
                .iter()
                .map(|(k, v)| (k.to_string(), self.at(v, depth)))
                .collect(),
            Expression::Parenthesis(inner) => self.at(inner, depth),
            Expression::TemplateExpr(t) => {
                if !self.budget.spend_parse(&t.to_string()) {
                    return Value::Null;
                }
                let parsed = Template::from_expr(t).ok();
                parsed
                    .and_then(|t| self.template(&t, depth))
                    .unwrap_or_else(|| self.open(e, depth))
            }
            Expression::FuncCall(f) if f.name.namespace.is_empty() => {
                match (f.name.name.as_str(), &f.args[..]) {
                    ("concat", args) => self.join(args, depth),
                    (
                        "jsonencode" | "toset" | "tolist" | "sensitive" | "nonsensitive"
                        | "flatten" | "distinct" | "compact" | "sort",
                        [one],
                    ) => self.at(one, depth),
                    _ => self.open(e, depth),
                }
            }
            Expression::Traversal(t) => self
                .reference(t, depth)
                .unwrap_or_else(|| self.open(e, depth)),
            // Variable, FuncCall, Conditional, Operation, ForExpr (and what a later version of the crate adds)
            _ => self.open(e, depth),
        }
    }

    fn text(&self, s: String) -> Value {
        self.budget.spend(s.len());
        Value::String(s)
    }

    /// One flat list: a list inside the list is joined in.
    fn join(&self, items: &[Expression], depth: usize) -> Value {
        let mut out = Vec::new();
        for x in items {
            match self.at(x, depth) {
                Value::Array(inner) => out.extend(inner),
                v => out.push(v),
            }
        }
        Value::Array(out)
    }

    /// None when the template holds a directive (`%{ if … }`).
    fn template(&self, t: &Template, depth: usize) -> Option<Value> {
        if let [Element::Interpolation(only)] = t.elements() {
            return Some(self.at(&only.expr, depth));
        }
        let mut out = String::new();
        for part in t.elements() {
            match part {
                Element::Literal(s) => out.push_str(s),
                Element::Interpolation(i) => out.push_str(&plain(&self.at(&i.expr, depth))),
                Element::Directive(_) => return None,
            }
        }
        Some(self.text(out))
    }

    /// The value of `local.x`, `var.x` and `local.x.key`.
    fn reference(&self, t: &Traversal, depth: usize) -> Option<Value> {
        let (Expression::Variable(root), [TraversalOperator::GetAttr(name), rest @ ..]) =
            (&t.expr, &t.operators[..])
        else {
            return None;
        };
        let mut value = self.named(&format!("{}.{name}", root.as_str()), depth)?;
        for step in rest {
            let key = match step {
                TraversalOperator::GetAttr(k) => k.as_str(),
                TraversalOperator::Index(Expression::String(k)) => k,
                _ => return None,
            };
            value = value.get_mut(key)?.take();
        }
        Some(value)
    }

    /// The value of a local or a variable (None when the folder does not say it). Past [`MAX_REFERENCES`] the budget
    /// counts as used up, so that the caller reports it.
    fn named(&self, name: &str, depth: usize) -> Option<Value> {
        let source = self.names.get(name)?;
        if depth >= MAX_REFERENCES {
            self.budget.exhaust();
            return Some(Value::Null);
        }
        Some(self.at(source, depth + 1))
    }

    /// The text of an expression that stays open, with the values of the locals, variables and `for_each` it names.
    fn open(&self, e: &Expression, depth: usize) -> Value {
        let text = e.to_string();
        let mut out = text.clone();
        let mut words: Vec<&str> = text
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'))
            .collect();
        words.sort_unstable();
        words.dedup();
        for word in &words {
            let mut parts = word.split('.');
            let (Some(root), Some(name)) = (parts.next(), parts.next()) else {
                continue;
            };
            let name = format!("{root}.{name}");
            if let Some(value) = self.named(&name, depth) {
                out.push_str(&format!(" where {name} = {}", plain(&value)));
            }
        }
        let looped = |w: &&str| {
            let mut parts = w.split('.').skip(1);
            parts.any(|p| p == "value" || p == "key")
        };
        if words.iter().any(looped) {
            for (i, source) in self.each.iter().enumerate() {
                // a `for_each` can only name the ones around it
                let around = Reader {
                    each: self.each[..i].to_vec(),
                    ..self.clone()
                };
                let value = plain(&around.at(source, depth));
                out.push_str(&format!(" for each {value}"));
            }
        }
        self.text(out)
    }
}

/// A value as text: text without quotes, the rest as JSON.
pub(super) fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// The values of a list, or the one value (none for null).
pub(super) fn list(v: Option<&Value>) -> Vec<String> {
    match v {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(plain).collect(),
        Some(v) => vec![plain(v)],
    }
}
