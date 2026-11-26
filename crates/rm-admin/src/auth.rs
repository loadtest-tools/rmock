// SPDX-License-Identifier: Apache-2.0

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{AdminAuth, Request, url::Scheme};

/// Outcome of the admin security checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminSecurityError {
    /// HTTPS is required for the admin API.
    HttpsRequired,
    /// Credentials were missing or invalid.
    Unauthorized,
}

/// Applies admin authentication and HTTPS requirements.
#[derive(Clone, Debug)]
pub struct AdminSecurity {
    auth: AdminAuth,
    require_https: bool,
}

impl AdminSecurity {
    /// Creates a security policy.
    pub fn new(auth: AdminAuth, require_https: bool) -> Self {
        Self {
            auth,
            require_https,
        }
    }

    /// Returns true when the configured scheme should send a basic challenge.
    pub fn uses_basic_auth(&self) -> bool {
        matches!(self.auth, AdminAuth::Basic { .. })
    }

    /// Returns true when HTTPS is required.
    pub fn requires_https(&self) -> bool {
        self.require_https
    }

    /// Checks HTTPS and credentials.
    pub fn check(&self, request: &Request) -> Result<(), AdminSecurityError> {
        if self.require_https && request.scheme != Scheme::https() {
            return Err(AdminSecurityError::HttpsRequired);
        }
        if self.authenticate(request) {
            Ok(())
        } else {
            Err(AdminSecurityError::Unauthorized)
        }
    }

    fn authenticate(&self, request: &Request) -> bool {
        match &self.auth {
            AdminAuth::None => true,
            AdminAuth::Basic { username, password } => {
                let Some(header) = request.header("authorization") else {
                    return false;
                };
                let Some((scheme, encoded)) = header.split_once(' ') else {
                    return false;
                };
                if !scheme.eq_ignore_ascii_case("basic") {
                    return false;
                }
                let Ok(decoded) = STANDARD.decode(encoded.trim()) else {
                    return false;
                };
                let Ok(decoded) = String::from_utf8(decoded) else {
                    return false;
                };
                let Some((actual_user, actual_password)) = decoded.split_once(':') else {
                    return false;
                };
                constant_time_eq(actual_user.as_bytes(), username.as_bytes())
                    & constant_time_eq(
                        actual_password.as_bytes(),
                        password.expose_secret().as_bytes(),
                    )
            }
            AdminAuth::Token { token } => {
                let Some(header) = request.header("authorization") else {
                    return false;
                };
                let Some((scheme, value)) = header.split_once(' ') else {
                    return false;
                };
                let expected = token.expose_secret().as_bytes();
                if scheme.eq_ignore_ascii_case("token") || scheme.eq_ignore_ascii_case("bearer") {
                    constant_time_eq(value.trim().as_bytes(), expected)
                } else {
                    false
                }
            }
            AdminAuth::Header { name, value } => request.header(name).is_some_and(|actual| {
                constant_time_eq(actual.as_bytes(), value.expose_secret().as_bytes())
            }),
        }
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use rm_core::{AdminAuth, Request, RequestMethod, url::PathAndQuery};

    use super::{AdminSecurity, AdminSecurityError};

    fn request() -> Request {
        Request::new(
            RequestMethod::get(),
            PathAndQuery::parse("/__admin/health").expect("path"),
        )
    }

    fn basic_header(user: &str, password: &str) -> String {
        format!("Basic {}", STANDARD.encode(format!("{user}:{password}")))
    }

    #[test]
    fn basic_auth_accepts_matching_credentials() {
        let security = AdminSecurity::new(AdminAuth::basic("user", "pass"), false);
        let request = request().with_header("Authorization", basic_header("user", "pass"));
        assert_eq!(security.check(&request), Ok(()));
    }

    #[test]
    fn basic_auth_rejects_wrong_credentials_and_scheme() {
        let security = AdminSecurity::new(AdminAuth::basic("user", "pass"), false);
        assert_eq!(
            security.check(&request().with_header("Authorization", basic_header("user", "nope"))),
            Err(AdminSecurityError::Unauthorized)
        );
        assert_eq!(
            security.check(&request().with_header(
                "Authorization",
                format!("BASIC {}", STANDARD.encode("user:pass"))
            )),
            Ok(())
        );
        assert_eq!(
            security.check(&request().with_header("Authorization", "Token pass")),
            Err(AdminSecurityError::Unauthorized)
        );
    }

    #[test]
    fn token_auth_accepts_token_and_bearer_schemes() {
        let security = AdminSecurity::new(AdminAuth::token("secret"), false);
        assert_eq!(
            security.check(&request().with_header("Authorization", "Token secret")),
            Ok(())
        );
        assert_eq!(
            security.check(&request().with_header("Authorization", "Bearer secret")),
            Ok(())
        );
        assert_eq!(
            security.check(&request().with_header("Authorization", "Token wrong")),
            Err(AdminSecurityError::Unauthorized)
        );
    }

    #[test]
    fn header_auth_matches_named_header() {
        let security = AdminSecurity::new(AdminAuth::header("X-Api-Key", "secret"), false);
        assert_eq!(
            security.check(&request().with_header("x-api-key", "secret")),
            Ok(())
        );
        assert_eq!(
            security.check(&request().with_header("x-api-key", "wrong")),
            Err(AdminSecurityError::Unauthorized)
        );
    }

    #[test]
    fn https_requirement_is_checked_before_auth() {
        let security = AdminSecurity::new(AdminAuth::None, true);
        let mut request = request();
        assert_eq!(
            security.check(&request),
            Err(AdminSecurityError::HttpsRequired)
        );
        request.scheme = rm_core::url::Scheme::https();
        assert_eq!(security.check(&request), Ok(()));
    }
}
