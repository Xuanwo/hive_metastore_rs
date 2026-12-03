#![no_main]

use std::str::FromStr;

use hive_metastore::Endpoint;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = Endpoint::from_str(text);
        hive_metastore::internals::fuzz_endpoint_list(text);
    }

    // The Kerberos hook takes template, host, and optional default realm.
    // NUL-separated fields let one byte slice exercise all three inputs.
    let mut fields = data.splitn(3, |byte| *byte == 0);
    let Some(template) = fields.next().and_then(|field| std::str::from_utf8(field).ok()) else {
        return;
    };
    let host = fields
        .next()
        .and_then(|field| std::str::from_utf8(field).ok())
        .unwrap_or("");
    let realm = fields
        .next()
        .and_then(|field| std::str::from_utf8(field).ok());
    let _ = hive_metastore_kerberos::internal::resolve_service(template, host, realm);
});
