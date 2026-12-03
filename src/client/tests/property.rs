use std::str::FromStr;

use quickcheck::{Arbitrary, Gen};

use crate::client::Endpoint;

#[derive(Clone, Debug)]
struct EndpointText(String);

impl Arbitrary for EndpointText {
    fn arbitrary(g: &mut Gen) -> Self {
        let mut value = String::arbitrary(g);
        if value.chars().count() > 64 {
            value = value.chars().take(64).collect();
        }
        Self(value)
    }
}

#[derive(Clone, Debug)]
struct GeneratedEndpointList {
    text: String,
    expected: Vec<Endpoint>,
}

fn endpoint_host(g: &mut Gen) -> String {
    if bool::arbitrary(g) {
        return (*g
            .choose(&["::1", "2001:db8::1", "127.0.0.1", "HMS.Example.COM"])
            .expect("choose a fixed host"))
        .to_owned();
    }
    let host: String = String::arbitrary(g)
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
        .take(24)
        .collect();
    if host.is_empty() {
        "hms".to_owned()
    } else {
        host
    }
}

impl Arbitrary for GeneratedEndpointList {
    fn arbitrary(g: &mut Gen) -> Self {
        let count = *g
            .choose(&[1usize, 2, 3, 4])
            .expect("choose an endpoint count");
        let endpoints: Vec<Endpoint> = (0..count)
            .map(|_| {
                let host = endpoint_host(g);
                let port = *g
                    .choose(&[1u16, 9083, 19083, u16::MAX])
                    .expect("choose a port");
                Endpoint::new(host, port).expect("generated hosts are valid")
            })
            .collect();
        let mut expected = Vec::new();
        for endpoint in &endpoints {
            if !expected.contains(endpoint) {
                expected.push(endpoint.clone());
            }
        }

        let mut parts: Vec<String> = endpoints
            .iter()
            .map(|endpoint| {
                let scheme = *g
                    .choose(&["thrift", "Thrift", "THRIFT"])
                    .expect("choose a scheme");
                format!(" {scheme}://{} ", endpoint.authority())
            })
            .collect();
        if let Some(part) = parts.first().cloned() {
            parts.push(part);
        }

        Self {
            text: parts.join(","),
            expected,
        }
    }
}

#[test]
fn endpoint_parser_roundtrips_every_accepted_value() {
    fn property(input: EndpointText) -> bool {
        match Endpoint::from_str(&input.0) {
            Ok(endpoint) => endpoint
                .to_string()
                .parse::<Endpoint>()
                .is_ok_and(|roundtrip| roundtrip == endpoint),
            Err(_) => true,
        }
    }

    quickcheck::quickcheck(property as fn(EndpointText) -> bool);
}

#[test]
fn endpoint_list_parser_never_panics_and_keeps_unique_endpoints() {
    fn property(input: EndpointText) -> bool {
        let Ok(endpoints) = Endpoint::parse_list(&input.0) else {
            return true;
        };
        if endpoints.is_empty() {
            return false;
        }
        let mut unique = endpoints.clone();
        unique.sort();
        unique.dedup();
        unique.len() == endpoints.len()
            && endpoints.iter().all(|endpoint| {
                endpoint
                    .to_string()
                    .parse::<Endpoint>()
                    .is_ok_and(|roundtrip| roundtrip == *endpoint)
            })
    }

    quickcheck::quickcheck(property as fn(EndpointText) -> bool);
}

#[test]
fn generated_endpoint_lists_parse_and_drop_only_duplicate_entries() {
    fn property(input: GeneratedEndpointList) -> bool {
        let Ok(parsed) = Endpoint::parse_list(&input.text) else {
            return false;
        };
        parsed == input.expected
            && parsed.iter().all(|endpoint| {
                endpoint
                    .to_string()
                    .parse::<Endpoint>()
                    .is_ok_and(|roundtrip| roundtrip == *endpoint)
            })
    }

    quickcheck::quickcheck(property as fn(GeneratedEndpointList) -> bool);
}
