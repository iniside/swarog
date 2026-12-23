//! HTTP calls to hosts an operator or a user configures. [`Guard::validate`] parses the URL,
//! checks the scheme, resolves the host once and refuses a loopback, private, link-local or shared
//! address unless the operator [`Allowlist`] names it, and a cloud metadata, unspecified,
//! broadcast or multicast address always. The [`ClientBuilder`] client connects only to the addresses
//! that validation returned: no DNS lookup of its own, no proxy, no redirects, timeouts, and
//! [`read_capped`] for the body. [`http_builder`] is where every other production client starts.

mod client;
mod guard;
mod http;

pub use client::{read_capped, read_prefix, ClientBuilder, PinnedClient, ReadError};
pub use guard::{Allowlist, AllowlistError, Guard, Refused, SchemePolicy, Target};
pub use http::{http_builder, http_builder_env_proxy};

#[cfg(any(test, feature = "testing"))]
pub mod testing;

#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod tests;
