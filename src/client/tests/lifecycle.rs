//! Pool reuse and identity-initialization tests.

use std::sync::Arc;
use std::time::Duration;

use crate::client::TestClock;
use crate::transport::Framing;

use super::fake::FakeHms;
use super::{builder, echo, framed_transport, write_once};

#[tokio::test]
async fn sequential_calls_reuse_one_clean_connection() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()]).build().expect("client");

    assert_eq!(echo(&client, "first").await.expect("first echo"), "first");
    assert_eq!(
        echo(&client, "second").await.expect("second echo"),
        "second"
    );

    assert_eq!(server.accepts(), 1);
    assert_eq!(server.echo_calls(), 2);
}

#[tokio::test]
async fn framed_calls_reuse_one_clean_connection() {
    let server = FakeHms::start(Framing::Framed).await;
    let client = builder(&[&server.uri()])
        .transport(framed_transport())
        .build()
        .expect("client");

    assert_eq!(echo(&client, "one").await.expect("first echo"), "one");
    assert_eq!(echo(&client, "two").await.expect("second echo"), "two");

    assert_eq!(server.accepts(), 1);
    assert_eq!(server.echo_calls(), 2);
}

#[tokio::test]
async fn set_ugi_runs_once_before_the_first_business_request() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .ugi("alice", ["group-b", "group-a"])
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert_eq!(echo(&client, "again").await.expect("echo"), "again");

    assert_eq!(server.accepts(), 1);
    assert_eq!(
        server.set_ugi_calls(),
        vec![(
            "alice".to_owned(),
            vec!["group-a".to_owned(), "group-b".to_owned()]
        )]
    );
}

#[tokio::test]
async fn set_ugi_failure_discards_the_connection_and_fails_over() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.reject_ugi(true);
    let secondary = FakeHms::start(Framing::Buffered).await;

    let client = builder(&[&primary.uri(), &secondary.uri()])
        .ugi("alice", Vec::<String>::new())
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");

    assert_eq!(primary.accepts(), 1);
    assert_eq!(primary.set_ugi_calls().len(), 1);
    assert_eq!(primary.echo_calls(), 0);
    assert_eq!(secondary.accepts(), 1);
    assert_eq!(secondary.set_ugi_calls().len(), 1);
    assert_eq!(secondary.echo_calls(), 1);
}

#[tokio::test]
async fn zero_idle_limit_opens_a_fresh_connection_per_request() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .max_idle_connections_per_endpoint(0)
        .build()
        .expect("client");

    assert_eq!(echo(&client, "one").await.expect("echo"), "one");
    assert_eq!(echo(&client, "two").await.expect("echo"), "two");

    assert_eq!(server.accepts(), 2);
}

#[tokio::test]
async fn request_deadline_discards_a_connection_with_an_unread_reply() {
    let server = FakeHms::start(Framing::Buffered).await;
    server.set_echo_delay(Duration::from_secs(30));
    let client = builder(&[&server.uri()])
        .attempt_timeout(Duration::from_millis(400))
        .build()
        .expect("client");

    let error = echo(&client, "late").await.expect_err("must time out");
    assert!(matches!(
        error.timeout_error(),
        Some(timeout) if timeout.stage() == crate::error::TimeoutStage::ReadReply
    ));

    server.set_echo_delay(Duration::ZERO);
    assert_eq!(echo(&client, "fresh").await.expect("fresh echo"), "fresh");
    assert_eq!(server.accepts(), 2);
}

#[tokio::test]
async fn idle_timeout_evicts_a_pooled_connection() {
    let server = FakeHms::start(Framing::Buffered).await;
    let clock = Arc::new(TestClock::new());
    let client = builder(&[&server.uri()])
        .idle_timeout(Some(Duration::from_secs(10)))
        .clock(clock.clone())
        .build()
        .expect("client");

    assert_eq!(echo(&client, "first").await.expect("first echo"), "first");
    clock.advance(Duration::from_secs(11));
    assert_eq!(
        echo(&client, "second").await.expect("second echo"),
        "second"
    );

    assert_eq!(server.accepts(), 2);
}

#[tokio::test]
async fn max_lifetime_retires_a_pooled_connection() {
    let server = FakeHms::start(Framing::Buffered).await;
    let clock = Arc::new(TestClock::new());
    let client = builder(&[&server.uri()])
        .max_lifetime(Some(Duration::from_secs(10)))
        .clock(clock.clone())
        .build()
        .expect("client");

    assert_eq!(echo(&client, "first").await.expect("first echo"), "first");
    clock.advance(Duration::from_secs(11));
    assert_eq!(
        echo(&client, "second").await.expect("second echo"),
        "second"
    );

    assert_eq!(server.accepts(), 2);
}

async fn assert_server_closed_idle_connection_is_evicted(framing: Framing) {
    let server = FakeHms::start(framing).await;
    server.close_after_reply(true);
    let mut builder = builder(&[&server.uri()]);
    if framing == Framing::Framed {
        builder = builder.transport(framed_transport());
    }
    let client = builder.build().expect("client");

    assert_eq!(echo(&client, "read").await.expect("read echo"), "read");
    server.wait_for_closed_connection().await;
    // Let the client observe the FIN that the fake server queued before it
    // signaled the close.
    tokio::task::yield_now().await;

    let endpoint = &client.endpoints()[0];
    let key = crate::client::pool::PoolKey::new(endpoint.clone(), client.inner.identity.clone());
    let mut connection = client
        .inner
        .pool
        .take(&key)
        .expect("the read must leave one idle connection");
    crate::test_support::exhaust_cooperative_budget().await;
    assert!(
        !connection.is_reusable(),
        "the liveness probe must observe EOF with no cooperative budget"
    );
    client.inner.pool.put(connection);

    write_once(&client, "mutation")
        .await
        .expect("a mutating RPC must use a fresh connection");

    assert_eq!(server.accepts(), 2);
    assert_eq!(server.echo_calls(), 1);
    assert_eq!(server.write_calls(), 1);
}

#[tokio::test]
async fn server_closed_buffered_idle_connection_is_evicted_before_a_mutating_request() {
    assert_server_closed_idle_connection_is_evicted(Framing::Buffered).await;
}

#[tokio::test]
async fn server_closed_framed_idle_connection_is_evicted_before_a_mutating_request() {
    assert_server_closed_idle_connection_is_evicted(Framing::Framed).await;
}

#[tokio::test]
async fn max_connections_per_endpoint_bounds_concurrent_connections() {
    let server = FakeHms::start(Framing::Buffered).await;
    server.set_echo_delay(Duration::from_millis(50));
    let client = builder(&[&server.uri()])
        .max_idle_connections_per_endpoint(1)
        .max_connections_per_endpoint(1)
        .build()
        .expect("client");

    let barrier = Arc::new(tokio::sync::Barrier::new(4));
    let mut tasks = Vec::new();
    for index in 0..4 {
        let client = client.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            echo(&client, &format!("echo-{index}")).await
        }));
    }
    for task in tasks {
        task.await.expect("task").expect("echo");
    }

    assert_eq!(server.accepts(), 1);
    assert_eq!(server.max_active_connections(), 1);
}

#[tokio::test]
async fn checkout_deadline_is_enforced_after_waiting_for_a_permit() {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Waker};

    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .max_connections_per_endpoint(1)
        .connect_timeout(Duration::from_millis(10))
        .build()
        .expect("client");
    let endpoint = &client.endpoints()[0];
    let holder = client.acquire(endpoint, None).await.expect("holder");
    let mut request = pin!(write_once(&client, "after checkout deadline"));
    assert!(
        request
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    tokio::time::sleep(Duration::from_millis(25)).await;
    client.inner.pool.put(holder);

    let error = request
        .await
        .expect_err("the expired setup deadline must stop the request");
    assert!(error.is_timeout());
    assert_eq!(server.write_calls(), 0);
}

#[tokio::test]
async fn permit_survives_cancelling_waiter_and_holder() {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Waker};

    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .max_connections_per_endpoint(1)
        .build()
        .expect("client");
    let hang_reached = server.hang_notified();
    let holder = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .execute::<super::models::TestArgs, super::models::VoidResult>(
                    "hang",
                    &super::models::args("held"),
                    crate::client::RpcSemantics::Mutating,
                )
                .await
        }
    });
    hang_reached.await;
    {
        let mut waiter = pin!(echo(&client, "waiter"));
        assert!(
            waiter
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    holder.abort();
    assert!(holder.await.unwrap_err().is_cancelled());
    assert_eq!(echo(&client, "fresh").await.expect("fresh echo"), "fresh");
    assert_eq!(server.accepts(), 2);
}

#[cfg(feature = "tracing")]
mod observability {
    use std::sync::Arc;
    use std::time::Duration;

    use crate::client::TestClock;
    use crate::observe::test_support::capture;
    use crate::transport::Framing;

    use super::super::fake::FakeHms;
    use super::super::{builder, echo, write_once};

    fn events_with<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
        text.lines().filter(|line| line.contains(name)).collect()
    }

    #[tokio::test]
    async fn reuse_and_dial_events_match_the_actual_pool_lifecycle() {
        let server = FakeHms::start(Framing::Buffered).await;
        let client = builder(&[&server.uri()]).build().expect("client");

        let (events, guard) = capture();
        assert_eq!(echo(&client, "one").await.expect("first echo"), "one");
        assert_eq!(echo(&client, "two").await.expect("second echo"), "two");
        drop(guard);

        let text = events.text();
        assert_eq!(server.accepts(), 1);
        assert_eq!(
            events_with(&text, "hms.connection.dialed").len(),
            1,
            "{text}"
        );
        assert_eq!(
            events_with(&text, "hms.connection.reused").len(),
            1,
            "{text}"
        );
        assert!(events_with(&text, "hms.pool.evicted").is_empty(), "{text}");
    }

    #[tokio::test]
    async fn idle_timeout_eviction_is_reported_before_the_next_dial() {
        let server = FakeHms::start(Framing::Buffered).await;
        let clock = Arc::new(TestClock::new());
        let client = builder(&[&server.uri()])
            .idle_timeout(Some(Duration::from_secs(10)))
            .clock(clock.clone())
            .build()
            .expect("client");

        let (events, guard) = capture();
        assert_eq!(echo(&client, "one").await.expect("first echo"), "one");
        clock.advance(Duration::from_secs(11));
        assert_eq!(echo(&client, "two").await.expect("second echo"), "two");
        drop(guard);

        let text = events.text();
        assert_eq!(server.accepts(), 2);
        assert_eq!(
            events_with(&text, "hms.connection.dialed").len(),
            2,
            "{text}"
        );
        assert_eq!(
            events_with(&text, "hms.connection.reused").len(),
            0,
            "{text}"
        );
        let evicted = events_with(&text, "hms.pool.evicted");
        assert_eq!(evicted.len(), 1, "{text}");
        assert!(evicted[0].contains("reason=idle_timeout"), "{text}");
    }

    #[tokio::test]
    async fn max_lifetime_eviction_is_reported_before_the_next_dial() {
        let server = FakeHms::start(Framing::Buffered).await;
        let clock = Arc::new(TestClock::new());
        let client = builder(&[&server.uri()])
            .max_lifetime(Some(Duration::from_secs(10)))
            .clock(clock.clone())
            .build()
            .expect("client");

        let (events, guard) = capture();
        assert_eq!(echo(&client, "one").await.expect("first echo"), "one");
        clock.advance(Duration::from_secs(11));
        assert_eq!(echo(&client, "two").await.expect("second echo"), "two");
        drop(guard);

        let text = events.text();
        assert_eq!(server.accepts(), 2);
        assert_eq!(
            events_with(&text, "hms.connection.dialed").len(),
            2,
            "{text}"
        );
        assert_eq!(
            events_with(&text, "hms.connection.reused").len(),
            0,
            "{text}"
        );
        let evicted = events_with(&text, "hms.pool.evicted");
        assert_eq!(evicted.len(), 1, "{text}");
        assert!(evicted[0].contains("reason=max_lifetime"), "{text}");
    }

    #[tokio::test]
    async fn stale_eviction_is_reported_before_a_mutating_dial() {
        let server = FakeHms::start(Framing::Buffered).await;
        server.close_after_reply(true);
        let client = builder(&[&server.uri()]).build().expect("client");

        let (events, guard) = capture();
        assert_eq!(echo(&client, "read").await.expect("read echo"), "read");
        server.wait_for_closed_connection().await;
        tokio::task::yield_now().await;
        write_once(&client, "mutation")
            .await
            .expect("mutating RPC must use a fresh connection");
        drop(guard);

        let text = events.text();
        assert_eq!(server.accepts(), 2);
        assert_eq!(server.write_calls(), 1);
        assert_eq!(
            events_with(&text, "hms.connection.dialed").len(),
            2,
            "{text}"
        );
        assert_eq!(
            events_with(&text, "hms.connection.reused").len(),
            0,
            "{text}"
        );
        let evicted = events_with(&text, "hms.pool.evicted");
        assert_eq!(evicted.len(), 1, "{text}");
        assert!(evicted[0].contains("reason=stale"), "{text}");
    }
}
