// SPDX-License-Identifier: Apache-2.0

//! Handlebars-compatible response templating for the Rmock Rust port.
//!
//! The crate implements the Rmock template model, the documented helper
//! set, Java-compatible date handling, response definition transformation and
//! a bounded compiled-template cache.
//!
//! ```
//! use rm_template::{TemplateEngine, TemplateOptions, TemplateModel};
//! use rm_core::{Metadata, Request, RequestMethod, url::PathAndQuery};
//!
//! let engine = TemplateEngine::new(TemplateOptions::default()).expect("engine");
//! let request = Request::new(
//!     RequestMethod::get(),
//!     PathAndQuery::parse("/hello?name=Ram").expect("path"),
//! );
//! let model = TemplateModel::for_request(&request, &Metadata::new());
//! let rendered = engine.render_uncached("Hello {{request.query.name}}", &model).expect("render");
//! assert_eq!(rendered, "Hello Ram");
//! ```

pub use handlebars;

pub mod cache;
pub mod dates;
pub mod engine;
pub mod error;
pub mod helpers;
pub mod model;
pub mod options;
pub mod transform;

pub use cache::{TemplateCache, TemplateCacheKey, TemplateElement};
pub use engine::{
    TemplateEngine, TemplateHelperProvider, TemplateModelProvider, preprocess_template,
};
pub use error::{TemplateError, TemplateResult};
pub use model::TemplateModel;
pub use options::{ResponseTemplateOptions, TemplateLimits, TemplateOptions, TemplatingMode};
pub use transform::{RESPONSE_TEMPLATE_TRANSFORMER, ResponseTemplateTransformer};

/// Human-readable crate name.
pub const CRATE_NAME: &str = "rm-template";

/// Returns the human-readable crate name.
pub const fn crate_name() -> &'static str {
    CRATE_NAME
}
