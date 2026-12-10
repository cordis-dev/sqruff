use hashbrown::HashMap;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::parser::segments::ErasedSegment;

use super::has_keyword;
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

/// The statements that can change data, and SET, which turns NOCOUNT on or off before them.
const DATA_CHANGES_AND_SETS: SyntaxSet = SyntaxSet::new(&[
    SyntaxKind::InsertStatement,
    SyntaxKind::UpdateStatement,
    SyntaxKind::DeleteStatement,
    SyntaxKind::MergeStatement,
    SyntaxKind::SelectStatement,
    SyntaxKind::SetSegment,
]);

#[derive(Clone, Debug, Default)]
pub struct RuleTQ12;

impl Rule for RuleTQ12 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ12.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.procedure_nocount"
    }

    fn description(&self) -> &'static str {
        "Procedures and triggers should SET NOCOUNT ON before they change data."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

Without `SET NOCOUNT ON`, every statement in a procedure or trigger sends a
row count to the client. Row counts from a trigger are added to the caller's
count, so an `UPDATE` of one row reports two, which breaks the row count
checks that ORMs rely on.

```sql
CREATE TRIGGER dbo.OrdersAudit ON dbo.Orders AFTER UPDATE AS
INSERT INTO dbo.OrdersHistory (id) SELECT id FROM inserted;
```

**Best practice**

Start the body with `SET NOCOUNT ON`.

```sql
CREATE TRIGGER dbo.OrdersAudit ON dbo.Orders AFTER UPDATE AS
BEGIN
    SET NOCOUNT ON;
    INSERT INTO dbo.OrdersHistory (id) SELECT id FROM inserted;
END
```

Procedures that only read data are not reported. `SELECT ... INTO` counts as a
change, and a change after `SET NOCOUNT OFF` is reported.
"#
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Tsql]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        if context.dialect.name != DialectKind::Tsql {
            return Vec::new();
        }
        let Some(body) = context
            .segment
            .child(&const { SyntaxSet::new(&[SyntaxKind::ProcedureStatement]) })
        else {
            return Vec::new();
        };
        // In document order, so the last NOCOUNT SET before a data change is the one in force.
        let mut nocount = false;
        let mut sends_row_count = false;
        for segment in body.recursive_crawl(&DATA_CHANGES_AND_SETS, true, &SyntaxSet::EMPTY, false)
        {
            if segment.is_type(SyntaxKind::SetSegment) {
                nocount = nocount_setting(&segment).unwrap_or(nocount);
            } else if !nocount && changes_data(&segment) {
                sends_row_count = true;
                break;
            }
        }
        if !sends_row_count {
            return Vec::new();
        }

        let anchor =
            context
                .segment
                .child(
                    &const {
                        SyntaxSet::new(&[SyntaxKind::ObjectReference, SyntaxKind::TriggerReference])
                    },
                )
                .unwrap_or_else(|| context.segment.clone());
        vec![LintResult::new(
            Some(anchor),
            Vec::new(),
            Some(self.description().into()),
            None,
        )]
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(
            const {
                SyntaxSet::new(&[
                    SyntaxKind::CreateProcedureStatement,
                    SyntaxKind::CreateTrigger,
                ])
            },
        )
        .into()
    }
}

/// Whether a SET turns NOCOUNT on (`Some(true)`) or off (`Some(false)`).
fn nocount_setting(set: &ErasedSegment) -> Option<bool> {
    if !has_keyword(set, "NOCOUNT") {
        return None;
    }
    let last = set.segments().iter().rev().find(|child| child.is_code())?;
    if last.is_keyword("ON") {
        Some(true)
    } else if last.is_keyword("OFF") {
        Some(false)
    } else {
        None
    }
}

/// A SELECT changes data only when it fills a table with INTO.
fn changes_data(statement: &ErasedSegment) -> bool {
    !statement.is_type(SyntaxKind::SelectStatement)
        || statement
            .child(&const { SyntaxSet::new(&[SyntaxKind::IntoTableClause]) })
            .is_some()
}
