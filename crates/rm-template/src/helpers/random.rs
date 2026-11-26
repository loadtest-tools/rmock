// SPDX-License-Identifier: Apache-2.0

//! Random value helpers.

use std::sync::Arc;

use handlebars::{Helper, HelperDef, RenderError, ScopedJson};
use rm_core::ports::Rng;
use serde_json::Value;

use super::util::{error_message, hash_bool, hash_i64, hash_string, value_to_f64};

pub struct RandomValueHelper {
    /// Injected random source.
    pub rng: Arc<dyn Rng>,
}

impl HelperDef for RandomValueHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let length = hash_i64(h, "length").unwrap_or(36).max(0) as usize;
        let uppercase = hash_bool(h, "uppercase").unwrap_or(false);
        let value_type = hash_string(h, "type").unwrap_or_else(|| "ALPHANUMERIC".to_owned());
        let raw = match value_type.as_str() {
            "UUID" => random_uuid(self.rng.as_ref()),
            "NUMERIC" => random_from(self.rng.as_ref(), length, b'0', b'9'),
            "ALPHABETIC" => {
                let mut value = String::with_capacity(length);
                for _ in 0..length {
                    let index = self.rng.gen_range(0, 52);
                    let character = if index < 26 {
                        b'a' + index as u8
                    } else {
                        b'A' + (index - 26) as u8
                    };
                    value.push(char::from(character));
                }
                value
            }
            "ALPHANUMERIC" => {
                let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
                random_from_alphabet(self.rng.as_ref(), length, alphabet)
            }
            "ALPHANUMERIC_AND_SYMBOLS" => {
                let mut value = String::with_capacity(length);
                for _ in 0..length {
                    let byte = self.rng.gen_range(33, 127) as u8;
                    value.push(char::from(byte));
                }
                value
            }
            "HEXADECIMAL" => random_from_alphabet(self.rng.as_ref(), length, b"ABCDEF0123456789"),
            _ => {
                let mut value = String::with_capacity(length);
                for _ in 0..length {
                    let byte = self.rng.gen_range(32, 127) as u8;
                    value.push(char::from(byte));
                }
                value
            }
        };
        let value = if uppercase {
            raw.to_uppercase()
        } else {
            raw.to_lowercase()
        };
        Ok(ScopedJson::Derived(Value::String(value)))
    }
}

fn random_from(rng: &dyn Rng, length: usize, low: u8, high: u8) -> String {
    let mut value = String::with_capacity(length);
    for _ in 0..length {
        let byte = rng.gen_range(u64::from(low), u64::from(high) + 1) as u8;
        value.push(char::from(byte));
    }
    value
}

fn random_from_alphabet(rng: &dyn Rng, length: usize, alphabet: &[u8]) -> String {
    let mut value = String::with_capacity(length);
    for _ in 0..length {
        let index = rng.gen_range(0, alphabet.len() as u64) as usize;
        value.push(char::from(alphabet[index]));
    }
    value
}

fn random_uuid(rng: &dyn Rng) -> String {
    let first = rng.next_u64();
    let second = rng.next_u64();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&first.to_be_bytes());
    bytes[8..].copy_from_slice(&second.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

pub struct RandomIntHelper {
    /// Injected random source.
    pub rng: Arc<dyn Rng>,
}

impl HelperDef for RandomIntHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let lower = hash_i64(h, "lower").unwrap_or(i64::from(i32::MIN));
        let upper = hash_i64(h, "upper").unwrap_or(i64::from(i32::MAX));
        if upper <= lower {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "upper bound must be greater than lower bound",
            ))));
        }
        let width = (upper - lower) as u64;
        let value = lower + self.rng.gen_range(0, width) as i64;
        Ok(ScopedJson::Derived(Value::from(value)))
    }
}

pub struct RandomDecimalHelper {
    /// Injected random source.
    pub rng: Arc<dyn Rng>,
}

impl HelperDef for RandomDecimalHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let lower = h
            .hash_get("lower")
            .and_then(|value| value_to_f64(value.value()))
            .unwrap_or(f64::MIN_POSITIVE);
        let upper = h
            .hash_get("upper")
            .and_then(|value| value_to_f64(value.value()))
            .unwrap_or(f64::MAX);
        if upper <= lower {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "upper bound must be greater than lower bound",
            ))));
        }
        let fraction = self.rng.next_f64();
        let value = lower + (upper - lower) * fraction;
        let value = serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number);
        Ok(ScopedJson::Derived(value))
    }
}

pub struct HostnameHelper;

impl HelperDef for HostnameHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        _: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let hostname = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "localhost".to_owned());
        Ok(ScopedJson::Derived(Value::String(hostname)))
    }
}
