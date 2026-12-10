use hashbrown::HashMap;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::parser::segments::ErasedSegment;

use super::has_keyword;
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

const STATEMENT: SyntaxSet = SyntaxSet::new(&[SyntaxKind::Statement]);
const DATA_CHANGES: SyntaxSet = SyntaxSet::new(&[
    SyntaxKind::InsertStatement,
    SyntaxKind::UpdateStatement,
    SyntaxKind::DeleteStatement,
    SyntaxKind::MergeStatement,
]);
/// A SELECT, or a UNION, EXCEPT or INTERSECT of them.
const QUERIES: SyntaxSet =
    SyntaxSet::new(&[SyntaxKind::SelectStatement, SyntaxKind::SetExpression]);
const CTE_BODIES: SyntaxSet = DATA_CHANGES.union(&QUERIES);
const BRACKETED: SyntaxSet = SyntaxSet::new(&[SyntaxKind::Bracketed]);
const BRACKETED_QUERIES: SyntaxSet = QUERIES.union(&BRACKETED);
const WITH_BODIES: SyntaxSet = CTE_BODIES.union(&BRACKETED);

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
        "Procedures that return rows after changing data, and triggers that change data, should SET NOCOUNT ON."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

Without `SET NOCOUNT ON`, every data change in a procedure or trigger sends a
row count message to the client. Row counts from a trigger are added to the
caller's count, so an `UPDATE` of one row reports two, which breaks the row
count checks that ORMs rely on. A procedure that changes data and then
returns rows sends the row count first, so clients such as pyodbc and JDBC
read it instead of the rows and fail with "No results" or "not a result set".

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

Procedures that only change data, or only read it, are not reported.
`SELECT ... INTO` counts as a change, `SELECT` into variables does not return
rows, and `OUTPUT` or `FETCH` without `INTO` does.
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
        let is_trigger = context.segment.is_type(SyntaxKind::CreateTrigger);
        if !sends_row_count(&body, is_trigger) {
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
            Some(if is_trigger {
                "Triggers should SET NOCOUNT ON before they change data.".into()
            } else {
                "Procedures that return rows after changing data should SET NOCOUNT ON before the first change."
                    .into()
            }),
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

/// Whether the body sends a row count the caller sees: any counted change in a
/// trigger, or rows returned after a counted change in a procedure.
fn sends_row_count(body: &ErasedSegment, is_trigger: bool) -> bool {
    // In document order, so the last NOCOUNT SET before a statement is the one in force.
    let mut nocount = false;
    let mut counted_change = false;
    for statement in body.recursive_crawl(&STATEMENT, true, &SyntaxSet::EMPTY, false) {
        let Some(inner) = statement_body(&statement) else {
            continue;
        };
        if inner.is_type(SyntaxKind::SetSegment) {
            nocount = nocount_setting(&inner).unwrap_or(nocount);
        } else if counted_change && returns_rows(&inner) {
            return true;
        } else if !nocount && changes_data(&inner) {
            if is_trigger {
                return true;
            }
            counted_change = true;
        }
    }
    false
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

/// The statement itself, or the statement after the CTEs of a WITH, without brackets.
fn statement_body(statement: &ErasedSegment) -> Option<ErasedSegment> {
    let mut inner = statement
        .segments()
        .iter()
        .find(|child| child.is_code())?
        .clone();
    if inner.is_type(SyntaxKind::WithCompoundStatement) {
        inner = inner.child(&WITH_BODIES)?;
    }
    while inner.is_type(SyntaxKind::Bracketed) {
        inner = inner.child(&BRACKETED_QUERIES)?;
    }
    Some(inner)
}

/// A SELECT changes data only when it fills a table with INTO.
fn changes_data(statement: &ErasedSegment) -> bool {
    let kind = statement.get_type();
    if QUERIES.contains(kind) {
        fills_table(statement)
    } else {
        DATA_CHANGES.contains(kind)
    }
}

fn returns_rows(statement: &ErasedSegment) -> bool {
    let kind = statement.get_type();
    if QUERIES.contains(kind) {
        !fills_table(statement) && !assigns_variables(statement)
    } else if DATA_CHANGES.contains(kind) {
        output_clause(statement).is_some_and(|output| !has_keyword(&output, "INTO"))
    } else if kind == SyntaxKind::FetchCursorStatement {
        !has_keyword(statement, "INTO")
    } else {
        false
    }
}

/// A query that fills a table with INTO, which only its first SELECT can hold.
fn fills_table(query: &ErasedSegment) -> bool {
    first_select(query)
        .and_then(|select| select.child(&const { SyntaxSet::new(&[SyntaxKind::IntoTableClause]) }))
        .is_some()
}

/// The SELECT itself, or the first SELECT of a UNION, EXCEPT or INTERSECT.
fn first_select(query: &ErasedSegment) -> Option<ErasedSegment> {
    if query.is_type(SyntaxKind::SelectStatement) {
        Some(query.clone())
    } else {
        query.child(&const { SyntaxSet::new(&[SyntaxKind::SelectStatement]) })
    }
}

/// The OUTPUT clause of a data change; MERGE puts it after its WHEN clauses.
fn output_clause(statement: &ErasedSegment) -> Option<ErasedSegment> {
    const OUTPUT: SyntaxSet = SyntaxSet::new(&[SyntaxKind::OutputClause]);
    statement.child(&OUTPUT).or_else(|| {
        statement
            .child(&const { SyntaxSet::new(&[SyntaxKind::MergeMatch]) })?
            .child(&OUTPUT)
    })
}

fn assigns_variables(select: &ErasedSegment) -> bool {
    let Some(clause) = select.child(&const { SyntaxSet::new(&[SyntaxKind::SelectClause]) }) else {
        return false;
    };
    clause
        .children(&const { SyntaxSet::new(&[SyntaxKind::SelectClauseElement]) })
        .any(|element| {
            element
                .child(&const { SyntaxSet::new(&[SyntaxKind::SelectVariableAssignment]) })
                .is_some()
        })
}
