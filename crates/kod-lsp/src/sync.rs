//! Tells a server only what has changed in a text.

use serde_json::{Value, json};

use crate::{Encoding, Range};

const CHUNK: usize = 4096;

/// How many bytes are the same at the start.
fn same_start(a: &[u8], b: &[u8]) -> usize {
    // Whole chunks compare much faster than single bytes.
    let chunks = a.as_chunks::<CHUNK>().0.iter();
    let chunks = chunks.zip(b.as_chunks::<CHUNK>().0);
    let start = chunks.take_while(|(a, b)| a == b).count() * CHUNK;
    let rest = a[start..].iter().zip(&b[start..]);
    start + rest.take_while(|(a, b)| a == b).count()
}

fn same_end(a: &[u8], b: &[u8]) -> usize {
    let chunks = a.as_rchunks::<CHUNK>().1.iter().rev();
    let chunks = chunks.zip(b.as_rchunks::<CHUNK>().1.iter().rev());
    let end = chunks.take_while(|(a, b)| a == b).count() * CHUNK;
    let rest = a[..a.len() - end].iter().rev();
    let rest = rest.zip(b[..b.len() - end].iter().rev());
    end + rest.take_while(|(a, b)| a == b).count()
}

/// The item of `contentChanges` that turns `old` into `new`.
pub fn change(old: &str, new: &str, encoding: Encoding) -> Value {
    // A carriage return is also a line break for servers, but not for the editor.
    if old.contains('\r') || new.contains('\r') {
        return json!({ "text": new });
    }
    let mut start = same_start(old.as_bytes(), new.as_bytes());
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = same_end(&old.as_bytes()[start..], &new.as_bytes()[start..]);
    while !old.is_char_boundary(old.len() - end) || !new.is_char_boundary(new.len() - end) {
        end -= 1;
    }
    let range = Range::from_bytes(old, start..old.len() - end, encoding);
    json!({ "range": range, "text": &new[start..new.len() - end] })
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[test]
    fn a_change_leads_to_the_new_text() {
        let long = "ab\n".repeat(5000);
        let texts = [
            String::new(),
            "a".into(),
            "aa".into(),
            "aaa".into(),
            "ğ😀b\nc".into(),
            // These differ in the last byte of a character, and in the first one.
            "ğ😁b\nc".into(),
            "Ğ😀b\n\nc".into(),
            format!("{long}x{long}"),
            format!("{long}yy{long}"),
            "a\r\nb".into(),
        ];
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            for old in &texts {
                for new in &texts {
                    let change = change(old, new, encoding);
                    let text = change["text"].as_str().unwrap();
                    let mut result = old.clone();
                    match Range::deserialize(&change["range"]) {
                        Ok(range) => result.replace_range(range.to_bytes(old, encoding), text),
                        Err(_) => result = text.into(),
                    }
                    assert_eq!(&result, new);
                }
            }
        }
        let one = change(&texts[7], &texts[8], Encoding::Utf8);
        assert_eq!(one["text"], "yy");
    }
}
