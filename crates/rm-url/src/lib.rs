// SPDX-License-Identifier: Apache-2.0

//! URL, path and query primitives shared by the Rmock Rust port.
//!
//! The Java implementation keeps raw and decoded representations of URLs and
//! query strings side by side. These types preserve the raw form so matching,
//! logging and proxying can follow the same rules.

mod absolute_url;
mod error;
mod host;
mod path;
mod path_and_query;
mod path_template;
mod port;
mod query;
mod scheme;

pub use absolute_url::AbsoluteUrl;
pub use error::UrlError;
pub use host::Host;
pub use path::Path;
pub use path_and_query::PathAndQuery;
pub use path_template::PathTemplate;
pub use port::Port;
pub use query::Query;
pub use scheme::Scheme;

#[cfg(test)]
mod tests;
