use hashbrown::{HashMap, HashSet};
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};

use super::{
    file_table_writes, has_keyword, identifier_name, object_name_parts, report_unfiltered,
    same_table, table_writes_run_with,
};
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

#[derive(Clone, Debug, Default)]
pub struct RuleTQ11;

impl Rule for RuleTQ11 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ11.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.update_without_where"
    }

    fn description(&self) -> &'static str {
        "UPDATE without WHERE changes every row of the table."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

An `UPDATE` without `WHERE` changes every row, which is rarely intended.

```sql
UPDATE dbo.Orders SET status = 'closed';
```

**Best practice**

Filter the rows to change.

```sql
UPDATE dbo.Orders SET status = 'closed' WHERE id = @id;
```

Updates of `#temp` tables and table variables, updates filtered by a `JOIN`
or limited by `TOP`, updates through a CTE, and backfills of a column that
the same file added earlier with `ALTER TABLE ... ADD`, and updates inside an
`IF` that checks the schema (a migration step) are allowed.
"#
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Tsql]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        report_unfiltered(context, self.description(), is_backfill)
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(const { SyntaxSet::new(&[SyntaxKind::UpdateStatement]) }).into()
    }
}

/// Whether every column the UPDATE sets was added to its table earlier by the same script
/// or routine body.
fn is_backfill(context: &RuleContext, table: &[String]) -> bool {
    let start = context.segment.get_start_loc();
    let added = table_writes_run_with(
        context,
        &file_table_writes(context),
        const { &SyntaxSet::new(&[SyntaxKind::AlterTableStatement]) },
    )
    .filter(|alter| {
        alter.statement.get_start_loc() < start
            && has_keyword(&alter.statement, "ADD")
            && same_table(&alter.table, table)
    })
    .flat_map(|alter| {
        alter
            .statement
            .children(const { &SyntaxSet::new(&[SyntaxKind::ColumnDefinition]) })
            .filter_map(|column| {
                column
                    .segments()
                    .iter()
                    .find(|part| part.is_code())
                    .map(identifier_name)
            })
    })
    .collect::<HashSet<_>>();
    if added.is_empty() {
        return false;
    }
    let mut set_columns = context
        .segment
        .children(const { &SyntaxSet::new(&[SyntaxKind::SetClauseList]) })
        .flat_map(|list| list.children(const { &SyntaxSet::new(&[SyntaxKind::SetClause]) }))
        .peekable();
    set_columns.peek().is_some()
        && set_columns.all(|clause| {
            clause
                .child(&const { SyntaxSet::new(&[SyntaxKind::ColumnReference]) })
                .and_then(|column| object_name_parts(&column).pop())
                .is_some_and(|column| added.contains(&column))
        })
}
