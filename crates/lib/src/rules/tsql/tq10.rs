use hashbrown::HashMap;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::parser::segments::ErasedSegment;

use super::{file_table_writes, report_unfiltered, same_table, table_writes_run_with};
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

#[derive(Clone, Debug, Default)]
pub struct RuleTQ10;

impl Rule for RuleTQ10 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ10.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.delete_without_where"
    }

    fn description(&self) -> &'static str {
        "DELETE without WHERE removes every row of the table."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

A `DELETE` without `WHERE` removes every row, which is rarely intended.

```sql
DELETE FROM dbo.Orders;
```

**Best practice**

Filter the rows to delete.

```sql
DELETE FROM dbo.Orders WHERE created < '2020-01-01';
```

Deletes from `#temp` tables and table variables, deletes filtered by a
`JOIN` or limited by `TOP`, deletes through a CTE, tables that the same file
fills again later (with `INSERT`, or a `MERGE` that inserts), and deletes
inside an `IF` that checks the schema (a migration step) are allowed. A fill inside a
`CREATE PROCEDURE`, `FUNCTION` or `TRIGGER` counts only for a delete in the same body.
"#
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Tsql]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        report_unfiltered(context, self.description(), is_refilled_later)
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(const { SyntaxSet::new(&[SyntaxKind::DeleteStatement]) }).into()
    }
}

fn is_refilled_later(context: &RuleContext, table: &[String]) -> bool {
    let start = context.segment.get_start_loc();
    table_writes_run_with(
        context,
        &file_table_writes(context),
        const { &SyntaxSet::new(&[SyntaxKind::InsertStatement, SyntaxKind::MergeStatement]) },
    )
    .any(|write| {
        write.statement.get_start_loc() > start
            && same_table(&write.table, table)
            && can_insert(&write.statement)
    })
}

/// A MERGE refills the table only with a WHEN NOT MATCHED ... THEN INSERT action.
fn can_insert(write: &ErasedSegment) -> bool {
    !write.is_type(SyntaxKind::MergeStatement)
        || write
            .descendant_type_set()
            .contains(SyntaxKind::MergeInsertClause)
}
