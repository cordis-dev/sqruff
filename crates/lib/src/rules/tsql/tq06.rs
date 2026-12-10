use hashbrown::HashMap;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::parser::segments::ErasedSegment;

use super::{
    SUBQUERY, TRIGGER_TABLES, arguments, code_children, direct_table_reference, element_alias,
    element_table, from_clause_descendants, function_name, identifier_name, is_system_table,
    is_temporary_table, object_name_parts, schema_of, table_reference_parts,
};
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

const REWRITABLE_FUNCTIONS: &[&str] = &[
    "YEAR",
    "MONTH",
    "DAY",
    "DATEPART",
    "DATEADD",
    "DATEDIFF",
    "DATEDIFF_BIG",
    "EOMONTH",
    "DATETRUNC",
    "CAST",
    "CONVERT",
    "UPPER",
    "LOWER",
    "LTRIM",
    "RTRIM",
    "TRIM",
    "LEFT",
    "SUBSTRING",
    "ISNULL",
    "COALESCE",
    "ABS",
    "FLOOR",
    "CEILING",
    "ROUND",
];

#[derive(Clone, Debug, Default)]
pub struct RuleTQ06;

impl Rule for RuleTQ06 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ06.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.non_sargable"
    }

    fn description(&self) -> &'static str {
        "A function around a filtered column stops SQL Server from using an index on it."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

When a `WHERE` or `JOIN` condition wraps a column in a function, SQL Server
has to compute the function for every row, so it scans instead of seeking
an index on that column.

```sql
SELECT id FROM dbo.Orders WHERE YEAR(created) = 2024;
SELECT id FROM dbo.Users WHERE UPPER(name) = 'JANE';
```

**Best practice**

Compare the bare column, and move the work to the other side.

```sql
SELECT id FROM dbo.Orders WHERE created >= '2024-01-01' AND created < '2025-01-01';
SELECT id FROM dbo.Users WHERE name = 'JANE';
```

Only a function around a single column, compared with a value rather than
another column, is reported, and only functions with a known index-friendly
rewrite count: date parts, `DATEADD`, `DATEDIFF`, `CAST`, `CONVERT`,
`UPPER`, `LOWER`, trims, `LEFT`, `SUBSTRING` from the first character,
`ISNULL`, `COALESCE` and rounding. `CAST(column AS DATE)` is allowed, because SQL Server can still
seek an index through it. Negated conditions (`<>`, `NOT LIKE`, `NOT IN`)
scan anyway, and columns of table functions, `sys` views, temporary tables,
table variables and the trigger tables `inserted` and `deleted` rarely have
an index to use, so they are skipped.
"#
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Tsql]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        if context.dialect.name != DialectKind::Tsql {
            return Vec::new();
        }

        let mut predicates = context
            .segment
            .children(const { &SyntaxSet::new(&[SyntaxKind::WhereClause]) })
            .cloned()
            .collect::<Vec<_>>();
        predicates.extend(from_clause_descendants(
            &context.segment,
            const { &SyntaxSet::new(&[SyntaxKind::JoinOnCondition]) },
        ));
        // Only a function call in a predicate can be reported, so skip building the sources.
        if !predicates.iter().any(|predicate| {
            predicate
                .descendant_type_set()
                .contains(SyntaxKind::Function)
        }) {
            return Vec::new();
        }

        let sources = Sources::of(&context.segment);
        let mut functions = Vec::new();
        for predicate in &predicates {
            collect_non_sargable(predicate, &sources, &[], &mut functions);
        }

        functions
            .into_iter()
            .map(|function| {
                LintResult::new(
                    Some(function),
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
                    SyntaxKind::SelectStatement,
                    SyntaxKind::UpdateStatement,
                    SyntaxKind::DeleteStatement,
                ])
            },
        )
        .into()
    }
}

struct Sources {
    unindexed_by_name: HashMap<String, bool>,
    only_source_unindexed: bool,
}

impl Sources {
    fn of(statement: &ErasedSegment) -> Self {
        let mut unindexed_by_name = HashMap::new();
        // Whether each source the statement reads is unindexed.
        let mut sources_unindexed = Vec::new();
        for element in from_clause_descendants(
            statement,
            const { &SyntaxSet::new(&[SyntaxKind::FromExpressionElement]) },
        ) {
            let table = element_table(&element);
            let unindexed = match &table {
                Some(parts) => is_unindexed_table(parts),
                None => element
                    .child(&const { SyntaxSet::new(&[SyntaxKind::TableExpression]) })
                    .and_then(|expression| {
                        expression.child(&const { SyntaxSet::new(&[SyntaxKind::Function]) })
                    })
                    .is_some(),
            };
            // T-SQL cannot qualify a column with the name of an aliased table, so only the
            // alias names the source; letting the name in would overwrite another source's alias.
            let key = element_alias(&element).or_else(|| table.and_then(|mut parts| parts.pop()));
            if let Some(key) = key {
                unindexed_by_name.insert(key, unindexed);
            }
            sources_unindexed.push(unindexed);
        }
        if let Some(target) = direct_table_reference(statement) {
            let parts = table_reference_parts(&target);
            if let Some(name) = parts.last() {
                let unindexed = is_unindexed_table(&parts);
                unindexed_by_name.entry(name.clone()).or_insert(unindexed);
                if sources_unindexed.is_empty() {
                    sources_unindexed.push(unindexed);
                }
            }
        }
        let only_source_unindexed = sources_unindexed == [true];
        Sources {
            unindexed_by_name,
            only_source_unindexed,
        }
    }

    fn is_unindexed(&self, column: &[String]) -> bool {
        match schema_of(column) {
            Some(table) => self.unindexed_by_name.get(table).copied().unwrap_or(false),
            None => self.only_source_unindexed,
        }
    }
}

fn is_unindexed_table(parts: &[String]) -> bool {
    is_temporary_table(parts)
        || is_system_table(parts)
        || matches!(parts, [name] if TRIGGER_TABLES.contains(&name.as_str()))
}

/// The code segments before and after a nested expression in each expression that holds
/// it, from the outermost in.
type Enclosing<'a> = [(&'a [ErasedSegment], &'a [ErasedSegment])];

fn collect_non_sargable(
    segment: &ErasedSegment,
    sources: &Sources,
    enclosing: &Enclosing,
    found: &mut Vec<ErasedSegment>,
) {
    let children = code_children(segment);
    for (index, child) in children.iter().enumerate() {
        let (before, after) = (&children[..index], &children[index + 1..]);
        if child.is_type(SyntaxKind::Function) {
            if is_non_sargable(child, before, after, enclosing, sources) {
                found.push(child.clone());
            }
        } else if (child.is_type(SyntaxKind::Expression) || child.is_type(SyntaxKind::Bracketed))
            && !is_not(before.last())
        {
            let mut nested = enclosing.to_vec();
            nested.push((before, after));
            collect_non_sargable(child, sources, &nested, found);
        }
    }
}

fn is_non_sargable(
    function: &ErasedSegment,
    before: &[ErasedSegment],
    after: &[ErasedSegment],
    enclosing: &Enclosing,
    sources: &Sources,
) -> bool {
    if is_negated(before, after) {
        return false;
    }
    let Some(column) = single_rewritable_column(function) else {
        return false;
    };
    // The function may sit in parentheses or arithmetic on its own side, as in
    // `(YEAR(a.d)) + 1 = b.n`, so the comparison can be in an enclosing expression.
    let sides = std::iter::once((before, after)).chain(enclosing.iter().rev().copied());
    !sources.is_unindexed(&column)
        && !compared_with_column(sides.clone().map(|(_, after)| after.iter().collect()))
        && !compared_with_column(sides.map(|(before, _)| before.iter().rev().collect()))
}

/// Walking away from a function, level by level out, up to the nearest AND or OR: whether
/// the operand past the comparison reads a column. The operand may be arithmetic too.
fn compared_with_column<'a>(levels: impl Iterator<Item = Vec<&'a ErasedSegment>>) -> bool {
    let is_and_or = |segment: &ErasedSegment| {
        segment.is_type(SyntaxKind::BinaryOperator)
            && (segment.raw().eq_ignore_ascii_case("AND")
                || segment.raw().eq_ignore_ascii_case("OR"))
    };
    let is_comparison = |segment: &ErasedSegment| {
        segment.is_type(SyntaxKind::ComparisonOperator)
            || segment.is_keyword("LIKE")
            // The AND of BETWEEN is a keyword, so both bounds are read.
            || segment.is_keyword("BETWEEN")
            || segment.is_keyword("IN")
    };
    for side in levels {
        match side
            .iter()
            .position(|segment| is_and_or(segment) || is_comparison(segment))
        {
            Some(index) if is_comparison(side[index]) => {
                return side[index + 1..]
                    .iter()
                    .take_while(|segment| !is_and_or(segment))
                    .any(|segment| contains_column(segment));
            }
            Some(_) => return false,
            None => {}
        }
    }
    false
}

/// The name parts of the one column a rewritable function reads.
fn single_rewritable_column(function: &ErasedSegment) -> Option<Vec<String>> {
    let mut columns = Vec::new();
    if !collect_rewritable_columns(function, &mut columns) {
        return None;
    }
    let first_name = object_name_parts(columns.first()?);
    columns[1..]
        .iter()
        .all(|column| object_name_parts(column) == first_name)
        .then_some(first_name)
}

fn collect_rewritable_columns(function: &ErasedSegment, columns: &mut Vec<ErasedSegment>) -> bool {
    let arguments = arguments(function);
    is_rewritable(function, &arguments)
        && arguments
            .iter()
            .all(|argument| collect_argument_columns(argument, columns))
}

fn collect_argument_columns(segment: &ErasedSegment, columns: &mut Vec<ErasedSegment>) -> bool {
    if segment.is_type(SyntaxKind::ColumnReference) {
        columns.push(segment.clone());
        return true;
    }
    if segment.is_type(SyntaxKind::Function) {
        return !contains_column(segment) || collect_rewritable_columns(segment, columns);
    }
    if segment.is_type(SyntaxKind::SelectStatement) {
        return true;
    }
    segment
        .segments()
        .iter()
        .filter(|child| child.is_code())
        .all(|child| collect_argument_columns(child, columns))
}

fn contains_column(segment: &ErasedSegment) -> bool {
    !segment
        .recursive_crawl(
            const { &SyntaxSet::new(&[SyntaxKind::ColumnReference]) },
            true,
            &SUBQUERY,
            true,
        )
        .is_empty()
}

fn is_not(segment: Option<&ErasedSegment>) -> bool {
    segment.is_some_and(|segment| segment.is_keyword("NOT"))
}

fn is_negated(before: &[ErasedSegment], after: &[ErasedSegment]) -> bool {
    let is_not_equal = |segment: Option<&ErasedSegment>| {
        segment.is_some_and(|segment| {
            segment.is_type(SyntaxKind::ComparisonOperator)
                && matches!(
                    segment.raw().replace(char::is_whitespace, "").as_str(),
                    "<>" | "!="
                )
        })
    };
    is_not_equal(after.first())
        || is_not_equal(before.last())
        || is_not(after.first())
        || is_not(before.last())
        || is_not(before.iter().rev().nth(1))
}

fn is_rewritable(function: &ErasedSegment, arguments: &[ErasedSegment]) -> bool {
    let name = function_name(function);
    if !REWRITABLE_FUNCTIONS.contains(&name.as_str()) {
        return false;
    }
    match name.as_str() {
        "CAST" | "CONVERT" => !arguments
            .iter()
            .find(|argument| argument.is_type(SyntaxKind::DataType))
            .is_some_and(|data_type| {
                matches!(code_children(data_type).as_slice(), [name] if identifier_name(name) == "date")
            }),
        "SUBSTRING" => arguments
            .iter()
            .filter(|argument| argument.is_type(SyntaxKind::Expression))
            .nth(1)
            .is_some_and(|start| start.raw().trim() == "1"),
        _ => true,
    }
}
