//! The functions of the standard library a driver's Lua gets in place of the C
//! ones whose loops run no Lua instruction, out of reach of the deadline: the
//! pattern functions are matched here under it, and the other long loops are
//! bounded before C starts them.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::luapat::{Capture, Error, Matcher, Work};

/// The most elements `table.move`, `insert`, `remove`, `sort` and `concat` take.
const MAX_ELEMENTS: i64 = 1_000_000;

/// The characters that make a pattern more than a plain text.
const SPECIALS: &[u8] = b"^$*+?.([%-";

/// The bounds of the run in progress, as the engine sets them.
#[derive(Clone)]
pub struct Bounds {
    /// Nanoseconds since `epoch` at which the run must stop.
    pub deadline_nanos: Arc<AtomicU64>,
    pub epoch: Instant,
    /// The memory cap, which what these functions build outside Lua stays under.
    pub memory: Arc<AtomicUsize>,
}

impl Bounds {
    fn expired(&self) -> bool {
        self.epoch.elapsed().as_nanos() as u64 > self.deadline_nanos.load(Ordering::Relaxed)
    }
}

fn lua_error(e: Error) -> mlua::Error {
    match e {
        Error::Pattern(why) => mlua::Error::RuntimeError(why.into()),
        Error::CaptureIndex(n) => mlua::Error::RuntimeError(format!("invalid capture index %{n}")),
        Error::Deadline => mlua::Error::RuntimeError("script timeout".into()),
    }
}

/// The index (from 0) where a search starts, from Lua's `init` (from 1, or
/// from the end when negative).
fn start(init: Option<i64>, len: usize) -> usize {
    let init = init.unwrap_or(1);
    let at = match init {
        1.. => init as u64,
        0 => 1,
        _ => (len as u64).checked_sub(init.unsigned_abs()).map_or(1, |n| n + 1),
    };
    usize::try_from(at - 1).unwrap_or(usize::MAX)
}

/// The pattern without its anchor, and whether it had one.
fn anchored(p: &[u8]) -> (&[u8], bool) {
    match p.strip_prefix(b"^") {
        Some(rest) => (rest, true),
        None => (p, false),
    }
}

fn value(lua: &Lua, s: &[u8], c: Capture) -> mlua::Result<Value> {
    Ok(match c {
        Capture::Text(r) => Value::String(lua.create_string(&s[r])?),
        Capture::Position(at) => Value::Integer(at as i64),
    })
}

fn values(lua: &Lua, s: &[u8], captures: Vec<Capture>) -> mlua::Result<Vec<Value>> {
    captures.into_iter().map(|c| value(lua, s, c)).collect()
}

/// `string.find` (`find` set) and `string.match`.
fn search(lua: &Lua, bounds: &Bounds, find: bool, s: &[u8], p: &[u8], init: Option<i64>, plain: bool) -> mlua::Result<MultiValue> {
    let none = || Ok(MultiValue::from_iter([Value::Nil]));
    let init = start(init, s.len());
    if init > s.len() {
        return none();
    }
    let expired = || bounds.expired();
    let mut work = Work::new(&expired).map_err(lua_error)?;
    let place = |at: usize| Value::Integer(at as i64);
    if find && (plain || !p.iter().any(|c| SPECIALS.contains(c))) {
        return match work.find(&s[init..], p).map_err(lua_error)? {
            Some(at) => Ok(MultiValue::from_iter([place(init + at + 1), place(init + at + p.len())])),
            None => none(),
        };
    }
    let (p, anchor) = anchored(p);
    let mut m = Matcher::new(s, p, work);
    for from in init..=s.len() {
        if let Some(to) = m.match_at(from).map_err(lua_error)? {
            let captures = values(lua, s, m.captures(from, to, !find).map_err(lua_error)?)?;
            let places = find.then(|| [place(from + 1), place(to)]);
            return Ok(places.into_iter().flatten().chain(captures).collect());
        }
        if anchor {
            break;
        }
    }
    none()
}

/// One step of `string.gmatch`: the end of the next match from `pos` that does
/// not end where the last one did, then its captures; nothing when none is left.
fn next_match(lua: &Lua, bounds: &Bounds, s: &[u8], p: &[u8], pos: usize, last: Option<usize>) -> mlua::Result<MultiValue> {
    let expired = || bounds.expired();
    let mut m = Matcher::new(s, p, Work::new(&expired).map_err(lua_error)?);
    for from in pos..=s.len() {
        if let Some(to) = m.match_at(from).map_err(lua_error)? {
            if Some(to) != last {
                let captures = values(lua, s, m.captures(from, to, true).map_err(lua_error)?)?;
                return Ok([Value::Integer(to as i64)].into_iter().chain(captures).collect());
            }
        }
    }
    Ok(MultiValue::new())
}

/// What `gsub` builds outside Lua: every byte of it goes in by `push`, which
/// holds it under the memory cap and the deadline before it grows.
struct Output<'a> {
    lua: &'a Lua,
    bounds: &'a Bounds,
    bytes: Vec<u8>,
}

impl Output<'_> {
    fn push(&mut self, more: &[u8]) -> mlua::Result<()> {
        if self.bounds.expired() {
            return Err(lua_error(Error::Deadline));
        }
        if self.lua.used_memory() + self.bytes.len() + more.len() > self.bounds.memory.load(Ordering::Relaxed) {
            return Err(mlua::Error::MemoryError("not enough memory".into()));
        }
        self.bytes.extend_from_slice(more);
        Ok(())
    }
}

/// The replacement text `news` of `string.gsub` for one match, `%n` expanded.
fn expand(out: &mut Output, news: &[u8], m: &mut Matcher, s: &[u8], from: usize, to: usize) -> mlua::Result<()> {
    let mut rest = news;
    while let Some(at) = rest.iter().position(|&c| c == b'%') {
        out.push(&rest[..at])?;
        match rest.get(at + 1) {
            Some(b'%') => out.push(b"%")?,
            Some(b'0') => out.push(&s[from..to])?,
            Some(d @ b'1'..=b'9') => match m.capture(usize::from(d - b'1'), from, to).map_err(lua_error)? {
                Capture::Text(r) => out.push(&s[r])?,
                Capture::Position(at) => out.push(at.to_string().as_bytes())?,
            },
            _ => return Err(lua_error(Error::Pattern("invalid use of '%' in replacement string"))),
        }
        rest = &rest[at + 2..];
    }
    out.push(rest)
}

fn gsub(lua: &Lua, bounds: &Bounds, s: &[u8], p: &[u8], repl: &Value, max: Option<i64>) -> mlua::Result<(mlua::String, i64)> {
    let news = match repl {
        Value::String(_) | Value::Integer(_) | Value::Number(_) => lua.coerce_string(repl.clone())?,
        Value::Function(_) | Value::Table(_) => None,
        _ => return Err(mlua::Error::RuntimeError("bad argument #3 to 'gsub' (string/function/table expected)".into())),
    };
    let max = max.unwrap_or(s.len() as i64 + 1);
    let (p, anchor) = anchored(p);
    let expired = || bounds.expired();
    let mut m = Matcher::new(s, p, Work::new(&expired).map_err(lua_error)?);
    let mut out = Output { lua, bounds, bytes: Vec::new() };
    let (mut from, mut last, mut n) = (0usize, None, 0i64);
    while n < max {
        match m.match_at(from).map_err(lua_error)? {
            Some(to) if Some(to) != last => {
                n += 1;
                if let Some(news) = &news {
                    expand(&mut out, &news.as_bytes(), &mut m, s, from, to)?;
                } else {
                    let got: Value = match repl {
                        Value::Function(f) => {
                            let captures = values(lua, s, m.captures(from, to, true).map_err(lua_error)?)?;
                            f.call(MultiValue::from_iter(captures))?
                        }
                        Value::Table(t) => t.get(value(lua, s, m.capture(0, from, to).map_err(lua_error)?)?)?,
                        _ => Value::Nil,
                    };
                    match got {
                        Value::Nil | Value::Boolean(false) => out.push(&s[from..to])?,
                        Value::String(_) | Value::Integer(_) | Value::Number(_) => {
                            if let Some(text) = lua.coerce_string(got)? {
                                out.push(&text.as_bytes())?;
                            }
                        }
                        other => {
                            return Err(mlua::Error::RuntimeError(format!("invalid replacement value (a {})", other.type_name())));
                        }
                    }
                }
                from = to;
                last = Some(to);
            }
            _ if from < s.len() => {
                out.push(&s[from..=from])?;
                from += 1;
            }
            _ => break,
        }
        if anchor {
            break;
        }
    }
    out.push(&s[from..])?;
    Ok((lua.create_string(&out.bytes)?, n))
}

fn too_many() -> mlua::Error {
    mlua::Error::RuntimeError(format!("more than {MAX_ELEMENTS} elements"))
}

/// Whether `t` gives its length by `__len`.
fn has_len(t: &Table) -> mlua::Result<bool> {
    Ok(match t.metatable() {
        Some(m) => !m.raw_get::<Value>("__len")?.is_nil(),
        None => false,
    })
}

fn length(t: &Table) -> mlua::Result<i64> {
    if has_len(t)? { t.len() } else { Ok(t.raw_len() as i64) }
}

/// The table `insert`, `remove` and `sort` are given for `t`, once its length is
/// accepted. A `__len` may answer otherwise the next time it is asked: C then
/// gets a stand-in of the length accepted, which reads and writes `t`.
fn sized(lua: &Lua, t: Value) -> mlua::Result<Value> {
    let Value::Table(t) = t else { return Ok(t) };
    let n = length(&t)?;
    if n > MAX_ELEMENTS {
        return Err(too_many());
    }
    if !has_len(&t)? {
        return Ok(Value::Table(t));
    }
    let meta = lua.create_table()?;
    meta.raw_set("__len", lua.create_function(move |_, _: MultiValue| Ok(n))?)?;
    meta.raw_set("__index", t.clone())?;
    meta.raw_set("__newindex", t)?;
    let stand_in = lua.create_table()?;
    stand_in.set_metatable(Some(meta));
    Ok(Value::Table(stand_in))
}

/// The last index `concat` is given, once the range is accepted.
fn concat_end(lua: &Lua, (t, i, j): (Value, Value, Value)) -> mlua::Result<Value> {
    let Value::Table(t) = t else { return Ok(j) };
    let last = if j.is_nil() { Some(length(&t)?) } else { lua.coerce_integer(j.clone())? };
    let first = if i.is_nil() { Some(1) } else { lua.coerce_integer(i)? };
    let (Some(first), Some(last)) = (first, last) else { return Ok(j) };
    if last >= first && last.abs_diff(first) >= MAX_ELEMENTS as u64 {
        return Err(too_many());
    }
    Ok(Value::Integer(last))
}

/// Puts the functions above in place of the C ones. `gmatch` and the bounded
/// functions are Lua closures: what they keep is in the memory Lua accounts
/// for, and the C function each one calls is out of a script's reach.
const WRAPPERS: &str = r#"
local find, match, gsub, next_match, check_start, sized, concat_end, limit = ...
local error, tonumber, tointeger = error, tonumber, math.tointeger
local move, insert, remove, sort, concat = table.move, table.insert, table.remove, table.sort, table.concat
local rep = string.rep

string.find, string.match, string.gsub = find, match, gsub
string.gmatch = function(s, p, init)
  local pos, last
  s, p, pos = check_start(s, p, init)
  local function take(e, ...)
    if e then
      pos, last = e, e
      return ...
    end
  end
  return function() return take(next_match(s, p, pos, last)) end
end
string.rep = function(s, n, sep)
  if s == "" and (sep == nil or sep == "") and tointeger(tonumber(n)) then return "" end
  return rep(s, n, sep)
end

table.move = function(...)
  local _, f, e = ...
  f, e = tointeger(tonumber(f)), tointeger(tonumber(e))
  -- A difference below zero with e >= f has overflowed.
  if f and e and e >= f and (e - f >= limit or e - f < 0) then
    error("more than " .. limit .. " elements", 2)
  end
  return move(...)
end
table.insert = function(t, ...) return insert(sized(t), ...) end
table.remove = function(t, ...) return remove(sized(t), ...) end
table.sort = function(t, ...) return sort(sized(t), ...) end
table.concat = function(t, sep, i, j) return concat(t, sep, i, concat_end(t, i, j)) end
"#;

pub fn install(lua: &Lua, bounds: Bounds) -> mlua::Result<()> {
    type Args = (mlua::String, mlua::String, Option<i64>, Value);
    let searching = |find: bool| -> mlua::Result<Function> {
        let b = bounds.clone();
        lua.create_function(move |lua, (s, p, init, plain): Args| {
            let plain = !matches!(plain, Value::Nil | Value::Boolean(false));
            search(lua, &b, find, &s.as_bytes(), &p.as_bytes(), init, plain)
        })
    };
    let b = bounds.clone();
    let replace = lua.create_function(move |lua, (s, p, repl, max): (mlua::String, mlua::String, Value, Option<i64>)| {
        gsub(lua, &b, &s.as_bytes(), &p.as_bytes(), &repl, max)
    })?;
    let b = bounds.clone();
    let next = lua.create_function(move |lua, (s, p, pos, last): (mlua::String, mlua::String, usize, Option<usize>)| {
        next_match(lua, &b, &s.as_bytes(), &p.as_bytes(), pos, last)
    })?;
    let check_start = lua.create_function(|_, (s, p, init): (mlua::String, mlua::String, Option<i64>)| {
        let len = s.as_bytes().len();
        let pos = start(init, len).min(len + 1);
        Ok((s, p, pos))
    })?;
    lua.load(WRAPPERS).call::<()>((
        searching(true)?,
        searching(false)?,
        replace,
        next,
        check_start,
        lua.create_function(sized)?,
        lua.create_function(concat_end)?,
        MAX_ELEMENTS,
    ))
}
