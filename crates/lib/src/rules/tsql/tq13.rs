use hashbrown::HashMap;
use itertools::Itertools;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::parser::segments::ErasedSegment;

use super::{
    SUBQUERY, element_alias, element_table, from_clause_descendants, has_keyword,
    object_name_parts, schema_of,
};
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

const TRUNCATED_COLUMNS: &[(&str, &str)] = &[
    ("routines", "routine_definition"),
    ("views", "view_definition"),
    ("check_constraints", "check_clause"),
];

#[derive(Clone, Debug, Default)]
pub struct RuleTQ13;

impl Rule for RuleTQ13 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ13.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.truncated_definition"
    }

    fn description(&self) -> &'static str {
        "INFORMATION_SCHEMA definition columns stop at 4000 characters."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

`INFORMATION_SCHEMA.ROUTINES.ROUTINE_DEFINITION`,
`INFORMATION_SCHEMA.VIEWS.VIEW_DEFINITION` and
`INFORMATION_SCHEMA.CHECK_CONSTRAINTS.CHECK_CLAUSE` silently return only the
first 4000 characters, so longer definitions are cut off. `SELECT *` from
these views returns them too; `*` inside `EXISTS` is not reported.

```sql
SELECT ROUTINE_NAME
FROM INFORMATION_SCHEMA.ROUTINES
WHERE ROUTINE_DEFINITION LIKE '%Orders%';
```

**Best practice**

Read the full definition with `OBJECT_DEFINITION()` or `sys.sql_modules`.

```sql
SELECT OBJECT_NAME(object_id)
FROM sys.sql_modules
WHERE definition LIKE '%Orders%';
```
"#
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Tsql]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        if context.dialect.name != DialectKind::Tsql {
            return Vec::new();
        }

        // Each truncated column read, with the name that qualifies it: the alias or the view.
        let truncated_columns = from_clause_descendants(
            &context.segment,
            const { &SyntaxSet::new(&[SyntaxKind::FromExpressionElement]) },
        )
        .filter_map(|element| {
            let parts = element_table(&element)?;
            let [.., schema, view] = parts.as_slice() else {
                return None;
            };
            if schema != "information_schema" {
                return None;
            }
            let (_, column) = TRUNCATED_COLUMNS.iter().find(|(name, _)| name == view)?;
            Some((
                element_alias(&element).unwrap_or_else(|| view.clone()),
                *column,
            ))
        })
        .collect::<Vec<_>>();
        if truncated_columns.is_empty() {
            return Vec::new();
        }

        let columns = context
            .segment
            .recursive_crawl(
                const { &SyntaxSet::new(&[SyntaxKind::ColumnReference]) },
                true,
                &SUBQUERY,
                false,
            )
            .into_iter()
            .filter(|column| match object_name_parts(column).as_slice() {
                [name] => truncated_columns
                    .iter()
                    .any(|(_, truncated)| truncated == name),
                [.., qualifier, name] => truncated_columns
                    .iter()
                    .any(|(source, truncated)| source == qualifier && truncated == name),
                [] => false,
            })
            .map(|column| {
                LintResult::new(
                    Some(column.clone()),
                    Vec::new(),
                    Some(format!(
                        "{} stops at 4000 characters; use OBJECT_DEFINITION() or sys.sql_modules.",
                        column.raw()
                    )),
                    None,
                )
            });

        // `*` and `alias.*` return the truncated column too, unless EXISTS only tests for rows.
        let wildcards = context
            .segment
            .child(&const { SyntaxSet::new(&[SyntaxKind::SelectClause]) })
            .filter(|_| !is_exists_subquery(&context.parent_stack))
            .into_iter()
            .flat_map(|select| {
                select.recursive_crawl(
                    const { &SyntaxSet::new(&[SyntaxKind::WildcardIdentifier]) },
                    true,
                    &SUBQUERY,
                    false,
                )
            })
            .filter_map(|wildcard| {
                let parts = object_name_parts(&wildcard);
                let qualifier = schema_of(&parts);
                // A bare `*` returns the truncated column of every view in FROM.
                let truncated: Vec<String> = truncated_columns
                    .iter()
                    .filter(|(source, _)| qualifier.is_none_or(|qualifier| qualifier == source))
                    .map(|(_, column)| column.to_uppercase())
                    .unique()
                    .collect();
                if truncated.is_empty() {
                    return None;
                }
                Some(LintResult::new(
                    Some(wildcard.clone()),
                    Vec::new(),
                    Some(format!(
                        "{} returns {}, which {} at 4000 characters; use OBJECT_DEFINITION() \
                         or sys.sql_modules.",
                        wildcard.raw(),
                        truncated.join(", "),
                        if truncated.len() == 1 {
                            "stops"
                        } else {
                            "stop"
                        }
                    )),
                    None,
                ))
            });

        columns.chain(wildcards).collect()
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(const { SyntaxSet::new(&[SyntaxKind::SelectStatement]) }).into()
    }
}

/// Whether the SELECT is the subquery of an EXISTS, which reads no columns.
fn is_exists_subquery(parent_stack: &[ErasedSegment]) -> bool {
    matches!(
        parent_stack,
        [.., expression, bracketed]
            if bracketed.is_type(SyntaxKind::Bracketed) && has_keyword(expression, "EXISTS")
    )
}
