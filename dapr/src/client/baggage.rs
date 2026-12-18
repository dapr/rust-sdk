//! W3C [Baggage](https://www.w3.org/TR/baggage/) support.
//!
//! Baggage is a set of user-defined key/value pairs that travels with a
//! request across service boundaries, next to the W3C trace context. Dapr
//! forwards the `baggage` header (HTTP) / metadata entry (gRPC) it receives
//! to the target app.
//!
//! This module holds the encoding and decoding helpers shared by the gRPC
//! client and the HTTP helpers in [`crate::server`]:
//!
//! - [`encode_baggage`] / [`decode_baggage`] convert between key/value pairs
//!   and the `baggage` header value, percent-encoding values as the spec
//!   requires.
//! - [`scope`] attaches baggage to the gRPC calls made inside one future,
//!   overriding the client-wide baggage set with
//!   [`ClientOptions::with_baggage`](crate::client::ClientOptions::with_baggage).

#![warn(missing_docs)]

use std::future::Future;

use tonic::metadata::{Ascii, MetadataValue};

use crate::error::Error;

/// Maximum number of list-members a baggage string may contain
/// (W3C Baggage, section "Limits").
pub const MAX_BAGGAGE_MEMBERS: usize = 64;

/// Maximum size in bytes of an encoded baggage string
/// (W3C Baggage, section "Limits").
pub const MAX_BAGGAGE_BYTES: usize = 8192;

tokio::task_local! {
    static SCOPED_BAGGAGE: MetadataValue<Ascii>;
}

/// Encode key/value pairs as a W3C `baggage` header value
/// (`key1=value1,key2=value2`).
///
/// Values are percent-encoded: every byte outside the spec's `baggage-octet`
/// range, and `%` itself, becomes `%XX`. An empty input yields an empty
/// string.
///
/// # Errors
///
/// Returns [`Error::InvalidBaggage`] when a key is empty or is not a valid
/// HTTP token (RFC 7230 `tchar`s only), or when the result would exceed
/// [`MAX_BAGGAGE_MEMBERS`] entries or [`MAX_BAGGAGE_BYTES`] bytes. The
/// message names the offending key, or the limit that was exceeded.
///
/// # Examples
///
/// ```
/// use dapr::client::baggage::encode_baggage;
///
/// let header = encode_baggage([("userId", "alice"), ("region", "eu west")]).unwrap();
/// assert_eq!(header, "userId=alice,region=eu%20west");
///
/// // Keys must be HTTP tokens.
/// assert!(encode_baggage([("bad key", "v")]).is_err());
/// ```
pub fn encode_baggage<I, K, V>(entries: I) -> Result<String, Error>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
{
    let mut out = String::new();
    for (count, (key, value)) in entries.into_iter().enumerate() {
        let key = key.as_ref();
        if count >= MAX_BAGGAGE_MEMBERS {
            return Err(Error::InvalidBaggage(format!(
                "too many baggage entries: more than {MAX_BAGGAGE_MEMBERS} (W3C limit)"
            )));
        }
        if key.is_empty() {
            return Err(Error::InvalidBaggage(format!(
                "baggage entry {count} has an empty key"
            )));
        }
        if !key.bytes().all(is_tchar) {
            return Err(Error::InvalidBaggage(format!(
                "baggage key {key:?} is not a valid HTTP token \
                 (allowed: ASCII letters, digits and !#$%&'*+-.^_`|~)"
            )));
        }
        if count > 0 {
            out.push(',');
        }
        out.push_str(key);
        out.push('=');
        percent_encode_into(value.as_ref(), &mut out);
    }
    if out.len() > MAX_BAGGAGE_BYTES {
        return Err(Error::InvalidBaggage(format!(
            "encoded baggage is {} bytes, over the {MAX_BAGGAGE_BYTES}-byte W3C limit",
            out.len()
        )));
    }
    Ok(out)
}

/// Decode a W3C `baggage` header value into key/value pairs.
///
/// Values are percent-decoded (invalid UTF-8 is replaced with U+FFFD).
/// Properties (`;prop`) are ignored, and malformed list-members are skipped
/// rather than failing the whole header, so a single bad entry from an
/// upstream service does not drop the rest.
///
/// # Examples
///
/// ```
/// use dapr::client::baggage::decode_baggage;
///
/// let pairs = decode_baggage("userId=alice, region = eu%20west;ttl=60");
/// assert_eq!(
///     pairs,
///     vec![
///         ("userId".to_string(), "alice".to_string()),
///         ("region".to_string(), "eu west".to_string()),
///     ]
/// );
/// ```
pub fn decode_baggage(header: &str) -> Vec<(String, String)> {
    header
        .split(',')
        .filter_map(|member| {
            // Drop properties; only the leading key=value is kept.
            let kv = member.split(';').next()?;
            let (key, value) = kv.split_once('=')?;
            let key = key.trim_matches(is_ows);
            if key.is_empty() || !key.bytes().all(is_tchar) {
                return None;
            }
            Some((key.to_string(), percent_decode(value.trim_matches(is_ows))))
        })
        .collect()
}

/// Run `fut` with the given baggage attached to every gRPC call it makes
/// through a [`crate::Client`] built with [`crate::Client::new`] /
/// [`crate::Client::from_options`].
///
/// Scoped baggage replaces (it is not merged with) the client-wide baggage
/// from [`ClientOptions::with_baggage`](crate::client::ClientOptions::with_baggage)
/// for the duration of `fut`. A `baggage` entry already present on a raw
/// [`tonic::Request`] takes precedence over both. An empty `entries` leaves
/// the client-wide baggage in effect.
///
/// # Errors
///
/// Returns the same errors as [`encode_baggage`]. Validation happens before
/// `fut` is polled.
///
/// # Examples
///
/// ```no_run
/// # async fn run() -> Result<(), dapr::error::Error> {
/// use dapr::client::baggage;
///
/// let mut client = dapr::Client::new().await?;
/// let state = baggage::scope([("userId", "alice")], async {
///     client.get_state("statestore", "key", None).await
/// })?
/// .await?;
/// # let _ = state;
/// # Ok(())
/// # }
/// ```
pub fn scope<I, K, V, F>(entries: I, fut: F) -> Result<impl Future<Output = F::Output>, Error>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
    F: Future,
{
    let value = to_metadata_value(entries)?;
    Ok(async move {
        match value {
            Some(value) => SCOPED_BAGGAGE.scope(value, fut).await,
            None => fut.await,
        }
    })
}

/// Baggage set by an enclosing [`scope`], if any.
pub(crate) fn scoped_baggage() -> Option<MetadataValue<Ascii>> {
    SCOPED_BAGGAGE.try_with(Clone::clone).ok()
}

/// Encode `entries` as a metadata value; `None` when there are no entries.
pub(crate) fn to_metadata_value<I, K, V>(entries: I) -> Result<Option<MetadataValue<Ascii>>, Error>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
{
    let encoded = encode_baggage(entries)?;
    if encoded.is_empty() {
        return Ok(None);
    }
    Ok(Some(encoded.parse()?))
}

/// RFC 7230 `tchar`, the character set allowed in a baggage key.
fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// W3C `baggage-octet`: printable ASCII except space, `"`, `,`, `;` and `\`.
fn is_baggage_octet(b: u8) -> bool {
    matches!(b, 0x21 | 0x23..=0x2B | 0x2D..=0x3A | 0x3C..=0x5B | 0x5D..=0x7E)
}

fn is_ows(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn percent_encode_into(value: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for b in value.bytes() {
        if is_baggage_octet(b) && b != b'%' {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 0x0F)] as char);
        }
    }
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(&[hi, lo]) = bytes.get(i + 1..i + 3)
            && let (Some(hi), Some(lo)) = (hex_value(hi), hex_value(lo))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(b: u8) -> Option<u8> {
    char::from(b).to_digit(16).map(|d| d as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_empty_is_empty() {
        let none: [(&str, &str); 0] = [];
        assert_eq!(encode_baggage(none).unwrap(), "");
        assert!(to_metadata_value(none).unwrap().is_none());
    }

    #[test]
    fn encode_percent_encodes_values() {
        let header = encode_baggage([("k", "a b,c;d\"e\\f%g=h"), ("utf8", "café")]).unwrap();
        assert_eq!(header, "k=a%20b%2Cc%3Bd%22e%5Cf%25g=h,utf8=caf%C3%A9");
    }

    fn baggage_error(result: Result<String, Error>) -> String {
        match result {
            Err(Error::InvalidBaggage(msg)) => msg,
            other => panic!("expected Error::InvalidBaggage, got {other:?}"),
        }
    }

    #[test]
    fn encode_rejects_invalid_keys() {
        for key in ["has space", "comma,", "semi;", "eq=", "ünïcode"] {
            let msg = baggage_error(encode_baggage([(key, "v")]));
            assert_eq!(
                msg,
                format!(
                    "baggage key {key:?} is not a valid HTTP token \
                     (allowed: ASCII letters, digits and !#$%&'*+-.^_`|~)"
                )
            );
        }
    }

    #[test]
    fn encode_rejects_empty_key() {
        let msg = baggage_error(encode_baggage([("ok", "v"), ("", "v")]));
        assert_eq!(msg, "baggage entry 1 has an empty key");
    }

    #[test]
    fn encode_error_does_not_leak_values() {
        let msg = baggage_error(encode_baggage([("bad key", "secret-token")]));
        assert!(!msg.contains("secret-token"), "{msg}");
    }

    #[test]
    fn encode_enforces_limits() {
        let many: Vec<_> = (0..=MAX_BAGGAGE_MEMBERS)
            .map(|i| (format!("k{i}"), "v"))
            .collect();
        assert!(encode_baggage(many[..MAX_BAGGAGE_MEMBERS].iter().cloned()).is_ok());
        assert_eq!(
            baggage_error(encode_baggage(many)),
            "too many baggage entries: more than 64 (W3C limit)"
        );

        let big = "x".repeat(MAX_BAGGAGE_BYTES);
        assert_eq!(
            baggage_error(encode_baggage([("k", big.as_str())])),
            "encoded baggage is 8194 bytes, over the 8192-byte W3C limit"
        );
    }

    #[test]
    fn decode_round_trips() {
        let pairs = [("k", "a b,c;d\"e\\f%g=h"), ("utf8", "café")];
        let decoded = decode_baggage(&encode_baggage(pairs).unwrap());
        let expected: Vec<_> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(decoded, expected);
    }

    #[test]
    fn decode_skips_malformed_members_and_properties() {
        let decoded = decode_baggage(" a = 1 ;p1;p2=x ,, novalue, bad key=2,b=%zz%4,c=%+1");
        assert_eq!(
            decoded,
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "%zz%4".to_string()),
                ("c".to_string(), "%+1".to_string()),
            ]
        );
    }
}
