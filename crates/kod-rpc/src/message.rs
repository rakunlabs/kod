//! JSON messages with their length in front.

use std::io::{self, BufRead, Read, Write};

use serde_json::Value;

pub fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    output.flush()
}

/// `None` at the end of the input.
pub fn read_message(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        match (length, text) {
            (Some(length), "") => {
                let mut body = Vec::new();
                input.take(length).read_to_end(&mut body)?;
                return serde_json::from_slice(&body)
                    .map(Some)
                    .map_err(io::Error::from);
            }
            // Anything else before a header was printed by the user's shell.
            _ => {
                if let Some((_, value)) = text.split_once("Content-Length:") {
                    length = value.trim().parse().ok();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn messages_round_trip_after_noise() {
        let mut bytes = b"Welcome!\n\n".to_vec();
        write_message(&mut bytes, &json!({ "a": "ğ" })).unwrap();
        write_message(&mut bytes, &json!(2)).unwrap();
        let mut input = bytes.as_slice();
        assert_eq!(read_message(&mut input).unwrap(), Some(json!({ "a": "ğ" })));
        assert_eq!(read_message(&mut input).unwrap(), Some(json!(2)));
        assert_eq!(read_message(&mut input).unwrap(), None);
    }
}
