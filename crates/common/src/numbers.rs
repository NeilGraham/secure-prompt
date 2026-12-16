//! Finding numbers by name in raw JSON text, without parsing it: replies arrive
//! in pieces, and everything else in them must pass through untouched.

use std::ops::Range;

/// Where the values of `names` are, such as the 12 in `"cached_tokens": 12`, and
/// which name each belongs to. A name inside a JSON string is never matched,
/// because its quotes are escaped there.
pub fn find<'a>(json: &'a [u8], names: &'a [&'a str]) -> impl Iterator<Item = (&'a str, Range<usize>)> {
    let skip_spaces = |mut i: usize| {
        while json.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    (0..json.len()).filter(|&i| json[i] == b'"').filter_map(move |quote| {
        let rest = &json[quote + 1..];
        let name = names.iter().find(|n| rest.starts_with(n.as_bytes()) && rest.get(n.len()) == Some(&b'"'))?;
        let colon = skip_spaces(quote + name.len() + 2);
        if json.get(colon) != Some(&b':') {
            return None;
        }
        let start = skip_spaces(colon + 1);
        let len = json[start..].iter().take_while(|b| b.is_ascii_digit() || b".eE+-".contains(b)).count();
        (len > 0).then_some((*name, start..start + len))
    })
}

/// The number at one of those places, if it is a whole one.
pub fn whole(json: &[u8], at: &Range<usize>) -> Option<u64> {
    std::str::from_utf8(&json[at.clone()]).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_numbers_by_exact_name() {
        let json = br#"{"a": 12,"b":3.5e-1, "aa":7, "t":"\"a\": 9", "a" : "x", "a":"#;
        let found: Vec<_> = find(json, &["a", "b"]).map(|(n, r)| (n, std::str::from_utf8(&json[r]).unwrap())).collect();
        assert_eq!(found, [("a", "12"), ("b", "3.5e-1")]);
        assert_eq!(whole(json, &(6..8)), Some(12));
    }
}
