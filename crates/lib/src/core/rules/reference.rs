use smol_str::SmolStr;

pub fn object_ref_matches_table(
    possible_references: &[Vec<SmolStr>],
    targets: &[Vec<SmolStr>],
    ignore_case: bool,
) -> bool {
    // Helper function to compare identifiers without their quotes
    let same_name = |a: &SmolStr, b: &SmolStr| {
        let (a, b) = (a.trim_matches('"'), b.trim_matches('"'));
        if ignore_case {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };

    // If there are no references, assume okay. Otherwise the shorter name must be the
    // end of the longer one, e.g. `tbl` matches `schema.tbl`.
    possible_references.is_empty()
        || possible_references.iter().any(|pr| {
            targets.iter().any(|t| {
                pr.iter()
                    .rev()
                    .zip(t.iter().rev())
                    .all(|(p, t)| same_name(p, t))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_object_ref_matches_table() {
        let test_cases = vec![
            // Empty list of references is always true
            (vec![], vec![vec!["abc".into()]], true),
            // Simple cases: one reference, one target
            (
                vec![vec!["agent1".into()]],
                vec![vec!["agent1".into()]],
                true,
            ),
            (
                vec![vec!["agent1".into()]],
                vec![vec!["customer".into()]],
                false,
            ),
            // Multiple references. If any match, good.
            (
                vec![vec!["bar".into()], vec!["user_id".into()]],
                vec![vec!["bar".into()]],
                true,
            ),
            (
                vec![vec!["foo".into()], vec!["user_id".into()]],
                vec![vec!["bar".into()]],
                false,
            ),
            // Multiple targets. If any reference matches, good.
            (
                vec![vec!["table1".into()]],
                vec![
                    vec!["table1".into()],
                    vec!["table2".into()],
                    vec!["table3".into()],
                ],
                true,
            ),
            (
                vec![vec!["tbl2".into()]],
                vec![vec!["db".into(), "sc".into(), "tbl1".into()]],
                false,
            ),
            (
                vec![vec!["tbl2".into()]],
                vec![vec!["db".into(), "sc".into(), "tbl2".into()]],
                true,
            ),
            // Multipart references and targets. Checks for a suffix match.
            (
                vec![vec!["Arc".into(), "tbl1".into()]],
                vec![vec!["db".into(), "sc".into(), "tbl1".into()]],
                false,
            ),
            (
                vec![vec!["sc".into(), "tbl1".into()]],
                vec![vec!["db".into(), "sc".into(), "tbl1".into()]],
                true,
            ),
            (
                vec![vec!["cb".into(), "sc".into(), "tbl1".into()]],
                vec![vec!["db".into(), "sc".into(), "tbl1".into()]],
                false,
            ),
            (
                vec![vec!["db".into(), "sc".into(), "tbl1".into()]],
                vec![vec!["db".into(), "sc".into(), "tbl1".into()]],
                true,
            ),
            (
                vec![vec!["public".into(), "agent1".into()]],
                vec![vec!["agent1".into()]],
                true,
            ),
            (
                vec![vec!["public".into(), "agent1".into()]],
                vec![vec!["public".into()]],
                false,
            ),
        ];

        for (possible_references, targets, expected) in test_cases {
            assert_eq!(
                object_ref_matches_table(&possible_references, &targets, false),
                expected
            );
        }
    }
}
