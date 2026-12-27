//! YAML as plain text values, with limits that keep a hostile file from using up the stack or the memory.

use std::collections::{HashMap, HashSet};

use yaml_rust2::Event;
use yaml_rust2::parser::Parser;
use yaml_rust2::scanner::TScalarStyle;

/// A value. Scalars stay as written: `on` is text, not a boolean.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Yaml {
    Null,
    Text(String),
    List(Vec<Yaml>),
    Map(Vec<(String, Yaml)>),
}

/// Lists and maps inside each other, also through aliases.
const MAX_DEPTH: usize = 64;
/// Nodes and bytes in all, with every alias counted at its full size.
const MAX_SIZE: usize = 4 << 20;

/// A list or map that is still open.
struct Open {
    anchor: usize,
    /// The key that waits for its value (only in a map).
    key: Option<String>,
    /// The keys so far (only in a map).
    keys: HashSet<String>,
    value: Yaml,
}

/// The one document of `text` (Null when it is empty). None when it is not YAML, holds more than one document, a key
/// twice, a key that is not text or a merge key (`<<`), or goes past the limits.
pub(super) fn parse(text: &str) -> Option<Yaml> {
    let mut parser = Parser::new_from_str(text);
    let mut anchors: HashMap<usize, Yaml> = HashMap::new();
    let mut open: Vec<Open> = Vec::new();
    let mut root: Option<Yaml> = None;
    let mut size = 0;
    loop {
        let (anchor, value) = match parser.next_token().ok()?.0 {
            Event::StreamEnd => return Some(root.unwrap_or(Yaml::Null)),
            Event::Nothing | Event::StreamStart | Event::DocumentStart | Event::DocumentEnd => {
                continue;
            }
            Event::SequenceStart(anchor, _) => {
                open.push(Open::new(anchor, Yaml::List(Vec::new())));
                continue;
            }
            Event::MappingStart(anchor, _) => {
                open.push(Open::new(anchor, Yaml::Map(Vec::new())));
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let done = open.pop()?;
                (done.anchor, done.value)
            }
            Event::Scalar(s, style, anchor, _) => {
                size += s.len() + 1;
                let null = style == TScalarStyle::Plain && matches!(s.as_str(), "" | "~" | "null");
                (anchor, if null { Yaml::Null } else { Yaml::Text(s) })
            }
            Event::Alias(id) => {
                // an alias inside its own anchor is not in the table yet
                let v = anchors.get(&id)?;
                let (nodes, depth) = v.measure();
                size += nodes;
                if open.len() + depth > MAX_DEPTH || size > MAX_SIZE {
                    return None;
                }
                (0, v.clone())
            }
        };
        if open.len() > MAX_DEPTH || size > MAX_SIZE {
            return None;
        }
        if anchor != 0 {
            size += value.measure().0;
            anchors.insert(anchor, value.clone());
        }
        match open.last_mut() {
            Some(o) => o.add(value)?,
            None if root.is_none() => root = Some(value),
            None => return None,
        }
    }
}

impl Open {
    fn new(anchor: usize, value: Yaml) -> Open {
        Open {
            anchor,
            key: None,
            keys: HashSet::new(),
            value,
        }
    }

    fn add(&mut self, v: Yaml) -> Option<()> {
        match (&mut self.value, self.key.take()) {
            (Yaml::Map(m), Some(k)) => m.push((k, v)),
            (Yaml::Map(_), None) => {
                let Yaml::Text(k) = v else { return None };
                if k == "<<" || !self.keys.insert(k.clone()) {
                    return None;
                }
                self.key = Some(k);
            }
            (Yaml::List(l), _) => l.push(v),
            (Yaml::Null | Yaml::Text(_), _) => return None,
        }
        Some(())
    }
}

impl Yaml {
    pub fn get(&self, key: &str) -> Option<&Yaml> {
        match self {
            Yaml::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            Yaml::Null | Yaml::Text(_) | Yaml::List(_) => None,
        }
    }

    /// Calls `f` with every text value (not the keys).
    pub fn each_text(&self, f: &mut impl FnMut(&str)) {
        match self {
            Yaml::Null => {}
            Yaml::Text(s) => f(s),
            Yaml::List(l) => l.iter().for_each(|v| v.each_text(f)),
            Yaml::Map(m) => m.iter().for_each(|(_, v)| v.each_text(f)),
        }
    }

    /// The size (nodes and bytes) and the depth.
    fn measure(&self) -> (usize, usize) {
        let add = |(size, depth): (usize, usize), (s, d): (usize, usize)| (size + s, depth.max(d));
        match self {
            Yaml::Null => (1, 0),
            Yaml::Text(s) => (1 + s.len(), 0),
            Yaml::List(l) => {
                let (s, d) = l.iter().map(Yaml::measure).fold((1, 0), add);
                (s, d + 1)
            }
            Yaml::Map(m) => {
                let each = m.iter().map(|(k, v)| {
                    let (s, d) = v.measure();
                    (s + k.len() + 1, d)
                });
                let (s, d) = each.fold((1, 0), add);
                (s, d + 1)
            }
        }
    }
}
