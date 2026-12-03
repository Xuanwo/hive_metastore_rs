//! HMS endpoint parsing for single and multi-URI configurations.

use std::fmt;
use std::str::FromStr;

use crate::error::{ConfigError, Error};

/// The default Hive Metastore Thrift port.
const DEFAULT_PORT: u16 = 9083;

/// One Hive Metastore Thrift endpoint.
///
/// The host is stored without IPv6 brackets. Use [`Endpoint::authority`] when a
/// `host:port` string is needed, and [`Endpoint::host`] for TLS SNI or Kerberos
/// `_HOST` substitution.
///
/// With the `serde` feature, the JSON representation is `{"host": "...",
/// "port": 9083}`. Deserialization goes through [`Endpoint::new`], so a
/// serialized endpoint cannot bypass host normalization or the non-zero port
/// rule.
///
/// ```
/// use hive_metastore::Endpoint;
///
/// let endpoint: Endpoint = "thrift://hms-a:9084".parse()?;
/// assert_eq!(endpoint.host(), "hms-a");
/// assert_eq!(endpoint.port(), 9084);
///
/// let endpoint: Endpoint = "thrift://hms-b".parse()?;
/// assert_eq!(endpoint.port(), 9083);
/// # Ok::<(), hive_metastore::Error>(())
/// ```
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(
    feature = "serde",
    derive(::serde::Serialize, ::serde::Deserialize),
    serde(try_from = "EndpointRepr")
)]
pub struct Endpoint {
    host: String,
    port: u16,
}

impl Endpoint {
    /// Creates an endpoint from an unbracketed host and port.
    ///
    /// Brackets around an IPv6 literal are accepted and removed.
    ///
    /// ```
    /// use hive_metastore::Endpoint;
    ///
    /// let endpoint = Endpoint::new("[::1]", 19083)?;
    /// assert_eq!(endpoint.host(), "::1");
    /// assert_eq!(endpoint.authority(), "[::1]:19083");
    ///
    /// let error = Endpoint::new("metastore", 0).unwrap_err();
    /// assert!(error.is_config());
    /// # Ok::<(), hive_metastore::Error>(())
    /// ```
    pub fn new(host: impl Into<String>, port: u16) -> Result<Self, Error> {
        let host = normalize_host(&host.into())?;
        if port == 0 {
            return Err(invalid_endpoint(
                format!("{host}:{port}"),
                "port must be greater than zero",
            ));
        }
        Ok(Self { host, port })
    }

    /// Returns the host without IPv6 brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Returns the TCP port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns `host:port`, bracketing IPv6 literals.
    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Parses a comma-separated HMS URI list.
    ///
    /// Duplicate endpoints are removed while preserving the first occurrence.
    pub(crate) fn parse_list(value: &str) -> Result<Vec<Self>, Error> {
        if value.trim().is_empty() {
            return Err(Error::from(ConfigError::NoEndpoints));
        }

        let mut endpoints = Vec::new();
        for part in value.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err(invalid_endpoint(value, "empty endpoint in the URI list"));
            }
            let endpoint: Endpoint = part.parse()?;
            if !endpoints.contains(&endpoint) {
                endpoints.push(endpoint);
            }
        }
        Ok(endpoints)
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "thrift://{}", self.authority())
    }
}

impl FromStr for Endpoint {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let value = value.trim();
        let Some((scheme, authority)) = value.split_once("://") else {
            return Err(invalid_endpoint(value, "expected a thrift:// URI"));
        };
        if !scheme.eq_ignore_ascii_case("thrift") {
            return Err(invalid_endpoint(
                value,
                "only the thrift:// scheme is supported",
            ));
        }
        if authority.is_empty() {
            return Err(invalid_endpoint(value, "the URI has no authority"));
        }
        if authority.contains(['/', '?', '#', '@']) {
            return Err(invalid_endpoint(
                value,
                "the URI authority must be a bare host and port",
            ));
        }

        let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
            let Some((host, after)) = rest.split_once(']') else {
                return Err(invalid_endpoint(value, "unterminated IPv6 address"));
            };
            let port = match after {
                "" => DEFAULT_PORT,
                after => {
                    let Some(port) = after.strip_prefix(':') else {
                        return Err(invalid_endpoint(
                            value,
                            "expected a port after the IPv6 address",
                        ));
                    };
                    parse_port(port).map_err(|reason| invalid_endpoint(value, reason))?
                }
            };
            (host, port)
        } else if let Some((host, port)) = authority.rsplit_once(':') {
            if host.contains(':') {
                return Err(invalid_endpoint(
                    value,
                    "IPv6 addresses must be enclosed in brackets",
                ));
            }
            (
                host,
                parse_port(port).map_err(|reason| invalid_endpoint(value, reason))?,
            )
        } else {
            (authority, DEFAULT_PORT)
        };

        Self::new(host, port).map_err(|_| invalid_endpoint(value, "invalid host or port"))
    }
}

/// Serde transport for [`Endpoint`] that validates through [`Endpoint::new`].
#[cfg(feature = "serde")]
#[derive(::serde::Deserialize)]
#[serde(rename = "Endpoint")]
struct EndpointRepr {
    host: String,
    port: u16,
}

#[cfg(feature = "serde")]
impl TryFrom<EndpointRepr> for Endpoint {
    type Error = Error;

    fn try_from(value: EndpointRepr) -> Result<Self, Self::Error> {
        Self::new(value.host, value.port)
    }
}

fn parse_port(value: &str) -> Result<u16, &'static str> {
    if value.is_empty() {
        return Err("the port is empty");
    }
    let port: u16 = value.parse().map_err(|_| "the port is not a valid u16")?;
    if port == 0 {
        return Err("port must be greater than zero");
    }
    Ok(port)
}

fn normalize_host(host: &str) -> Result<String, Error> {
    let host = host.trim();
    let host = if host.starts_with('[') && host.ends_with(']') {
        &host[1..host.len() - 1]
    } else {
        host
    };
    if host.is_empty() {
        return Err(invalid_endpoint(host, "the host is empty"));
    }
    if host
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '@' | '[' | ']'))
    {
        return Err(invalid_endpoint(
            host,
            "the host contains characters that are not valid in an authority",
        ));
    }
    Ok(host.to_owned())
}

fn invalid_endpoint(uri: impl Into<String>, reason: impl Into<String>) -> Error {
    Error::from(ConfigError::InvalidEndpoint {
        uri: uri.into(),
        reason: reason.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_csv_uris_and_trims_whitespace() {
        let endpoints =
            Endpoint::parse_list("thrift://h1:9083, thrift://h2:9084").expect("valid list");
        assert_eq!(endpoints.len(), 2);
        assert_eq!(endpoints[0].host(), "h1");
        assert_eq!(endpoints[0].port(), 9083);
        assert_eq!(endpoints[1].host(), "h2");
        assert_eq!(endpoints[1].port(), 9084);
    }

    #[test]
    fn uses_the_default_port_when_omitted() {
        let endpoint: Endpoint = "thrift://metastore".parse().expect("valid endpoint");
        assert_eq!(endpoint.port(), 9083);
        assert_eq!(endpoint.to_string(), "thrift://metastore:9083");
    }

    #[test]
    fn parses_bracketed_ipv6_and_round_trips() {
        let endpoint: Endpoint = "thrift://[::1]:19083".parse().expect("valid endpoint");
        assert_eq!(endpoint.host(), "::1");
        assert_eq!(endpoint.port(), 19083);
        assert_eq!(endpoint.authority(), "[::1]:19083");
        assert_eq!(endpoint.to_string(), "thrift://[::1]:19083");
    }

    #[test]
    fn removes_duplicate_endpoints_preserving_order() {
        let endpoints =
            Endpoint::parse_list("thrift://a:1,thrift://b:2,thrift://a:1").expect("valid list");
        assert_eq!(endpoints.len(), 2);
        assert_eq!(endpoints[0].host(), "a");
        assert_eq!(endpoints[1].host(), "b");
    }

    #[test]
    fn rejects_empty_lists_and_empty_segments() {
        assert!(matches!(
            Endpoint::parse_list("  "),
            Err(error) if matches!(error.config_error(), Some(ConfigError::NoEndpoints))
        ));
        assert!(matches!(
            Endpoint::parse_list("thrift://a:1, ,thrift://b:2"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidEndpoint { .. }))
        ));
    }

    #[test]
    fn rejects_invalid_uris() {
        for value in [
            "http://metastore:9083",
            "thrift://",
            "thrift://host:0",
            "thrift://host:not-a-port",
            "thrift://host:9083/path",
            "thrift://user@host:9083",
            "thrift://::1:9083",
            "thrift://[::1:9083",
        ] {
            assert!(
                matches!(
                    value.parse::<Endpoint>(),
                    Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidEndpoint { .. }))
                ),
                "{value} should be rejected"
            );
        }
    }
}
