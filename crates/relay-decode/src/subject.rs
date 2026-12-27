//! NATS subjects and the patterns that match them.

/// Whether `text` is a subject or a pattern NATS accepts: tokens separated by dots,
/// none empty, no spaces, and `>` only as the last token.
pub fn is_valid(text: &str) -> bool {
    let mut tokens = text.split('.').peekable();
    while let Some(token) = tokens.next() {
        if token.is_empty() || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return false;
        }
        if token == ">" && tokens.peek().is_some() {
            return false;
        }
    }
    true
}

/// Whether `subject` names one subject, with no wildcard.
pub fn is_literal(subject: &str) -> bool {
    is_valid(subject) && subject.split('.').all(|token| token != "*" && token != ">")
}

/// Whether a message on the concrete `subject` reaches `pattern`.
pub fn matches(pattern: &str, subject: &str) -> bool {
    fit(pattern, subject, |wanted, part| {
        wanted == "*" || wanted == part
    })
}

/// Walks `subject` along `pattern`: a last `>` stands for one token or more, and
/// `token` says whether any other part of the pattern takes a part of the subject.
/// No part of a subject is empty.
pub(crate) fn fit<'p, 's>(
    pattern: &'p str,
    subject: &'s str,
    mut token: impl FnMut(&'p str, &'s str) -> bool,
) -> bool {
    let mut parts = subject.split('.');
    let mut pattern = pattern.split('.').peekable();
    while let Some(wanted) = pattern.next() {
        let Some(part) = parts.next().filter(|p| !p.is_empty()) else {
            return false;
        };
        if wanted == ">" && pattern.peek().is_none() {
            return parts.all(|p| !p.is_empty());
        }
        if !token(wanted, part) {
            return false;
        }
    }
    parts.next().is_none()
}

/// Whether some subject matches both patterns.
pub fn overlaps(a: &str, b: &str) -> bool {
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(">"), Some(_)) | (Some(_), Some(">")) => return true,
            (Some(x), Some(y)) if x == "*" || y == "*" || x == y => {}
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_a_subject() {
        for good in [
            "a",
            "a.b.c",
            "orders.*.new",
            "orders.>",
            ">",
            "*",
            "a*.b>c",
            "$JS.API.INFO",
        ] {
            assert!(is_valid(good), "{good}");
        }
        for bad in ["", ".", "a.", ".a", "a..b", "a b", "a.>.b", "a\tb"] {
            assert!(!is_valid(bad), "{bad:?}");
        }
        assert!(is_literal("a.b*"));
        assert!(!is_literal("a.*"));
        assert!(!is_literal("a.>"));
    }

    #[test]
    fn matching_a_subject() {
        let yes = [
            ("a.b", "a.b"),
            ("a.*", "a.b"),
            ("*.b", "a.b"),
            ("a.>", "a.b"),
            ("a.>", "a.b.c.d"),
            (">", "a"),
            ("a.*.c", "a.b.c"),
        ];
        for (pattern, subject) in yes {
            assert!(matches(pattern, subject), "{pattern} {subject}");
        }
        let no = [
            ("a.b", "a.c"),
            ("a.b", "a.b.c"),
            ("a.b.c", "a.b"),
            ("a.*", "a"),
            ("a.*", "a.b.c"),
            ("a.>", "a"),
            ("A.b", "a.b"),
        ];
        for (pattern, subject) in no {
            assert!(!matches(pattern, subject), "{pattern} {subject}");
        }
    }

    #[test]
    fn overlapping_patterns() {
        let yes = [
            ("a.b", "a.b"),
            ("a.*", "*.b"),
            ("a.>", "*.b.c"),
            (">", "a.b"),
            ("a.>", "a.*"),
            ("a.>", ">"),
        ];
        for (a, b) in yes {
            assert!(overlaps(a, b) && overlaps(b, a), "{a} {b}");
        }
        let no = [
            ("a.b", "a.c"),
            ("a.*", "a"),
            ("a.>", "a"),
            ("a.>", "b.>"),
            ("*", "a.b"),
        ];
        for (a, b) in no {
            assert!(!overlaps(a, b) && !overlaps(b, a), "{a} {b}");
        }
    }
}
