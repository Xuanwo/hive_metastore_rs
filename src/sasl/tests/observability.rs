//! Tracing feature tests.
//!
//! These tests assert that the opt-in instrumentation emits operational events
//! and never includes PLAIN credentials.

use std::fmt;
use std::sync::{Arc, Mutex};

use tokio::io::duplex;
use tracing::field::{Field, Visit};
use tracing::span;
use tracing::{Event, Metadata, Subscriber};

use super::support::*;
use crate::sasl::{LinkSecurity, PlainMechanism, SaslConfig, SaslTransport};

#[derive(Clone, Default)]
struct CapturedEvents(Arc<Mutex<String>>);

impl CapturedEvents {
    fn text(&self) -> String {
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

fn capture() -> (CapturedEvents, tracing::subscriber::DefaultGuard) {
    let events = CapturedEvents::default();
    let subscriber = CaptureSubscriber {
        events: events.clone(),
    };
    let guard = tracing::subscriber::set_default(subscriber);
    (events, guard)
}

#[tokio::test]
async fn successful_plain_handshake_is_logged_without_the_credential() {
    const CREDENTIAL: &str = "tracing-must-not-leak-this";
    let (events, guard) = capture();

    let (client_io, mut server) = duplex(64 * 1024);
    let config = SaslConfig::new(
        PlainMechanism::new("alice", CREDENTIAL).with_allow_plaintext_credentials(true),
    );

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "PLAIN").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, format!("\0alice\0{CREDENTIAL}").as_bytes());
        write_handshake_message(&mut server, COMPLETE, b"").await;
    });

    let _transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    drop(guard);
    server_task.await.unwrap();

    let text = events.text();
    assert!(text.contains("hms.sasl.handshake"), "events: {text}");
    assert!(text.contains("PLAIN"), "events: {text}");
    assert!(
        !text.contains(CREDENTIAL),
        "events leaked the credential: {text}"
    );
}

#[tokio::test]
async fn failed_plain_handshake_is_logged_without_the_credential() {
    const CREDENTIAL: &str = "tracing-must-not-leak-this";
    let (events, guard) = capture();

    let (client_io, mut server) = duplex(64 * 1024);
    let config = SaslConfig::new(
        PlainMechanism::new("alice", CREDENTIAL).with_allow_plaintext_credentials(true),
    );

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "PLAIN").await;
        read_handshake_message(&mut server).await;
        write_handshake_message(&mut server, ERROR, b"rejected").await;
    });

    let result = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await;
    drop(guard);
    server_task.await.unwrap();
    assert!(result.is_err());

    let text = events.text();
    assert!(text.contains("hms.sasl.handshake"), "events: {text}");
    assert!(text.contains("failed"), "events: {text}");
    assert!(
        !text.contains(CREDENTIAL),
        "events leaked the credential: {text}"
    );
}
