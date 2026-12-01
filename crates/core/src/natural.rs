use std::cmp::Ordering;

/// Case-insensitive natural ordering: `file2` sorts before `file10`.
///
/// Digit runs compare by numeric value, then by length so `01` and `1` stay distinct
/// and the order is total. Everything else compares by lower-cased char.
///
/// Runs on every sort comparison, so it walks bytes and only decodes chars for
/// non-ASCII text.
pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    let (left_bytes, right_bytes) = (left.as_bytes(), right.as_bytes());
    let (mut i, mut j) = (0, 0);

    loop {
        match (left_bytes.get(i).copied(), right_bytes.get(j).copied()) {
            (None, None) => return left.cmp(right),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) if l.is_ascii_digit() && r.is_ascii_digit() => {
                let (left_start, right_start) = (i, j);
                i += digit_run_len(&left_bytes[i..]);
                j += digit_run_len(&right_bytes[j..]);
                let ordering = compare_digit_runs(&left[left_start..i], &right[right_start..j]);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            (Some(l), Some(r)) if l.is_ascii() && r.is_ascii() => {
                let ordering = l.to_ascii_lowercase().cmp(&r.to_ascii_lowercase());
                if ordering != Ordering::Equal {
                    return ordering;
                }
                i += 1;
                j += 1;
            }
            (Some(_), Some(_)) => {
                let l = left[i..].chars().next().unwrap_or_default();
                let r = right[j..].chars().next().unwrap_or_default();
                let ordering = l.to_lowercase().cmp(r.to_lowercase());
                if ordering != Ordering::Equal {
                    return ordering;
                }
                i += l.len_utf8();
                j += r.len_utf8();
            }
        }
    }
}

fn digit_run_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count()
}

fn compare_digit_runs(left: &str, right: &str) -> Ordering {
    let left_trimmed = left.trim_start_matches('0');
    let right_trimmed = right.trim_start_matches('0');
    left_trimmed
        .len()
        .cmp(&right_trimmed.len())
        .then_with(|| left_trimmed.cmp(right_trimmed))
        .then_with(|| left.len().cmp(&right.len()))
}

#[cfg(test)]
mod tests {
    use super::natural_cmp;
    use std::cmp::Ordering;

    #[test]
    fn numbers_compare_by_value() {
        let mut names = vec!["file10", "file2", "File1", "file1.txt", "file02"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["File1", "file1.txt", "file2", "file02", "file10"]
        );
    }

    #[test]
    fn ordering_is_total_for_case_variants() {
        assert_ne!(natural_cmp("Readme", "readme"), Ordering::Equal);
        assert_eq!(natural_cmp("a", "a"), Ordering::Equal);
    }

    #[test]
    fn non_ascii_names_compare_case_insensitively() {
        let mut names = vec!["Élan", "zeta", "éclair", "alpha", "Straße2", "straße10"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["alpha", "Straße2", "straße10", "zeta", "éclair", "Élan"]
        );
    }

    #[test]
    fn huge_digit_runs_do_not_overflow() {
        let big = "x99999999999999999999999999999";
        assert_eq!(natural_cmp(big, "x1"), Ordering::Greater);
    }
}
