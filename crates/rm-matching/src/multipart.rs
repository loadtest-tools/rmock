// SPDX-License-Identifier: Apache-2.0

use rm_core::{Entity, Headers, MultipartPart};

/// Parses a `multipart/form-data` body.
pub fn parse_multipart(content_type: &str, body: &[u8]) -> Vec<MultipartPart> {
    let Some(boundary) = boundary(content_type) else {
        return Vec::new();
    };

    let delimiter = format!("--{boundary}");
    let delimiter = delimiter.as_bytes();
    let mut result = Vec::new();
    let mut cursor = 0;

    while let Some(start) = find(body, cursor, delimiter) {
        let after_delimiter = start + delimiter.len();
        if body.get(after_delimiter..after_delimiter + 2) == Some(b"--") {
            break;
        }

        let content_start = if body.get(after_delimiter..after_delimiter + 2) == Some(b"\r\n") {
            after_delimiter + 2
        } else if body.get(after_delimiter..after_delimiter + 1) == Some(b"\n") {
            after_delimiter + 1
        } else {
            after_delimiter
        };

        let Some(next) = find(body, content_start, delimiter) else {
            break;
        };
        let mut content_end = next;
        if content_end >= 2 && &body[content_end - 2..content_end] == b"\r\n" {
            content_end -= 2;
        } else if content_end >= 1 && body[content_end - 1] == b'\n' {
            content_end -= 1;
        }

        if let Some(part) = parse_part(&body[content_start..content_end]) {
            result.push(part);
        }
        cursor = next;
    }

    result
}

fn boundary(content_type: &str) -> Option<String> {
    if !content_type.to_ascii_lowercase().starts_with("multipart/") {
        return None;
    }

    content_type.split(';').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        if name.trim().eq_ignore_ascii_case("boundary") {
            Some(value.trim().trim_matches('"').to_owned())
        } else {
            None
        }
    })
}

fn parse_part(raw: &[u8]) -> Option<MultipartPart> {
    let separator = find(raw, 0, b"\r\n\r\n")
        .map(|index| (index, 4))
        .or_else(|| find(raw, 0, b"\n\n").map(|index| (index, 2)))?;
    let (header_end, separator_len) = separator;
    let body_start = header_end + separator_len;

    let header_text = std::str::from_utf8(&raw[..header_end]).ok()?;
    let mut headers = Headers::new();
    for line in header_text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.append(name.trim(), value.trim());
        }
    }

    let disposition = headers.get_first("content-disposition").unwrap_or_default();
    let name = disposition_parameter(disposition, "name");
    let file_name = disposition_parameter(disposition, "filename");

    Some(MultipartPart::new(
        name,
        file_name,
        headers,
        Entity::binary(raw[body_start..].to_vec()),
    ))
}

fn disposition_parameter(disposition: &str, parameter: &str) -> Option<String> {
    disposition.split(';').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        if name.trim().eq_ignore_ascii_case(parameter) {
            Some(value.trim().trim_matches('"').to_owned())
        } else {
            None
        }
    })
}

fn find(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|index| index + from)
}

#[cfg(test)]
mod tests {
    use super::parse_multipart;

    #[test]
    fn parses_simple_multipart_parts() {
        let body = concat!(
            "--boundary\r\n",
            "Content-Disposition: form-data; name=\"field\"\r\n",
            "\r\n",
            "value\r\n",
            "--boundary\r\n",
            "Content-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n",
            "Content-Type: text/plain\r\n",
            "\r\n",
            "hello\r\n",
            "--boundary--\r\n"
        );

        let parts = parse_multipart("multipart/form-data; boundary=boundary", body.as_bytes());
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].name.as_deref(), Some("field"));
        assert_eq!(parts[1].file_name.as_deref(), Some("a.txt"));
        assert_eq!(
            parts[1].headers.get_first("content-type"),
            Some("text/plain")
        );
    }
}
