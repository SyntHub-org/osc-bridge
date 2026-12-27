//! `/bridge/unconfirmed <address> [arguments…]`: the bridge handles the message as if it had
//! received it, links and scripts included, but keeps everything it would emit aside. When a MIDI
//! frame waits for the person's consent (`needs_confirmation`) nothing leaves and the sender gets
//! `/bridge/fault <address> <reason>`; otherwise everything leaves, in order, and the sender gets
//! `/bridge/unconfirmed/done`. The hold belongs to the thread that handles the message.

use rosc::{OscMessage, OscType};
use std::cell::RefCell;
use std::net::SocketAddr;
use std::sync::Arc;

use super::{bridge_key, Answer, ReplyTo, SendOsc};
use crate::librarian::needs_confirmation;

pub(crate) const UNCONFIRMED: &str = "/bridge/unconfirmed";
pub(crate) const DONE: &str = "/bridge/unconfirmed/done";

type Deferred = Box<dyn FnOnce()>;

/// What the message being handled would do.
struct Hold {
    /// The identity of the bridge's own `send_osc`, under which a read is noted.
    bridge: usize,
    release: Vec<Deferred>,
    undo: Vec<Deferred>,
    refused: bool,
}

thread_local! {
    static HOLD: RefCell<Option<Hold>> = const { RefCell::new(None) };
}

pub(crate) fn holding() -> bool {
    HOLD.with_borrow(Option::is_some)
}

/// The bridge whose message is held.
pub(super) fn held_bridge() -> Option<usize> {
    HOLD.with_borrow(|h| h.as_ref().map(|h| h.bridge))
}

/// Do `action` now, or once the held message is accepted.
pub(crate) fn defer(action: impl FnOnce() + 'static) {
    let now = HOLD.with_borrow_mut(|h| match h {
        Some(h) => {
            h.release.push(Box::new(action));
            None
        }
        None => Some(action),
    });
    if let Some(action) = now {
        action();
    }
}

/// Run `undo` if the held message is refused.
pub(super) fn on_refusal(undo: impl FnOnce() + 'static) {
    HOLD.with_borrow_mut(|h| {
        if let Some(h) = h {
            h.undo.push(Box::new(undo));
        }
    });
}

/// Judge a MIDI frame the held message would send.
pub(super) fn judge(frame: &[u8]) {
    HOLD.with_borrow_mut(|h| {
        if let Some(h) = h {
            h.refused |= needs_confirmation(frame);
        }
    });
}

/// A sender whose messages wait for the held message to be accepted.
pub(crate) fn deferring(send_osc: &SendOsc) -> SendOsc {
    let send_osc = send_osc.clone();
    Arc::new(move |m| {
        let send_osc = send_osc.clone();
        defer(move || send_osc(m));
    })
}

/// The message `/bridge/unconfirmed` carries.
fn carried(msg: OscMessage) -> Option<OscMessage> {
    let mut args = msg.args.into_iter();
    match args.next() {
        Some(OscType::String(addr)) => Some(OscMessage {
            addr,
            args: args.collect(),
        }),
        _ => None,
    }
}

/// Handle the message `msg` carries with `handle`, holding what it emits, then release all of it
/// or none. `send_osc` is the bridge's own sender. `handle` must send through `deferring`.
pub(crate) fn run(
    msg: OscMessage,
    send_osc: &SendOsc,
    reply_to: &ReplyTo,
    from: SocketAddr,
    handle: impl FnOnce(OscMessage),
) {
    let ans = Answer::new(send_osc, reply_to, from);
    let Some(inner) = carried(msg) else {
        return ans.fault(UNCONFIRMED, "the address of the message comes first");
    };
    // A message carried twice is held once.
    if holding() {
        return handle(inner);
    }
    let addr = inner.addr.clone();
    HOLD.set(Some(Hold {
        bridge: bridge_key(send_osc),
        release: Vec::new(),
        undo: Vec::new(),
        refused: false,
    }));
    handle(inner);
    let Some(hold) = HOLD.take() else { return };
    if hold.refused {
        for undo in hold.undo.into_iter().rev() {
            undo();
        }
        ans.fault(
            &addr,
            "it sends SysEx that may overwrite what the device holds: nothing was sent. \
             Ask the user, then send it again with confirm_overwrite: true",
        );
        return;
    }
    for action in hold.release {
        action();
    }
    answer(
        send_osc,
        reply_to,
        from,
        OscMessage {
            addr: DONE.into(),
            args: Vec::new(),
        },
    );
}

/// To the sender when it is a real one, else to the clients.
pub(crate) fn answer(send_osc: &SendOsc, reply_to: &ReplyTo, from: SocketAddr, m: OscMessage) {
    if from.ip().is_unspecified() {
        send_osc(m);
    } else {
        reply_to(from, m);
    }
}
