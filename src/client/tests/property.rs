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
