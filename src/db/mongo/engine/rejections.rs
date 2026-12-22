//! The failures of a statement that JavaScript reports to nobody: a promise rejected with no
//! handler, and a queued job that threw. QuickJS tells of the first ones as they happen
//! (`Runtime::set_host_promise_rejection_tracker`), and again when a handler comes later:
//! what is left once the jobs ran is an error of the statement, as an uncaught one is.

use std::collections::HashMap;

use rquickjs::{qjs, Ctx, Persistent, Value};

/// How many reasons are held: a loop can reject any number of promises, and each reason
/// (an `Error` with its stack) takes from the script's heap.
const HELD: usize = 64;

/// The promise of a job that threw, which has none and no handler can come for.
const NO_PROMISE: usize = 0;

/// The unhandled rejections of the running statement.
///
/// A promise is known by its address. One that is gone can no longer be handled, so when its
/// address comes back in another promise there are two entries, and a handler takes one away:
/// how many are left is right either way.
#[derive(Default)]
pub(super) struct Rejections {
    /// The first ones, in order, with their reasons.
    held: Vec<(usize, Persistent<Value<'static>>)>,
    /// The ones that came with `held` full: how many per promise.
    rest: HashMap<usize, u32>,
}

/// What a statement left unhandled.
pub(super) enum Unhandled<'js> {
    /// The first reason held.
    Reason(Value<'js>),
    /// Something was rejected; its reason was not held.
    Unknown,
}

impl Rejections {
    /// Records that `promise` was rejected with `reason` and has no handler. It makes nothing
    /// in the JavaScript heap: it runs in the middle of the rejection.
    pub(super) fn rejected<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        promise: &Value<'js>,
        reason: Value<'js>,
    ) {
        self.add(ctx, address(promise), reason);
    }

    /// Records what a queued job threw.
    pub(super) fn thrown<'js>(&mut self, ctx: &Ctx<'js>, value: Value<'js>) {
        self.add(ctx, NO_PROMISE, value);
    }

    fn add<'js>(&mut self, ctx: &Ctx<'js>, promise: usize, reason: Value<'js>) {
        if self.held.len() < HELD {
            self.held.push((promise, Persistent::save(ctx, reason)));
        } else {
            *self.rest.entry(promise).or_default() += 1;
        }
    }

    /// Takes back the rejection of `promise`, which has a handler now. The reason it held is
    /// the caller's to drop, out of any borrow of this. One rejected in an earlier statement
    /// is not here, and takes nothing away.
    #[must_use]
    pub(super) fn handled(&mut self, promise: &Value<'_>) -> Option<Persistent<Value<'static>>> {
        let promise = address(promise);
        if let Some(n) = self.rest.get_mut(&promise) {
            *n -= 1;
            if *n == 0 {
                self.rest.remove(&promise);
            }
            return None;
        }
        // From the end: `await` handles a promise right after its rejection.
        let at = self.held.iter().rposition(|(p, _)| *p == promise)?;
        Some(self.held.remove(at).1)
    }

    /// The first one left, if any.
    pub(super) fn first<'js>(&self, ctx: &Ctx<'js>) -> Option<Unhandled<'js>> {
        match self.held.first() {
            Some((_, reason)) => Some(
                reason
                    .clone()
                    .restore(ctx)
                    .map_or(Unhandled::Unknown, Unhandled::Reason),
            ),
            None if self.rest.is_empty() => None,
            None => Some(Unhandled::Unknown),
        }
    }
}

/// The address of a promise, never followed.
fn address(promise: &Value<'_>) -> usize {
    // SAFETY: an object (QuickJS only tells of promises), whose payload is a pointer.
    unsafe { qjs::JS_VALUE_GET_PTR(promise.as_raw()) as usize }
}
