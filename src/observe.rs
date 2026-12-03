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

#[cfg(feature = "tracing")]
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
    use std::fmt;
    use std::sync::{Arc, Mutex};

    use tracing::field::{Field, Visit};
    use tracing::span;
    use tracing::{Event, Metadata, Subscriber};

    #[derive(Clone, Default)]
    pub(crate) struct CapturedEvents(Arc<Mutex<String>>);

    impl CapturedEvents {
        pub(crate) fn text(&self) -> String {
            self.0.lock().unwrap_or_else(|err| err.into_inner()).clone()
        }
    }

    struct CaptureSubscriber {
        events: CapturedEvents,
    }

    impl Subscriber for CaptureSubscriber {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }

        fn record(&self, _span: &span::Id, _values: &span::Record<'_>) {}

        fn record_follows_from(&self, _span: &span::Id, _follows: &span::Id) {}

        fn event(&self, event: &Event<'_>) {
            let mut fields = CapturedFields::default();
            event.record(&mut fields);
            let mut text = self.events.0.lock().unwrap_or_else(|err| err.into_inner());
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

    /// Installs a capturing subscriber on the current thread.
    pub(crate) fn capture() -> (CapturedEvents, tracing::subscriber::DefaultGuard) {
        let events = CapturedEvents::default();
        let subscriber = CaptureSubscriber {
            events: events.clone(),
        };
        let guard = tracing::subscriber::set_default(subscriber);
        (events, guard)
    }
}
