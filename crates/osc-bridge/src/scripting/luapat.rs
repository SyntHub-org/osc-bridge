//! Lua 5.4 string patterns, matched under a deadline.
//!
//! Adapted from `src/luapat.rs` of the `lua-patterns` crate 0.4.0
//! (<https://github.com/stevedonovan/lua-patterns>), by steve donovan, itself a
//! translation of Lua's `lstrlib.c`. Rewritten without pointers, brought to the
//! behaviour of Lua 5.4's `lstrlib.c`, and made to stop at a deadline: the
//! matcher of the C library runs no Lua instruction, so no hook can stop it.
//! Distributed under its licence:
//!
//! > Copyright © 2017 Steve Donovan
//! >
//! > Copyright © 1994–2017 Lua.org, PUC-Rio.
//! >
//! > Permission is hereby granted, free of charge, to any person obtaining a copy of
//! > this software and associated documentation files (the "Software"),
//! > to deal in the Software without restriction, including without
//! > limitation the rights to use, copy, modify, merge, publish,
//! > distribute, sublicense, and/or sell copies of the Software,
//! > and to permit persons to whom the Software is furnished to do so,
//! > subject to the following conditions:
//! >
//! > The above copyright notice and this permission notice shall be included
//! > in all copies or substantial portions of the Software.
//! >
//! > THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
//! > EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! > FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS
//! > OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
//! > WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! > OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

use std::ops::Range;

const ESC: u8 = b'%';
const MAX_CAPTURES: usize = 32;
/// Nested calls of the matcher, as `MAXCCALLS` of `lstrlib.c`.
const MAX_DEPTH: usize = 200;
/// Work done between two looks at the clock.
const WORK_PER_LOOK: usize = 4096;

/// Why a match gave no answer.
#[derive(Debug, Clone, Copy)]
pub enum Error {
    /// The pattern is malformed or too complex.
    Pattern(&'static str),
    /// The pattern or the replacement names a capture that is not there.
    CaptureIndex(usize),
    /// The deadline of the run passed.
    Deadline,
}

fn malformed<T>(why: &'static str) -> Result<T, Error> {
    Err(Error::Pattern(why))
}

/// The looks at the clock of one call: `expired` is asked once per
/// `WORK_PER_LOOK` units of work.
pub struct Work<'a> {
    expired: &'a dyn Fn() -> bool,
    done: usize,
}

impl<'a> Work<'a> {
    pub fn new(expired: &'a dyn Fn() -> bool) -> Result<Self, Error> {
        if expired() {
            return Err(Error::Deadline);
        }
        Ok(Work { expired, done: 0 })
    }

    fn spend(&mut self, units: usize) -> Result<(), Error> {
        self.done += units;
        if self.done >= WORK_PER_LOOK {
            self.done = 0;
            if (self.expired)() {
                return Err(Error::Deadline);
            }
        }
        Ok(())
    }

    /// The first place of `needle` in `haystack` (a search without pattern).
    pub fn find(&mut self, haystack: &[u8], needle: &[u8]) -> Result<Option<usize>, Error> {
        if needle.is_empty() {
            return Ok(Some(0));
        }
        for (at, window) in haystack.windows(needle.len()).enumerate() {
            let same = window.iter().zip(needle).take_while(|(a, b)| a == b).count();
            self.spend(same)?;
            if same == needle.len() {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Len {
    Unfinished,
    Position,
    Closed(usize),
}

/// What one capture holds: a part of the subject, or a place in it (from 1).
pub enum Capture {
    Text(Range<usize>),
    Position(usize),
}

/// One pattern (its anchor already removed) matched against one subject.
/// Places are indexes in them.
pub struct Matcher<'a, 'w> {
    s: &'a [u8],
    p: &'a [u8],
    depth: usize,
    captures: Vec<(usize, Len)>,
    pub work: Work<'w>,
}

impl<'a, 'w> Matcher<'a, 'w> {
    pub fn new(s: &'a [u8], p: &'a [u8], work: Work<'w>) -> Self {
        Matcher { s, p, depth: 0, captures: Vec::new(), work }
    }

    /// Where the match that starts at `from` ends, if the pattern matches there.
    pub fn match_at(&mut self, from: usize) -> Result<Option<usize>, Error> {
        self.captures.clear();
        self.depth = 0;
        self.work.spend(1)?;
        self.matches(from, 0)
    }

    /// The captures of the last match, `from..to`; a pattern without capture
    /// gives the whole match when `whole` is set.
    pub fn captures(&self, from: usize, to: usize, whole: bool) -> Result<Vec<Capture>, Error> {
        let n = if self.captures.is_empty() && whole { 1 } else { self.captures.len() };
        (0..n).map(|i| self.capture(i, from, to)).collect()
    }

    /// Capture `i` of the last match, the first of a pattern without capture
    /// being the whole match.
    pub fn capture(&self, i: usize, from: usize, to: usize) -> Result<Capture, Error> {
        match self.captures.get(i) {
            None if i == 0 => Ok(Capture::Text(from..to)),
            None => Err(Error::CaptureIndex(i + 1)),
            Some((_, Len::Unfinished)) => malformed("unfinished capture"),
            Some((init, Len::Position)) => Ok(Capture::Position(init + 1)),
            Some((init, Len::Closed(n))) => Ok(Capture::Text(*init..init + n)),
        }
    }

    fn pat(&self, i: usize) -> u8 {
        // Indexing rather than `get`: this is read at every step, and the tests
        // run it unoptimized.
        if i < self.p.len() { self.p[i] } else { 0 }
    }

    fn matches(&mut self, s: usize, p: usize) -> Result<Option<usize>, Error> {
        if self.depth >= MAX_DEPTH {
            return malformed("pattern too complex");
        }
        self.depth += 1;
        let found = self.run(s, p);
        self.depth -= 1;
        found
    }

    /// Whether the item at `p` is a byte that stands for itself, exactly once.
    fn is_one_plain_byte(&self, p: usize) -> bool {
        p < self.p.len()
            && !matches!(self.p[p], b'(' | b')' | b'$' | b'.' | b'[' | ESC)
            && !matches!(self.pat(p + 1), b'*' | b'+' | b'?' | b'-')
    }

    fn run(&mut self, mut s: usize, mut p: usize) -> Result<Option<usize>, Error> {
        loop {
            self.work.spend(1)?;
            if p >= self.p.len() {
                return Ok(Some(s));
            }
            match self.pat(p) {
                b'(' => {
                    return if self.pat(p + 1) == b')' {
                        self.start_capture(s, p + 2, Len::Position)
                    } else {
                        self.start_capture(s, p + 1, Len::Unfinished)
                    };
                }
                b')' => return self.end_capture(s, p + 1),
                b'$' if p + 1 == self.p.len() => return Ok((s == self.s.len()).then_some(s)),
                ESC if self.pat(p + 1) == b'b' => match self.balance(s, p + 2)? {
                    Some(end) => {
                        s = end;
                        p += 4;
                        continue;
                    }
                    None => return Ok(None),
                },
                ESC if self.pat(p + 1) == b'f' => {
                    p += 2;
                    if self.pat(p) != b'[' {
                        return malformed("missing '[' after '%f' in pattern");
                    }
                    let end = self.class_end(p)?;
                    let previous = if s == 0 { 0 } else { self.s[s - 1] };
                    let here = self.s.get(s).copied().unwrap_or(0);
                    self.work.spend(end - p)?;
                    if !self.in_set(previous, p, end - 1) && self.in_set(here, p, end - 1) {
                        p = end;
                        continue;
                    }
                    return Ok(None);
                }
                ESC if self.pat(p + 1).is_ascii_digit() => match self.back_reference(s, self.pat(p + 1))? {
                    Some(end) => {
                        s = end;
                        p += 2;
                        continue;
                    }
                    None => return Ok(None),
                },
                _ => {}
            }
            // A single character class, with its optional repetition.
            let end = self.class_end(p)?;
            let suffix = self.pat(end);
            if !self.single(s, p, end)? {
                if matches!(suffix, b'*' | b'?' | b'-') {
                    p = end + 1;
                    continue;
                }
                return Ok(None);
            }
            match suffix {
                b'?' => {
                    if let Some(found) = self.matches(s + 1, end + 1)? {
                        return Ok(Some(found));
                    }
                    p = end + 1;
                }
                b'+' => return self.longest(s + 1, p, end),
                b'*' => return self.longest(s, p, end),
                b'-' => return self.shortest(s, p, end),
                _ => {
                    s += 1;
                    p = end;
                }
            }
        }
    }

    /// The place after the class that starts at `p`.
    fn class_end(&mut self, mut p: usize) -> Result<usize, Error> {
        let start = p;
        let first = self.pat(p);
        p += 1;
        match first {
            ESC => {
                if p == self.p.len() {
                    return malformed("malformed pattern (ends with '%')");
                }
                p += 1;
            }
            b'[' => {
                if self.pat(p) == b'^' {
                    p += 1;
                }
                loop {
                    if p >= self.p.len() {
                        return malformed("malformed pattern (missing ']')");
                    }
                    p += 1;
                    if self.p[p - 1] == ESC && p < self.p.len() {
                        p += 1;
                    }
                    if self.pat(p) == b']' {
                        break;
                    }
                }
                p += 1;
            }
            _ => {}
        }
        self.work.spend(p - start)?;
        Ok(p)
    }

    /// Whether `c` is in the set that opens at `p` and closes at `close`.
    fn in_set(&self, c: u8, mut p: usize, close: usize) -> bool {
        let mut inside = true;
        if self.pat(p + 1) == b'^' {
            inside = false;
            p += 1;
        }
        p += 1;
        while p < close {
            if self.pat(p) == ESC {
                p += 1;
                if in_class(c, self.pat(p)) {
                    return inside;
                }
            } else if self.pat(p + 1) == b'-' && p + 2 < close {
                p += 2;
                if self.pat(p - 2) <= c && c <= self.pat(p) {
                    return inside;
                }
            } else if self.pat(p) == c {
                return inside;
            }
            p += 1;
        }
        !inside
    }

    fn single(&mut self, s: usize, p: usize, end: usize) -> Result<bool, Error> {
        self.work.spend(end - p)?;
        if s >= self.s.len() {
            return Ok(false);
        }
        let c = self.s[s];
        Ok(match self.pat(p) {
            b'.' => true,
            ESC => in_class(c, self.pat(p + 1)),
            b'[' => self.in_set(c, p, end - 1),
            other => other == c,
        })
    }

    fn balance(&mut self, s: usize, p: usize) -> Result<Option<usize>, Error> {
        if p + 1 >= self.p.len() {
            return malformed("malformed pattern (missing arguments to '%b')");
        }
        let (open, close) = (self.p[p], self.p[p + 1]);
        if self.s.get(s) != Some(&open) {
            return Ok(None);
        }
        let mut level = 1usize;
        for i in s + 1..self.s.len() {
            self.work.spend(1)?;
            if self.s[i] == close {
                level -= 1;
                if level == 0 {
                    return Ok(Some(i + 1));
                }
            } else if self.s[i] == open {
                level += 1;
            }
        }
        Ok(None)
    }

    fn longest(&mut self, s: usize, p: usize, end: usize) -> Result<Option<usize>, Error> {
        let mut n = 0;
        while self.single(s + n, p, end)? {
            n += 1;
        }
        loop {
            if let Some(found) = self.matches(s + n, end + 1)? {
                return Ok(Some(found));
            }
            if n == 0 {
                return Ok(None);
            }
            n -= 1;
        }
    }

    fn shortest(&mut self, mut s: usize, p: usize, end: usize) -> Result<Option<usize>, Error> {
        // The rest of the pattern is only tried where its first byte, when it is
        // a plain one, is there: looked up once rather than at every place.
        let next = end + 1;
        let first = if self.is_one_plain_byte(next) { Some(self.p[next]) } else { None };
        let any = end == p + 1 && self.p[p] == b'.';
        loop {
            let worth = match first {
                Some(byte) => s < self.s.len() && self.s[s] == byte,
                None => true,
            };
            if worth {
                if let Some(found) = self.matches(s, next)? {
                    return Ok(Some(found));
                }
            }
            let on = if any {
                self.work.spend(1)?;
                s < self.s.len()
            } else {
                self.single(s, p, end)?
            };
            if !on {
                return Ok(None);
            }
            s += 1;
        }
    }

    fn start_capture(&mut self, s: usize, p: usize, what: Len) -> Result<Option<usize>, Error> {
        if self.captures.len() >= MAX_CAPTURES {
            return malformed("too many captures");
        }
        let level = self.captures.len();
        self.captures.push((s, what));
        let found = self.matches(s, p)?;
        if found.is_none() {
            self.captures.truncate(level);
        }
        Ok(found)
    }

    fn end_capture(&mut self, s: usize, p: usize) -> Result<Option<usize>, Error> {
        let Some(i) = self.captures.iter().rposition(|(_, len)| *len == Len::Unfinished) else {
            return malformed("invalid pattern capture");
        };
        self.captures[i].1 = Len::Closed(s - self.captures[i].0);
        let found = self.matches(s, p)?;
        if found.is_none() {
            self.captures[i].1 = Len::Unfinished;
        }
        Ok(found)
    }

    /// `%1`…`%9`: the text of an earlier capture, again.
    fn back_reference(&mut self, s: usize, digit: u8) -> Result<Option<usize>, Error> {
        let index = usize::from(digit - b'0');
        let held = index.checked_sub(1).and_then(|i| self.captures.get(i)).copied();
        match held {
            None | Some((_, Len::Unfinished)) => Err(Error::CaptureIndex(index)),
            Some((_, Len::Position)) => Ok(None),
            Some((init, Len::Closed(n))) => {
                self.work.spend(n)?;
                let same = self.s.get(s..s + n) == Some(&self.s[init..init + n]);
                Ok(same.then_some(s + n))
            }
        }
    }
}

/// Whether `c` is of the class `%<class>`; any other escaped byte is itself.
fn in_class(c: u8, class: u8) -> bool {
    let held = match class.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'g' => c.is_ascii_graphic(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        // C's `isspace` counts the vertical tab.
        b's' => c.is_ascii_whitespace() || c == 0x0B,
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        b'z' => c == 0,
        _ => return class == c,
    };
    held != class.is_ascii_uppercase()
}
