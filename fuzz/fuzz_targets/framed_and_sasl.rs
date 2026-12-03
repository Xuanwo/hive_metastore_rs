#![no_main]

use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use tokio::runtime::{Builder, Runtime};

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        Builder::new_current_thread()
            .build()
            .expect("build the fuzz runtime")
    })
}

fuzz_target!(|data: &[u8]| {
    runtime().block_on(async {
        // Valid fixed-shape conformance runs before the arbitrary parser checks.
        hive_metastore::internals::conformance_sasl_records(data).await;
        hive_metastore::internals::fuzz_framed_stream(data).await;
        hive_metastore::internals::fuzz_sasl_handshake(data).await;
    });
});
