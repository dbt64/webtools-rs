//! Wake the single Slint UI thread without sending NativeApp across threads.
use super::{AppEvent, NativeApp};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::Sender,
};

thread_local! {
    static APP: RefCell<Weak<NativeApp>> = const { RefCell::new(Weak::new()) };
    static DRAIN: RefCell<()> = const { RefCell::new(()) };
}
static ACTIVE: AtomicBool = AtomicBool::new(false);
static QUEUED: AtomicBool = AtomicBool::new(false);

pub(super) fn run(app: &Rc<NativeApp>) -> Result<(), slint::PlatformError> {
    APP.set(Rc::downgrade(app));
    ACTIVE.store(true, Ordering::Release);
    let result = slint::run_event_loop_until_quit();
    ACTIVE.store(false, Ordering::Release);
    APP.set(Weak::new());
    QUEUED.store(false, Ordering::Release);
    result
}

pub(crate) fn activate(events: &Sender<AppEvent>, event: AppEvent) {
    if events.send(event).is_ok() {
        wake();
    }
}

fn enqueue_once(queued: &AtomicBool, post: impl FnOnce() -> bool) {
    if !queued.swap(true, Ordering::AcqRel) && !post() {
        // The timer still drains the queues if the event loop rejects a post.
        queued.store(false, Ordering::Release);
    }
}

pub(crate) fn wake() {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    enqueue_once(&QUEUED, || {
        slint::invoke_from_event_loop(|| {
            // Clear before draining so arrivals during the last try_recv get another turn.
            QUEUED.store(false, Ordering::Release);
            if let Some(app) = APP.with_borrow(Weak::upgrade) {
                if !app.quitting.get() {
                    app.pump();
                }
            }
        })
        .is_ok()
    });
}

pub(super) fn exclusive(drain: impl FnOnce()) {
    // Native callbacks can run a nested message loop. Never re-enter a borrowed receiver.
    DRAIN.with(|state| {
        if let Ok(_guard) = state.try_borrow_mut() {
            drain();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_coalesces_and_rejected_post_can_retry() {
        let queued = AtomicBool::new(false);
        enqueue_once(&queued, || false);
        assert!(!queued.load(Ordering::Acquire));
        enqueue_once(&queued, || true);
        enqueue_once(&queued, || panic!("duplicate UI callback"));
        assert!(queued.load(Ordering::Acquire));
    }

    #[test]
    fn nested_pump_is_skipped_and_next_turn_can_drain() {
        let mut count = 0;
        exclusive(|| {
            count += 1;
            exclusive(|| panic!("nested drain"));
        });
        exclusive(|| count += 1);
        assert_eq!(count, 2);
    }
}
