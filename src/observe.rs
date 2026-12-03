//! Internal observability helpers.
//!
//! The `tracing` feature is opt-in. When it is disabled, every helper here
//! expands to `()`, so a default build contains no tracing calls and no
//! event-field formatting.
//!
//! Event fields and spans deliberately cover operational state only: method
//! names, endpoints, connection lifecycle decisions, capability probes and
//! handshake outcomes. Request payloads, user/group identities and SASL
//! credentials are never recorded.

// Unit tests install their process-wide capture subscriber before an event
// callsite can register. `tracing` caches callsite interest process-wide and
// computes it before a new dispatcher is published, so a lazy install from a
// test would race with the first registration on another thread. Installing
// inside the event macro makes every instrumentation callsite observe a
// published subscriber; `Once` also makes other event threads wait until
// publication and the follow-up interest rebuild are complete.
#[cfg(all(feature = "tracing", test))]
macro_rules! trace_event {
    (trace, $($arg:tt)*) => {{
        $crate::observe::test_support::install();
        ::tracing::trace!($($arg)*)
    }};
    (debug, $($arg:tt)*) => {{
        $crate::observe::test_support::install();
        ::tracing::debug!($($arg)*)
    }};
    (info, $($arg:tt)*) => {{
        $crate::observe::test_support::install();
        ::tracing::info!($($arg)*)
    }};
    (warn, $($arg:tt)*) => {{
        $crate::observe::test_support::install();
        ::tracing::warn!($($arg)*)
    }};
    (error, $($arg:tt)*) => {{
        $crate::observe::test_support::install();
        ::tracing::error!($($arg)*)
    }};
}

#[cfg(all(feature = "tracing", not(test)))]
macro_rules! trace_event {
    (trace, $($arg:tt)*) => {
        ::tracing::trace!($($arg)*)
    };
    (debug, $($arg:tt)*) => {
        ::tracing::debug!($($arg)*)
    };
    (info, $($arg:tt)*) => {
        ::tracing::info!($($arg)*)
    };
    (warn, $($arg:tt)*) => {
        ::tracing::warn!($($arg)*)
    };
    (error, $($arg:tt)*) => {
        ::tracing::error!($($arg)*)
    };
}

#[cfg(not(feature = "tracing"))]
macro_rules! trace_event {
    ($($arg:tt)*) => {
        ()
    };
}

pub(crate) use trace_event;

/// Returns a stable diagnostic category for `error`.
///
/// Tracing must never carry free-form or server-supplied text: a peer can echo
/// request bytes in an error message, and PLAIN credentials travel in those
/// bytes. Events record only this category; the caller-visible [`Error`] keeps
/// its full text and source chain.
///
/// [`Error`]: crate::error::Error
#[cfg(feature = "tracing")]
pub(crate) fn error_category(error: &crate::error::Error) -> &'static str {
    if error.is_config() {
        "config"
    } else if error.is_transport() {
        "transport"
    } else if error.is_timeout() {
        "timeout"
    } else if error.is_protocol() {
        "protocol"
    } else if error.is_auth() {
        "auth"
    } else if error.is_tls() {
        "tls"
    } else if error.is_server() {
        "server"
    } else if error.is_unsupported() {
        "unsupported"
    } else if error.is_uncertain() {
        "uncertain_outcome"
    } else {
        "unknown"
    }
}

/// A test-only subscriber that captures event names and fields.
#[cfg(all(test, feature = "tracing"))]
pub(crate) mod test_support {
    use std::cell::RefCell;
    use std::fmt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, Once};

    use tracing::field::{Field, Visit};
    use tracing::level_filters::LevelFilter;
    use tracing::span;
    use tracing::subscriber::Interest;
    use tracing::{Event, Metadata, Subscriber};

    /// Installs the process-wide capture subscriber.
    ///
    /// `tracing` caches callsite interest process-wide, and computes it before
    /// a newly constructed dispatcher is published. The test build's
    /// `trace_event!` macro calls this before its tracing macro, so no
    /// instrumentation callsite can register while the subscriber is
    /// unpublished; `Once` also makes every other event thread wait for
    /// publication and the follow-up interest rebuild.
    static INSTALL: Once = Once::new();

    /// Whether the dispatcher is published and the interest cache was rebuilt.
    ///
    /// While this is false, `max_level_hint` reports `OFF`. `Dispatch::new`
    /// applies that hint before `set_global_default` publishes the dispatcher,
    /// which keeps tracing calls that do not go through `trace_event!` out of
    /// the interest cache during the publication window. The rebuild after the
    /// store raises the level to `TRACE` last, once the subscriber is visible
    /// to every thread.
    static PUBLISHED: AtomicBool = AtomicBool::new(false);

    thread_local! {
        static CAPTURED: RefCell<Option<CapturedEvents>> = const { RefCell::new(None) };
    }

    #[derive(Clone, Default)]
    pub(crate) struct CapturedEvents(Arc<Mutex<String>>);

    impl CapturedEvents {
        pub(crate) fn text(&self) -> String {
            self.0.lock().unwrap_or_else(|err| err.into_inner()).clone()
        }
    }

    struct CaptureSubscriber;

    impl Subscriber for CaptureSubscriber {
        fn max_level_hint(&self) -> Option<LevelFilter> {
            if PUBLISHED.load(Ordering::Acquire) {
                Some(LevelFilter::TRACE)
            } else {
                Some(LevelFilter::OFF)
            }
        }

        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            CAPTURED
                .try_with(|slot| slot.borrow().is_some())
                .unwrap_or(false)
        }

        // Callsites are shared by every test thread, so their interest must
        // not depend on whether the thread that first reaches them is
        // currently capturing. `sometimes` defers that decision to
        // `enabled` on the thread that emits the event.
        fn register_callsite(&self, _metadata: &Metadata<'_>) -> Interest {
            Interest::sometimes()
        }

        fn new_span(&self, _span: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }

        fn record(&self, _span: &span::Id, _values: &span::Record<'_>) {}

        fn record_follows_from(&self, _span: &span::Id, _follows: &span::Id) {}

        fn event(&self, event: &Event<'_>) {
            let captured = CAPTURED
                .try_with(|slot| slot.borrow().clone())
                .ok()
                .flatten();
            let Some(events) = captured else {
                return;
            };
            let mut fields = CapturedFields::default();
            event.record(&mut fields);
            let mut text = events.0.lock().unwrap_or_else(|err| err.into_inner());
            text.push_str(event.metadata().name());
            text.push(' ');
            text.push_str(&fields.0);
            text.push('\n');
        }

        fn enter(&self, _span: &span::Id) {}

        fn exit(&self, _span: &span::Id) {}
    }

    #[derive(Default)]
    struct CapturedFields(String);

    impl Visit for CapturedFields {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push_str(field.name());
            self.0.push('=');
            self.0.push_str(value);
            self.0.push(' ');
        }

        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            self.0.push_str(field.name());
            self.0.push_str(&format!("={value:?} "));
        }
    }

    /// Publishes the process-wide subscriber and enables capture.
    ///
    /// Every test-build event calls this before entering `tracing`, so the
    /// event's callsite can only register after the dispatcher is visible.
    pub(crate) fn install() {
        INSTALL.call_once(|| {
            tracing::subscriber::set_global_default(CaptureSubscriber)
                .expect("tests must not install another global tracing subscriber");
            PUBLISHED.store(true, Ordering::Release);
            tracing::callsite::rebuild_interest_cache();
        });
    }

    /// Starts capturing events emitted on the current thread.
    ///
    /// The guard restores the previous thread-local capture when dropped, so
    /// callers stop observing events before reading [`CapturedEvents`].
    pub(crate) fn capture() -> (CapturedEvents, CaptureGuard) {
        install();

        let events = CapturedEvents::default();
        let previous = CAPTURED.with(|slot| slot.replace(Some(events.clone())));
        (events, CaptureGuard { previous })
    }

    pub(crate) struct CaptureGuard {
        previous: Option<CapturedEvents>,
    }

    impl Drop for CaptureGuard {
        fn drop(&mut self) {
            let previous = self.previous.take();
            let _ = CAPTURED.try_with(|slot| slot.replace(previous));
        }
    }
}
