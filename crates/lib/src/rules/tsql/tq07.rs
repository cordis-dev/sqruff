use hashbrown::HashMap;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};

use super::{direct_table_reference, has_keyword, table_reference_parts};
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

#[derive(Clone, Debug, Default)]
pub struct RuleTQ07;

impl Rule for RuleTQ07 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ07.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.temp_table_named_constraint"
    }

    fn description(&self) -> &'static str {
        "Constraints on temporary tables should not be named."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

Constraint names must be unique in `tempdb`, even though each session gets
its own `#temp` table. When two sessions run the same code at once, the
second one fails to create its table.

```sql
CREATE TABLE #orders (
    id INT CONSTRAINT PK_orders PRIMARY KEY
);
```

**Best practice**

Leave constraints on temporary tables unnamed, so SQL Server picks a unique
name.

```sql
CREATE TABLE #orders (
    id INT PRIMARY KEY
);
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
        let Some(table) = direct_table_reference(&context.segment) else {
            return Vec::new();
        };
        let is_local_temp_table = table_reference_parts(&table)
            .last()
            .is_some_and(|name| name.starts_with('#') && !name.starts_with("##"));
        if !is_local_temp_table {
            return Vec::new();
        }

        context
            .segment
            .recursive_crawl(
                const {
                    &SyntaxSet::new(&[
                        SyntaxKind::ColumnConstraintSegment,
                        SyntaxKind::TableConstraint,
                    ])
                },
                true,
                &SyntaxSet::EMPTY,
                false,
            )
            .into_iter()
            .filter(|constraint| has_keyword(constraint, "CONSTRAINT"))
            .map(|constraint| {
                LintResult::new(
                    Some(constraint),
                    Vec::new(),
                    Some(self.description().into()),
                    None,
                )
            })
            .collect()
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(
            const {
                SyntaxSet::new(&[
                    SyntaxKind::CreateTableStatement,
                    SyntaxKind::AlterTableStatement,
                ])
            },
        )
        .into()
    }
}
