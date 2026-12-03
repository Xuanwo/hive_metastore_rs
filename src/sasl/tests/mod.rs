mod blocking;
mod fixture;
mod framing;
mod handshake;
#[cfg(feature = "tracing")]
mod observability;
mod plain;
mod support;

#[test]
fn transport_and_config_are_sendable_for_connection_pools() {
    fn assert_send<T: Send>() {}
    fn assert_send_sync<T: Send + Sync>() {}

    assert_send::<crate::sasl::SaslTransport>();
    assert_send_sync::<crate::sasl::SaslConfig>();
}

#[test]
fn directional_limits_have_a_stable_display_for_pool_keys() {
    let limits = crate::sasl::SaslLimits::new(1, 2, 3, 4);
    assert_eq!(
        limits.to_string(),
        "out-plaintext=1 out-protected=2 in-wire=3 in-plaintext=4"
    );
}

#[test]
fn session_context_exposes_the_host_and_qop_policy() {
    use crate::sasl::{Qop, QopPolicy, SaslSessionContext};

    let context = SaslSessionContext::new("hms.example.com", QopPolicy::AtLeast(Qop::AuthInt));
    assert_eq!(context.host(), "hms.example.com");
    assert_eq!(context.qop_policy(), QopPolicy::AtLeast(Qop::AuthInt));
}

#[test]
fn validate_config_receives_the_configured_qop_policy() {
    use std::sync::{Arc, Mutex};

    use crate::error::Error;
    use crate::sasl::{
        Qop, QopPolicy, SaslConfig, SaslMechanismFactory, SaslSession, SaslSessionContext,
    };

    struct Recorder(Arc<Mutex<Option<QopPolicy>>>);

    impl SaslMechanismFactory for Recorder {
        fn mechanism_name(&self) -> &str {
            "MOCK"
        }

        fn validate_config(&self, qop_policy: QopPolicy) -> Result<(), Error> {
            *self.0.lock().unwrap() = Some(qop_policy);
            Ok(())
        }

        fn create_session(
            &self,
            _ctx: &SaslSessionContext<'_>,
        ) -> Result<Box<dyn SaslSession>, Error> {
            unreachable!("validation must not create a session")
        }
    }

    let seen = Arc::new(Mutex::new(None));
    let policy = QopPolicy::AtLeast(Qop::AuthConf);
    let config = SaslConfig::new(Recorder(seen.clone())).with_qop_policy(policy);
    config
        .validate()
        .expect("the recorder accepts every policy");
    assert_eq!(*seen.lock().unwrap(), Some(policy));
}

#[test]
fn max_blocking_tasks_is_clamped_to_semaphore_bounds() {
    use tokio::sync::Semaphore;

    use crate::sasl::{PlainMechanism, SaslConfig};

    let config = SaslConfig::new(PlainMechanism::new("alice", "secret"));
    assert_eq!(
        config
            .clone()
            .with_max_blocking_tasks(0)
            .max_blocking_tasks(),
        1
    );
    assert_eq!(
        config
            .clone()
            .with_max_blocking_tasks(Semaphore::MAX_PERMITS + 1)
            .max_blocking_tasks(),
        Semaphore::MAX_PERMITS
    );
    assert_eq!(
        config
            .with_max_blocking_tasks(usize::MAX)
            .max_blocking_tasks(),
        Semaphore::MAX_PERMITS
    );
}
