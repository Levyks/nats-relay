//! Which lines of two texts differ.

/// Beyond this many lines the middle is not matched line by line.
const MOST: usize = 1500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Line<'a> {
    Same(&'a str),
    Old(&'a str),
    New(&'a str),
}

/// The lines of `old` and `new` together, in order, by their longest common part.
pub(super) fn lines<'a>(old: &'a str, new: &'a str) -> Vec<Line<'a>> {
    let (a, b): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (mid_a, mid_b) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let mut all: Vec<Line> = a[..start].iter().map(|l| Line::Same(l)).collect();
    if mid_a.len().max(mid_b.len()) > MOST {
        all.extend(mid_a.iter().map(|l| Line::Old(l)));
        all.extend(mid_b.iter().map(|l| Line::New(l)));
    } else {
        // The length of the longest common part of each pair of ends.
        let mut common = vec![vec![0_u16; mid_b.len() + 1]; mid_a.len() + 1];
        for i in (0..mid_a.len()).rev() {
            for j in (0..mid_b.len()).rev() {
                common[i][j] = if mid_a[i] == mid_b[j] {
                    common[i + 1][j + 1] + 1
                } else {
                    common[i + 1][j].max(common[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < mid_a.len() || j < mid_b.len() {
            if i < mid_a.len() && j < mid_b.len() && mid_a[i] == mid_b[j] {
                all.push(Line::Same(mid_a[i]));
                (i, j) = (i + 1, j + 1);
            } else if j == mid_b.len() || (i < mid_a.len() && common[i + 1][j] >= common[i][j + 1])
            {
                all.push(Line::Old(mid_a[i]));
                i += 1;
            } else {
                all.push(Line::New(mid_b[j]));
                j += 1;
            }
        }
    }
    all.extend(a[a.len() - end..].iter().map(|l| Line::Same(l)));
    all
}

#[cfg(test)]
mod tests {
    use super::Line::{New, Old, Same};
    use super::*;

    #[test]
    fn changed_lines_are_found_between_the_same_ones() {
        assert_eq!(
            lines("a\nb\nc\nd", "a\nx\nc\nd\ne"),
            [
                Same("a"),
                Old("b"),
                New("x"),
                Same("c"),
                Same("d"),
                New("e")
            ]
        );
        assert_eq!(lines("a", "a"), [Same("a")]);
        assert_eq!(lines("", "a"), [New("a")]);
    }
}
