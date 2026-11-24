//! The waiting queue and the reservations of the VERIFY slots ([`crate::slot`]).
//!
//! - The queue is `locks/verify-queue/<number>` under the state root (one file per waiter or reservation; its content is
//!   one JSON line of [`Entry`]). The number is the next number in `locks/verify-queue.lock` and grows in the order of
//!   joining. Reading and writing the queue and taking a slot all happen in short sections that hold this lock (flock),
//!   so two waiters never both think they are first and nobody fights over a slot at the end of a reservation
//! - While it waits, a waiter holds the flock of its own file. When the process dies the OS frees it, and the next
//!   reader of the queue removes the file
//! - When a waiter returns (at its time limit and so on), its seat is kept for [`KEEP_MS`] (`BANTO_VERIFY_QUEUE_KEEP_MS`).
//!   A waiter with the same name that runs again waits from the same number. A waiter that died or was killed by a
//!   signal (also when `bnt slot` gets TERM, INT or HUP) keeps no seat
//! - Each read of the queue ([`advance`]) hands the free slots to the head of the queue. `bnt wait` waiters and kept
//!   seats turn into reservations ([`RESERVE_MS`], `BANTO_VERIFY_RESERVE_MS`): only the verify or slot of the reserved
//!   name may use them until they expire. A live `bnt slot` waiter gets no reservation; the slot is set aside and the
//!   waiter takes it on its next round
//! - Those who take a slot without queueing (just running `bnt verify`) only get the slots left after everyone in the
//!   queue got one

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::env::Env;
use crate::error::Res;
use crate::names;
use crate::slot::{self, Held};
use crate::timefmt;

/// The default length of a reservation handed to the head of the queue (ms; `BANTO_VERIFY_RESERVE_MS`).
pub const RESERVE_MS: u64 = 120_000;
/// The default time a returned waiter's seat is kept (ms; `BANTO_VERIFY_QUEUE_KEEP_MS`).
pub const KEEP_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// `bnt wait --verify`, `wait --integration` (take a reservation and return)
    Verify,
    /// `bnt slot --` (take a slot itself and run the command)
    Slot,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Verify => "verify",
            Kind::Slot => "slot",
        }
    }
}

/// The content of one queue file.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    /// the name (the same as the holder line of a slot: `<job>/<task> (verify)`, `<job>/<task> (slot)`, …)
    key: String,
    kind: Kind,
    pid: u32,
    since_ms: i64,
    #[serde(default)]
    keep_until: Option<i64>,
    #[serde(default)]
    reserved_until: Option<i64>,
}

/// The lengths of reservations and kept seats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    pub reserve_ms: i64,
    pub keep_ms: i64,
}

impl Default for Times {
    #[expect(clippy::cast_possible_wrap, reason = "stage 6c")]
    fn default() -> Self {
        Times {
            reserve_ms: RESERVE_MS as i64,
            keep_ms: KEEP_MS as i64,
        }
    }
}

impl Times {
    #[expect(clippy::cast_possible_wrap, reason = "stage 6c")]
    pub fn of(env: &Env) -> Times {
        let ms = |k: &str, d: u64| -> i64 {
            env.banto(k)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(d) as i64
        };
        Times {
            reserve_ms: ms(names::VERIFY_RESERVE_MS, RESERVE_MS),
            keep_ms: ms(names::VERIFY_QUEUE_KEEP_MS, KEEP_MS),
        }
    }
}

/// The name of a verify (`bnt verify`, `verify --integration`, `sync`); the same as the holder line of a slot.
pub fn verify_key(job: &str, task: &str) -> String {
    let who = if task == crate::workers::INTEGRATION {
        "integration"
    } else {
        task
    };
    format!("{job}/{who} (verify)")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// reserved (ms left)
    Reserved(i64),
    /// the waiter is alive and waiting
    Waiting,
    /// kept after the waiter returned (ms left)
    Kept(i64),
}

/// One entry of the queue (in the order of joining).
#[derive(Debug, Clone)]
pub struct View {
    pub ticket: u64,
    pub key: String,
    pub kind: Kind,
    pub pid: u32,
    pub since_ms: i64,
    pub state: State,
}

fn dir(root: &Path) -> PathBuf {
    root.join(names::LOCKS_DIR).join(names::VERIFY_QUEUE_DIR)
}

/// Holds the queue lock (freed when dropped; it waits, but every holder holds it only for a short section).
fn lock_queue(root: &Path) -> Res<File> {
    let p = root.join(names::LOCKS_DIR).join(names::VERIFY_QUEUE_LOCK);
    fs::create_dir_all(dir(root))?;
    let f = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(p)?;
    f.lock()?;
    Ok(f)
}

/// The next number (the content of the queue lock; call it while holding the lock).
fn next_ticket(m: &mut File) -> Res<u64> {
    use std::io::Seek as _;
    let mut s = String::new();
    m.seek(std::io::SeekFrom::Start(0))?;
    m.read_to_string(&mut s)?;
    let n = s.trim().parse::<u64>().unwrap_or(0) + 1;
    m.set_len(0)?;
    m.seek(std::io::SeekFrom::Start(0))?;
    m.write_all(format!("{n}\n").as_bytes())?;
    Ok(n)
}

/// Whether another open handle holds the flock (the waiter is alive).
fn held_by_someone(p: &Path) -> bool {
    let Ok(f) = File::options().read(true).write(true).open(p) else {
        return false;
    };
    matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock))
}

fn write_entry(p: &Path, e: &Entry) -> Res<()> {
    let mut f = File::options().write(true).open(p)?;
    // replace the content in place: a rename would leave the waiter's flock on another file
    f.set_len(0)?;
    f.write_all(format!("{}\n", serde_json::to_string(e)?).as_bytes())?;
    Ok(())
}

struct Item {
    ticket: u64,
    path: PathBuf,
    e: Entry,
    alive: bool,
}

/// Reads the queue in number order (an unreadable file is removed when no waiter holds it).
#[expect(clippy::unnecessary_wraps, reason = "stage 6c")]
fn read_items(root: &Path) -> Res<Vec<Item>> {
    let mut v = Vec::new();
    let Ok(rd) = fs::read_dir(dir(root)) else {
        return Ok(v);
    };
    for de in rd.flatten() {
        let name = de.file_name().to_string_lossy().to_string();
        let Ok(ticket) = name.parse::<u64>() else {
            continue;
        };
        let path = de.path();
        let alive = held_by_someone(&path);
        match fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Entry>(s.trim()).ok())
        {
            Some(e) => v.push(Item {
                ticket,
                path,
                e,
                alive,
            }),
            None if !alive => {
                let _ = fs::remove_file(&path);
            }
            None => {}
        }
    }
    v.sort_by_key(|i| i.ticket);
    Ok(v)
}

/// The state after reading and cleaning the queue and handing the free slots to its head.
struct Board {
    items: Vec<Item>,
    /// the slots left after everyone in the queue got one
    free_left: u32,
    /// slots set aside for live slot waiters (by name)
    earmarked: Vec<String>,
}

/// Moves the queue on (call it while holding the queue lock): removes dead waiters and expired reservations and kept
/// seats, and hands as many free slots as there are to the head.
#[expect(clippy::cast_possible_truncation, reason = "stage 6c")]
fn advance(root: &Path, slots: u32, t: &Times, now: i64) -> Res<Board> {
    let busy = slot::busy(root, slots)?.len() as u32;
    let mut items = Vec::new();
    for i in read_items(root)? {
        let gone = match i.e.reserved_until {
            Some(r) => r <= now,
            None => !i.alive && i.e.keep_until.is_none_or(|k| k <= now),
        };
        if gone {
            let _ = fs::remove_file(&i.path);
        } else {
            items.push(i);
        }
    }
    let reserved = items
        .iter()
        .filter(|i| i.e.reserved_until.is_some())
        .count() as u32;
    let mut free = slots.max(1).saturating_sub(busy + reserved);
    let mut earmarked = Vec::new();
    for i in items.iter_mut().filter(|i| i.e.reserved_until.is_none()) {
        if free == 0 {
            break;
        }
        if i.e.kind == Kind::Slot && i.alive {
            earmarked.push(i.e.key.clone());
        } else {
            i.e.reserved_until = Some(now + t.reserve_ms);
            i.e.keep_until = None;
            write_entry(&i.path, &i.e)?;
        }
        free -= 1;
    }
    Ok(Board {
        items,
        free_left: free,
        earmarked,
    })
}

/// Whether the name may use a slot now (it has a reservation, a slot set aside, or there are slots left after everyone in
/// the queue), and the queue file of that name, when there is one.
fn admits<'a>(b: &'a Board, key: &str) -> (bool, Option<&'a Item>) {
    let mine = b.items.iter().find(|i| i.e.key == key);
    let ok = match mine {
        Some(i) if i.e.reserved_until.is_some() => true,
        Some(_) => b.earmarked.iter().any(|k| k == key),
        None => b.free_left > 0,
    };
    (ok, mine)
}

/// Whether it may use a slot, without taking it (`bnt verify` and `sync` check this before they start the child).
pub fn may_take(root: &Path, slots: u32, t: &Times, key: &str) -> Res<bool> {
    let _m = lock_queue(root)?;
    let b = advance(root, slots, t, timefmt::now_ms())?;
    Ok(admits(&b, key).0)
}

/// Takes one slot in queue order without waiting. Taken through a reservation or a set-aside slot, it leaves the queue.
/// None when it cannot take one.
pub fn take(root: &Path, slots: u32, t: &Times, key: &str) -> Res<Option<Held>> {
    let _m = lock_queue(root)?;
    let b = advance(root, slots, t, timefmt::now_ms())?;
    let (ok, mine) = admits(&b, key);
    if !ok {
        return Ok(None);
    }
    let h = slot::try_take(root, slots, key)?;
    if h.is_some()
        && let Some(i) = mine
    {
        let _ = fs::remove_file(&i.path);
    }
    Ok(h)
}

/// Reads the queue (in the order of joining; dead waiters and expired entries are left out; writes nothing).
pub fn peek(root: &Path) -> Res<Vec<View>> {
    if !dir(root).exists() {
        return Ok(Vec::new());
    }
    let _m = lock_queue(root)?;
    let now = timefmt::now_ms();
    let mut v = Vec::new();
    for i in read_items(root)? {
        let state = match (i.e.reserved_until, i.alive, i.e.keep_until) {
            (Some(r), _, _) if r > now => State::Reserved(r - now),
            (Some(_), _, _) => continue,
            (None, true, _) => State::Waiting,
            (None, false, Some(k)) if k > now => State::Kept(k - now),
            _ => continue,
        };
        v.push(View {
            ticket: i.ticket,
            key: i.e.key,
            kind: i.e.kind,
            pid: i.e.pid,
            since_ms: i.e.since_ms,
            state,
        });
    }
    Ok(v)
}

/// The time left (ms) of the name's reservation; None when there is none.
pub fn reserved_left(root: &Path, key: &str) -> Res<Option<i64>> {
    Ok(peek(root)?.into_iter().find_map(|v| match v.state {
        State::Reserved(ms) if v.key == key => Some(ms),
        _ => None,
    }))
}

fn secs(ms: i64) -> i64 {
    (ms + 999) / 1000
}

/// The text of one queue entry (`reserved <name> (87 s left)`, `waiting <name>`, `kept <name> (50 s left)`).
pub fn view_text(v: &View) -> String {
    match v.state {
        State::Reserved(ms) => format!(
            "reserved {} ({} seconds left; only verify, sync or slot with this name can use it)",
            v.key,
            secs(ms)
        ),
        State::Waiting => format!("waiting {}", v.key),
        State::Kept(ms) => format!(
            "kept {} ({} seconds left; run again to wait from the same place)",
            v.key,
            secs(ms)
        ),
    }
}

/// A short summary added to the usage line (`, reserved <name> (87 s left), 2 waiting`); empty when the queue is empty.
pub fn summary(root: &Path) -> Res<String> {
    let v = peek(root)?;
    let mut s = String::new();
    for x in &v {
        if let State::Reserved(ms) = x.state {
            s.push_str(&format!(", reserved {} ({} seconds left)", x.key, secs(ms)));
        }
    }
    let waiting = v
        .iter()
        .filter(|x| !matches!(x.state, State::Reserved(_)))
        .count();
    if waiting > 0 {
        s.push_str(&format!(", waiting: {waiting}"));
    }
    Ok(s)
}

/// The queue lines of status (text), in the order of joining; empty when the queue is empty.
pub fn status_lines(root: &Path) -> Res<Vec<String>> {
    let v = peek(root)?;
    if v.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = vec![
        "VERIFY slot queue (in order; the first gets the slot; a verify not in the queue only gets a spare slot):"
            .to_string(),
    ];
    for (n, x) in v.iter().enumerate() {
        out.push(format!("  {}. {}", n + 1, view_text(x)));
    }
    Ok(out)
}

/// `verify_queue` of status --json, in the order of joining.
pub fn status_json(root: &Path) -> Res<serde_json::Value> {
    let v = peek(root)?;
    Ok(serde_json::Value::Array(
        v.iter()
            .map(|x| {
                let (state, left) = match x.state {
                    State::Reserved(ms) => ("reserved", Some(ms)),
                    State::Waiting => ("waiting", None),
                    State::Kept(ms) => ("kept", Some(ms)),
                };
                serde_json::json!({
                    "key": x.key, "kind": x.kind.word(), "state": state, "left_ms": left,
                    "pid": x.pid, "since_ms": x.since_ms,
                })
            })
            .collect(),
    ))
}

/// A seat in the queue (held by a waiter). When dropped, the seat is kept unless it became a reservation (remove it with
/// [`Seat::leave`]).
#[derive(Debug)]
pub struct Seat {
    root: PathBuf,
    slots: u32,
    times: Times,
    key: String,
    kind: Kind,
    /// my own file (None when another waiter with the same name is alive; then it only looks at that seat's reservation)
    own: Option<(PathBuf, File)>,
    done: bool,
}

impl Seat {
    /// Joins the queue: reuses a kept seat or reservation of the same name, or joins at the end.
    pub fn join(root: &Path, slots: u32, times: Times, key: &str, kind: Kind) -> Res<Seat> {
        let mut s = Seat {
            root: root.to_path_buf(),
            slots,
            times,
            key: key.to_string(),
            kind,
            own: None,
            done: false,
        };
        let mut m = lock_queue(root)?;
        let b = advance(root, slots, &times, timefmt::now_ms())?;
        s.sit(&mut m, &b)?;
        Ok(s)
    }

    /// Decides the seat while holding the queue lock.
    fn sit(&mut self, m: &mut File, b: &Board) -> Res<()> {
        if self.own.is_some() {
            return Ok(());
        }
        match b.items.iter().find(|i| i.e.key == self.key) {
            // another waiter with the same name is alive: only look at that seat's reservation
            Some(i) if i.alive => {}
            // reserved: look at the reservation without holding a lock (on return it stays reserved)
            Some(i) if i.e.reserved_until.is_some() => {}
            // kept: reuse it
            Some(i) => {
                let f = File::options().read(true).write(true).open(&i.path)?;
                f.lock()?;
                let mut e = i.e.clone();
                e.keep_until = None;
                e.pid = std::process::id();
                write_entry(&i.path, &e)?;
                self.own = Some((i.path.clone(), f));
            }
            None => {
                let n = next_ticket(m)?;
                let p = dir(&self.root).join(format!("{n:012}"));
                let f = File::options()
                    .create_new(true)
                    .read(true)
                    .write(true)
                    .open(&p)?;
                f.lock()?;
                let e = Entry {
                    key: self.key.clone(),
                    kind: self.kind,
                    pid: std::process::id(),
                    since_ms: timefmt::now_ms(),
                    keep_until: None,
                    reserved_until: None,
                };
                write_entry(&p, &e)?;
                self.own = Some((p, f));
            }
        }
        Ok(())
    }

    /// Moves the queue on and returns the time left (ms) of my reservation; None when not reserved. When the seat is gone it
    /// joins again.
    pub fn reserved(&mut self) -> Res<Option<i64>> {
        let mut m = lock_queue(&self.root)?;
        let now = timefmt::now_ms();
        let b = advance(&self.root, self.slots, &self.times, now)?;
        match b.items.iter().find(|i| i.e.key == self.key) {
            Some(i) => Ok(i.e.reserved_until.map(|r| r - now)),
            None => {
                self.own = None;
                self.sit(&mut m, &b)?;
                Ok(None)
            }
        }
    }

    /// Takes a slot when it is my turn (leaving the queue once taken).
    pub fn take(&mut self) -> Res<Option<Held>> {
        let h = take(&self.root, self.slots, &self.times, &self.key)?;
        if h.is_some() {
            self.done = true;
            self.own = None;
        } else {
            // when the seat is gone, join again
            let mut m = lock_queue(&self.root)?;
            let b = advance(&self.root, self.slots, &self.times, timefmt::now_ms())?;
            if !b.items.iter().any(|i| i.e.key == self.key) {
                self.own = None;
                self.sit(&mut m, &b)?;
            }
        }
        Ok(h)
    }

    /// Leaves the queue (no reason to wait any more; the seat is not kept).
    pub fn leave(mut self) {
        self.done = true;
        if let Some((p, _f)) = self.own.take()
            && let Ok(_m) = lock_queue(&self.root)
        {
            let _ = fs::remove_file(p);
        }
    }

    /// How long the seat is kept, in seconds (for the guidance text).
    pub fn keep_secs(&self) -> i64 {
        secs(self.times.keep_ms)
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let Some((p, f)) = self.own.take() else {
            return;
        };
        let Ok(_m) = lock_queue(&self.root) else {
            return;
        };
        let Some(mut e) = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<Entry>(s.trim()).ok())
        else {
            return;
        };
        if e.reserved_until.is_none() {
            e.keep_until = Some(timefmt::now_ms() + self.times.keep_ms);
            let _ = write_entry(&p, &e);
        }
        drop(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "bnt-slotq-{}-{}",
            std::process::id(),
            timefmt::now_ms()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    const T: Times = Times {
        reserve_ms: 60_000,
        keep_ms: 60_000,
    };

    /// With two jobs queued, the first in line gets the reservation; the later one and those not in the queue cannot take it.
    #[test]
    fn first_in_line_gets_the_reservation_across_jobs() {
        let root = tmp();
        let held = slot::try_take(&root, 1, "other").unwrap().unwrap();
        let ka = verify_key("job-a", "t");
        let kb = verify_key("job-b", "t");
        let mut a = Seat::join(&root, 1, T, &ka, Kind::Verify).unwrap();
        let mut b = Seat::join(&root, 1, T, &kb, Kind::Verify).unwrap();
        assert_eq!(b.reserved().unwrap(), None);
        assert_eq!(a.reserved().unwrap(), None);
        drop(held);
        assert_eq!(b.reserved().unwrap(), None);
        assert!(a.reserved().unwrap().is_some());
        assert!(!may_take(&root, 1, &T, &kb).unwrap());
        assert!(!may_take(&root, 1, &T, "outsider").unwrap());
        drop(a);
        let h = take(&root, 1, &T, &ka)
            .unwrap()
            .expect("taken through the reservation");
        assert_eq!(b.reserved().unwrap(), None);
        drop(h);
        assert!(b.reserved().unwrap().is_some());
        b.leave();
        assert!(peek(&root).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// A kept seat turns into a reservation, and joining again with the same name reuses it.
    #[test]
    fn kept_seat_is_reused_and_reserved() {
        let root = tmp();
        let held = slot::try_take(&root, 1, "other").unwrap().unwrap();
        let ka = verify_key("job-a", "t");
        drop(Seat::join(&root, 1, T, &ka, Kind::Verify).unwrap());
        let v = peek(&root).unwrap();
        assert!(matches!(v[0].state, State::Kept(_)), "{v:?}");
        let kb = verify_key("job-b", crate::workers::INTEGRATION);
        let _b = Seat::join(&root, 1, T, &kb, Kind::Verify).unwrap();
        drop(held);
        let mut a = Seat::join(&root, 1, T, &ka, Kind::Verify).unwrap();
        assert!(a.reserved().unwrap().is_some());
        let v = peek(&root).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].key, ka);
        assert_eq!(v[1].key, "job-b/integration (verify)");
        let _ = fs::remove_dir_all(&root);
    }
}
