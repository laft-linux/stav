//! Decoding and canonical spelling of byte literals.

use std::ops::Range;

/// Decodes a complete byte literal, including its prefix and quotes.
pub(crate) fn decode(literal: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(decoded_len(literal)?);
    decode_into(literal, &mut bytes)?;
    Some(bytes)
}

/// Returns the payload size of a lexically valid token without decoding it.
/// The caller must still validate escapes, symbols and padding when decoding.
pub(crate) fn decoded_len(literal: &str) -> Option<usize> {
    let literal = literal.strip_suffix('"')?;
    if let Some(body) = literal.strip_prefix("b\"") {
        let escapes = body.bytes().filter(|&byte| byte == b'\\').count();
        body.len().checked_sub(escapes.checked_mul(3)?)
    } else {
        let body = literal.strip_prefix("b64\"")?;
        let padding = usize::from(body.ends_with('=')) + usize::from(body.ends_with("=="));
        (body.len() / 4 * 3).checked_sub(padding)
    }
}

/// Appends the decoded payload of a complete literal to a pre-sized buffer.
/// On invalid input the caller must discard the partial result.
pub(crate) fn decode_into(literal: &str, bytes: &mut Vec<u8>) -> Option<()> {
    let literal = literal.strip_suffix('"')?;
    if let Some(body) = literal.strip_prefix("b\"") {
        scan_escaped(body, |byte| bytes.push(byte)).ok()
    } else {
        scan_base64(literal.strip_prefix("b64\"")?, |byte| bytes.push(byte)).ok()
    }
}

/// Validates escaped ASCII, reporting the byte range of the first invalid character or escape.
pub(crate) fn escaped(body: &str) -> Result<(), Range<usize>> {
    scan_escaped(body, |_| {})
}

fn scan_escaped(body: &str, mut emit: impl FnMut(u8)) -> Result<(), Range<usize>> {
    let mut chars = body.char_indices();
    while let Some((start, ch)) = chars.next() {
        if ch == '\\' {
            if chars.next().map(|(_, ch)| ch) != Some('x') {
                return Err(start..body.len() - chars.as_str().len());
            }
            let mut byte = 0;
            for _ in 0..2 {
                let digit = chars.next().and_then(|(_, ch)| ch.to_digit(16));
                let Some(digit) = digit else {
                    return Err(start..body.len() - chars.as_str().len());
                };
                byte = byte * 16 + digit as u8;
            }
            emit(byte);
        } else if (' '..='~').contains(&ch) && ch != '"' {
            emit(ch as u8);
        } else {
            return Err(start..start + ch.len_utf8());
        }
    }
    Ok(())
}

/// Validates standard padded base64, reporting invalid symbols at character boundaries.
pub(crate) fn base64(body: &str) -> Result<(), Range<usize>> {
    scan_base64(body, |_| {})
}

fn scan_base64(body: &str, mut emit: impl FnMut(u8)) -> Result<(), Range<usize>> {
    let (groups, remainder) = body.as_bytes().as_chunks::<4>();
    if !remainder.is_empty() || !body.is_ascii() || body.ends_with("===") {
        let symbols = body.trim_end_matches('=');
        for (offset, ch) in symbols.char_indices() {
            if !ch.is_ascii() || sextet(ch as u8, offset).is_err() {
                return Err(offset..offset + ch.len_utf8());
            }
        }
        return Err(symbols.len()..body.len());
    }
    for (index, &[a, b, c, d]) in groups.iter().enumerate() {
        let start = index * 4;
        let last = index + 1 == groups.len();
        let a = sextet(a, start)?;
        let b = sextet(b, start + 1)?;
        emit((a << 2) | (b >> 4));
        if last && c == b'=' && d == b'=' {
            if b & 15 != 0 {
                return Err(start + 1..start + 2);
            }
            break;
        }
        let c = sextet(c, start + 2)?;
        emit((b << 4) | (c >> 2));
        if last && d == b'=' {
            if c & 3 != 0 {
                return Err(start + 2..start + 3);
            }
            break;
        }
        emit((c << 6) | sextet(d, start + 3)?);
    }
    Ok(())
}

fn sextet(byte: u8, offset: usize) -> Result<u8, Range<usize>> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(offset..offset + 1),
    }
}

fn printable(byte: u8) -> bool {
    (b' '..=b'~').contains(&byte) && !matches!(byte, b'"' | b'\\')
}

fn lengths(bytes: &[u8]) -> (usize, usize) {
    let escaped = bytes.iter().fold(3usize, |len, &byte| {
        len.saturating_add(if printable(byte) { 1 } else { 4 })
    });
    let base64 = bytes.len().div_ceil(3).saturating_mul(4).saturating_add(5);
    (escaped, base64)
}

/// Returns the length of the canonical literal, including its prefix and quotes.
pub(crate) fn literal_len(bytes: &[u8]) -> usize {
    let (escaped, base64) = lengths(bytes);
    escaped.min(base64)
}

/// Writes the shorter literal, choosing escaped ASCII on equal lengths.
pub(crate) fn literal(bytes: &[u8]) -> String {
    let (escaped, base64) = lengths(bytes);
    let mut output = String::with_capacity(escaped.min(base64));
    if escaped <= base64 {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        output.push_str("b\"");
        for &byte in bytes {
            if printable(byte) {
                output.push(char::from(byte));
            } else {
                output.push_str("\\x");
                output.push(char::from(HEX[usize::from(byte >> 4)]));
                output.push(char::from(HEX[usize::from(byte & 15)]));
            }
        }
    } else {
        output.push_str("b64\"");
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let symbol = |value: u8| char::from(ALPHABET[usize::from(value)]);
        for group in bytes.chunks(3) {
            let a = group[0];
            let b = group.get(1).copied();
            let c = group.get(2).copied();
            output.push(symbol(a >> 2));
            output.push(symbol(((a & 3) << 4) | (b.unwrap_or(0) >> 4)));
            output.push(b.map_or('=', |b| symbol(((b & 15) << 2) | (c.unwrap_or(0) >> 6))));
            output.push(c.map_or('=', |c| symbol(c & 63)));
        }
    }
    output.push('"');
    output
}

#[cfg(test)]
#[path = "bytes_tests.rs"]
mod tests;
