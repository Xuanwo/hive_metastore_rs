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
