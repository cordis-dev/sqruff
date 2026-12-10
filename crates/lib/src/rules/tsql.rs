use std::rc::Rc;

use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::parser::segments::ErasedSegment;

use crate::core::rules::context::RuleContext;
use crate::core::rules::{ErasedRule, LintResult};
use crate::utils::identifers::enclosing_cte_names;

pub mod tq02;
pub mod tq03;
pub mod tq04;
pub mod tq05;
pub mod tq06;
pub mod tq07;
pub mod tq08;
pub mod tq09;
pub mod tq10;
pub mod tq11;
pub mod tq12;
pub mod tq13;

pub fn rules() -> Vec<ErasedRule> {
    use crate::core::rules::Erased as _;

    vec![
        tq02::RuleTQ02.erased(),
        tq03::RuleTQ03.erased(),
        tq04::RuleTQ04::default().erased(),
        // Do not remove TQ05-TQ13: they replace the matching TSQLLint rules.
        tq05::RuleTQ05.erased(),
        tq06::RuleTQ06.erased(),
        tq07::RuleTQ07.erased(),
        tq08::RuleTQ08.erased(),
        tq09::RuleTQ09.erased(),
        tq10::RuleTQ10.erased(),
        tq11::RuleTQ11.erased(),
        tq12::RuleTQ12.erased(),
        tq13::RuleTQ13.erased(),
    ]
}

const SUBQUERY: SyntaxSet = SyntaxSet::new(&[SyntaxKind::SelectStatement]);
const SYSTEM_SCHEMAS: &[&str] = &["sys", "information_schema"];
/// The pseudo-tables a DML trigger reads its changed rows from.
pub(crate) const TRIGGER_TABLES: &[&str] = &["inserted", "deleted"];

fn code_children(segment: &ErasedSegment) -> Vec<ErasedSegment> {
    segment
        .segments()
        .iter()
        .filter(|child| child.is_code())
        .cloned()
        .collect()
}

/// The lowercased name of an identifier, without `[]` or `""` quotes.
fn identifier_name(segment: &ErasedSegment) -> String {
    segment.raw_normalized().to_lowercase()
}

fn object_name_parts(reference: &ErasedSegment) -> Vec<String> {
    reference
        .segments()
        .iter()
        .filter(|part| part.is_code() && !part.is_type(SyntaxKind::Dot))
        .map(identifier_name)
        .collect()
}

fn table_reference_parts(table_reference: &ErasedSegment) -> Vec<String> {
    match table_reference.child(&const { SyntaxSet::new(&[SyntaxKind::ObjectReference]) }) {
        Some(reference) => object_name_parts(&reference),
        None => vec![identifier_name(table_reference)],
    }
}

fn is_temporary_table(parts: &[String]) -> bool {
    parts
        .last()
        .is_some_and(|name| name.starts_with('#') || name.starts_with('@'))
}

/// Whether two names can mean the same table: the names match, and so do the schema,
/// database and server parts that both of them give.
fn same_table(left: &[String], right: &[String]) -> bool {
    !left.is_empty()
        && !right.is_empty()
        && left
            .iter()
            .rev()
            .zip(right.iter().rev())
            .all(|(l, r)| l == r)
}

fn schema_of(parts: &[String]) -> Option<&String> {
    parts.len().checked_sub(2).map(|index| &parts[index])
}

fn is_system_table(parts: &[String]) -> bool {
    schema_of(parts).is_some_and(|schema| SYSTEM_SCHEMAS.contains(&schema.as_str()))
}

/// The segments of `kinds` in the statement's FROM clauses, outside subqueries.
fn from_clause_descendants<'a>(
    statement: &'a ErasedSegment,
    kinds: &'a SyntaxSet,
) -> impl Iterator<Item = ErasedSegment> + 'a {
    statement
        .children(const { &SyntaxSet::new(&[SyntaxKind::FromClause]) })
        .flat_map(move |from_clause| from_clause.recursive_crawl(kinds, true, &SUBQUERY, false))
}

fn direct_table_reference(statement: &ErasedSegment) -> Option<ErasedSegment> {
    statement.child(&const { SyntaxSet::new(&[SyntaxKind::TableReference]) })
}

fn has_keyword(segment: &ErasedSegment, keyword: &str) -> bool {
    segment
        .segments()
        .iter()
        .any(|child| child.is_keyword(keyword))
}

fn function_name(function: &ErasedSegment) -> String {
    function
        .child(&const { SyntaxSet::new(&[SyntaxKind::FunctionName]) })
        .map(|name| name.raw().to_uppercase())
        .unwrap_or_default()
}

/// The code segments between a function's brackets.
fn arguments(function: &ErasedSegment) -> Vec<ErasedSegment> {
    function
        .child(&const { SyntaxSet::new(&[SyntaxKind::FunctionContents]) })
        .and_then(|contents| contents.child(&const { SyntaxSet::new(&[SyntaxKind::Bracketed]) }))
        .map(|arguments| code_children(&arguments))
        .unwrap_or_default()
}

/// The FROM element a T-SQL DELETE or UPDATE changes, found by the alias or table it names.
fn target_element(statement: &ErasedSegment, target: &[String]) -> Option<ErasedSegment> {
    let elements: Vec<_> = from_clause_descendants(
        statement,
        const { &SyntaxSet::new(&[SyntaxKind::FromExpressionElement]) },
    )
    .collect();
    elements
        .iter()
        .find(|element| matches!(target, [name] if element_alias(element).as_ref() == Some(name)))
        .or_else(|| {
            elements.iter().find(|element| {
                element_table(element).is_some_and(|table| same_table(&table, target))
            })
        })
        .cloned()
}

/// The name a FROM element is given by its alias.
fn element_alias(element: &ErasedSegment) -> Option<String> {
    element
        .child(&const { SyntaxSet::new(&[SyntaxKind::AliasExpression]) })
        .and_then(|alias| {
            alias
                .segments()
                .iter()
                .rev()
                .find(|child| child.is_code())
                .map(identifier_name)
        })
}

/// The name parts of the table a FROM element reads.
fn element_table(element: &ErasedSegment) -> Option<Vec<String>> {
    element
        .child(&const { SyntaxSet::new(&[SyntaxKind::TableExpression]) })?
        .child(&const { SyntaxSet::new(&[SyntaxKind::TableReference]) })
        .map(|table| table_reference_parts(&table))
}

/// Whether the joins of the statement's FROM clause can leave out rows of `target`.
///
/// LEFT, FULL and CROSS joins and OUTER APPLY keep every row of the tables before them,
/// and RIGHT, FULL and CROSS joins keep every row of the table they join, so they limit
/// nothing when they keep the target's side.
fn joins_limit_target(statement: &ErasedSegment, target: Option<&ErasedSegment>) -> bool {
    // A target missing from the FROM clause is cross-joined with it, so no row is left out.
    let Some(target) = target else {
        return false;
    };
    let is_target = |element: &ErasedSegment| element.get_start_loc() == target.get_start_loc();
    // Comma-separated FROM expressions are cross-joined, so only the joins of the
    // expression that holds the target can leave out its rows.
    let Some(from_expression) = statement
        .child(&const { SyntaxSet::new(&[SyntaxKind::FromClause]) })
        .and_then(|from| {
            from.children(const { &SyntaxSet::new(&[SyntaxKind::FromExpression]) })
                .find(|expression| {
                    expression
                        .recursive_crawl(
                            const { &SyntaxSet::new(&[SyntaxKind::FromExpressionElement]) },
                            true,
                            &SUBQUERY,
                            false,
                        )
                        .iter()
                        .any(is_target)
                })
                .cloned()
        })
    else {
        return false;
    };
    let joins = from_expression.recursive_crawl(
        const { &SyntaxSet::new(&[SyntaxKind::JoinClause]) },
        true,
        &SUBQUERY,
        false,
    );
    if joins.is_empty() {
        return false;
    }
    let keeps_both_sides = |join: &ErasedSegment| {
        has_keyword(join, "FULL") || (has_keyword(join, "CROSS") && has_keyword(join, "JOIN"))
    };
    let keeps_earlier_tables = |join: &ErasedSegment| {
        keeps_both_sides(join)
            || has_keyword(join, "LEFT")
            || (has_keyword(join, "OUTER") && has_keyword(join, "APPLY"))
    };
    let keeps_joined_table =
        |join: &ErasedSegment| keeps_both_sides(join) || has_keyword(join, "RIGHT");
    let target_join = joins.iter().position(|join| {
        join.child(&const { SyntaxSet::new(&[SyntaxKind::FromExpressionElement]) })
            .is_some_and(|element| is_target(&element))
    });
    match target_join {
        Some(index) => {
            !keeps_joined_table(&joins[index])
                || !joins[index + 1..].iter().all(keeps_earlier_tables)
        }
        None => {
            let first_element = from_expression
                .child(&const { SyntaxSet::new(&[SyntaxKind::FromExpressionElement]) });
            !first_element.is_some_and(|first| is_target(&first))
                || !joins.iter().all(keeps_earlier_tables)
        }
    }
}

/// Whether `table` names a CTE of a WITH that holds the statement.
fn is_cte_name(parent_stack: &[ErasedSegment], table: &[String]) -> bool {
    let [name] = table else {
        return false;
    };
    enclosing_cte_names(parent_stack).any(|cte_name| cte_name == *name)
}

fn is_inside_schema_check(parent_stack: &[ErasedSegment]) -> bool {
    const SCHEMA_FUNCTIONS: &[&str] = &[
        "COL_LENGTH",
        "COLUMNPROPERTY",
        "OBJECT_ID",
        "OBJECTPROPERTY",
        "INDEXPROPERTY",
        "TYPE_ID",
    ];
    parent_stack
        .iter()
        .filter(|parent| parent.is_type(SyntaxKind::IfThenStatement))
        // The condition follows the IF keyword.
        .filter_map(|if_statement| {
            if_statement
                .segments()
                .iter()
                .filter(|child| child.is_code())
                .nth(1)
        })
        .any(|condition| {
            condition
                .recursive_crawl(
                    const { &SyntaxSet::new(&[SyntaxKind::TableReference, SyntaxKind::Function]) },
                    true,
                    &SyntaxSet::EMPTY,
                    false,
                )
                .iter()
                .any(|found| {
                    if found.is_type(SyntaxKind::TableReference) {
                        let parts = table_reference_parts(found);
                        // tempdb.sys.objects lists temporary tables, not the schema.
                        is_system_table(&parts)
                            && !(parts.len() >= 3 && parts[parts.len() - 3] == "tempdb")
                    } else {
                        let name = function_name(found);
                        SCHEMA_FUNCTIONS.contains(&name.as_str())
                            && !first_argument_names_temporary_object(found)
                    }
                })
        })
}

/// Whether a function's first argument is a string naming a temporary table, as in
/// `OBJECT_ID('tempdb..#x')`: such a check tests a temporary table, not the schema.
fn first_argument_names_temporary_object(function: &ErasedSegment) -> bool {
    let Some(argument) = arguments(function)
        .into_iter()
        .find(|argument| argument.is_type(SyntaxKind::Expression))
    else {
        return false;
    };
    let text = argument.raw().trim().to_lowercase();
    let Some(name) = text
        .strip_prefix('n')
        .unwrap_or(&text)
        .strip_prefix('\'')
        .and_then(|text| text.strip_suffix('\''))
    else {
        return false;
    };
    let parts: Vec<_> = name
        .split('.')
        .map(|part| part.trim_matches(|c| matches!(c, '[' | ']' | '"')))
        .collect();
    (parts.len() > 1 && parts[0] == "tempdb")
        || parts.last().is_some_and(|part| part.starts_with('#'))
}

/// The table a T-SQL DELETE or UPDATE changes when nothing limits the rows it touches.
fn unfiltered_target(context: &RuleContext) -> Option<Vec<String>> {
    let statement = &context.segment;
    if context.dialect.name != DialectKind::Tsql
        // WHERE CURRENT OF changes the one row the cursor is on.
        || statement
            .child(
                &const {
                    SyntaxSet::new(&[
                        SyntaxKind::WhereClause,
                        SyntaxKind::WhereCurrentOfCursorSegment,
                    ])
                },
            )
            .is_some()
        || has_keyword(statement, "TOP")
    {
        return None;
    }
    let named = table_reference_parts(&direct_table_reference(statement)?);
    let target = target_element(statement, &named);
    if joins_limit_target(statement, target.as_ref()) {
        return None;
    }
    let table = target.as_ref().and_then(element_table).unwrap_or(named);
    if is_temporary_table(&table)
        || is_cte_name(&context.parent_stack, &table)
        || is_inside_schema_check(&context.parent_stack)
    {
        return None;
    }
    Some(table)
}

/// Reports the T-SQL DELETE or UPDATE being linted when nothing limits the rows it
/// touches, unless `allowed` accepts its table.
fn report_unfiltered(
    context: &RuleContext,
    message: &str,
    allowed: impl Fn(&RuleContext, &[String]) -> bool,
) -> Vec<LintResult> {
    match unfiltered_target(context) {
        Some(table) if !allowed(context, &table) => vec![LintResult::new(
            Some(context.segment.clone()),
            Vec::new(),
            Some(message.into()),
            None,
        )],
        _ => Vec::new(),
    }
}

/// A statement that writes to a table: the statement, the table's name parts, and the
/// start of the procedure, function or trigger body that holds it.
struct TableWrite {
    statement: ErasedSegment,
    table: Vec<String>,
    body: Option<(usize, usize)>,
}

const ROUTINE_BODY: SyntaxSet = SyntaxSet::new(&[SyntaxKind::ProcedureStatement]);
const TABLE_WRITES: SyntaxSet = SyntaxSet::new(&[
    SyntaxKind::InsertStatement,
    SyntaxKind::MergeStatement,
    SyntaxKind::AlterTableStatement,
]);

/// The start of the procedure, function or trigger body that holds a segment.
fn routine_body(parent_stack: &[ErasedSegment]) -> Option<(usize, usize)> {
    parent_stack
        .iter()
        .rev()
        .find(|parent| ROUTINE_BODY.contains(parent.get_type()))
        .map(ErasedSegment::get_start_loc)
}

/// The writes of `kinds` that run in the same script or routine body as the statement
/// being linted. A write inside a CREATE PROCEDURE, FUNCTION or TRIGGER only defines it.
fn table_writes_run_with<'a>(
    context: &RuleContext,
    writes: &'a [TableWrite],
    kinds: &'a SyntaxSet,
) -> impl Iterator<Item = &'a TableWrite> {
    let body = routine_body(&context.parent_stack);
    writes
        .iter()
        .filter(move |write| write.body == body && kinds.contains(write.statement.get_type()))
}

/// The INSERT, MERGE and ALTER TABLE statements in the file and the tables they write.
///
/// Every unfiltered statement asks for them, so they are collected once per file and kept
/// in the rule's memory.
fn file_table_writes(context: &RuleContext) -> Rc<[TableWrite]> {
    #[derive(Clone)]
    struct FileTableWrites(Rc<[TableWrite]>);

    if let Some(FileTableWrites(writes)) = context.try_get::<FileTableWrites>() {
        return writes;
    }
    let writes: Rc<[TableWrite]> = match context.parent_stack.first() {
        Some(file) => {
            let bodies = file.recursive_crawl(&ROUTINE_BODY, false, &SyntaxSet::EMPTY, false);
            std::iter::once((file, None))
                .chain(bodies.iter().map(|body| (body, Some(body.get_start_loc()))))
                .flat_map(|(scope, body)| {
                    scope
                        .recursive_crawl(&TABLE_WRITES, true, &ROUTINE_BODY, false)
                        .into_iter()
                        .map(move |statement| (statement, body))
                })
                .filter_map(|(statement, body)| {
                    Some(TableWrite {
                        table: table_reference_parts(&direct_table_reference(&statement)?),
                        statement,
                        body,
                    })
                })
                .collect()
        }
        None => Rc::new([]),
    };
    context.set(FileTableWrites(writes.clone()));
    writes
}
