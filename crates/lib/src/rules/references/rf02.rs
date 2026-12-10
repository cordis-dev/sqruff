use hashbrown::{HashMap, HashSet};
use itertools::Itertools;
use regex::Regex;
use smol_str::SmolStr;
use sqruff_lib_core::dialects::common::{AliasInfo, ColumnAliasInfo};
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::parser::segments::ErasedSegment;
use sqruff_lib_core::parser::segments::object_reference::ObjectReferenceSegment;
use sqruff_lib_core::utils::analysis::select::get_select_statement_info;

use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased as _, ErasedRule, LintResult, Rule, RuleGroups};
use crate::rules::aliasing::al04::RuleAL04;
use crate::rules::tsql::TRIGGER_TABLES;
use crate::utils::identifers::enclosing_cte_names;

use super::postgres_order_by_alias_references;

#[derive(Clone, Debug, Default)]
pub struct RuleRF02Config {
    ignore_words: Vec<String>,
    ignore_words_regex: Vec<Regex>,
    subqueries_ignore_external_references: bool,
    require_table_aliases: bool,
}

impl RuleRF02Config {
    fn is_ignored(&self, raw: &str) -> bool {
        self.ignore_words.contains(&raw.to_lowercase())
            || self
                .ignore_words_regex
                .iter()
                .any(|regex| regex.is_match(raw))
    }
}

#[derive(Clone, Debug)]
pub struct RuleRF02 {
    base: RuleAL04<RuleRF02Config>,
}

impl Default for RuleRF02 {
    fn default() -> Self {
        Self {
            base: RuleAL04 {
                lint_references_and_aliases: Self::lint_references_and_aliases,
                context: RuleRF02Config::default(),
            },
        }
    }
}

impl Rule for RuleRF02 {
    fn load_from_config(&self, config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        let ignore_words = config["ignore_words"]
            .map(|it| {
                it.as_array()
                    .unwrap()
                    .iter()
                    .map(|it| it.as_string().unwrap().to_lowercase())
                    .collect()
            })
            .unwrap_or_default();

        let ignore_words_regex = config["ignore_words_regex"]
            .map(|it| {
                it.as_array()
                    .unwrap()
                    .iter()
                    .map(|it| Regex::new(it.as_string().unwrap()).unwrap())
                    .collect()
            })
            .unwrap_or_default();

        let subqueries_ignore_external_references = config["subqueries_ignore_external_references"]
            .as_bool()
            .unwrap_or(false);

        let require_table_aliases = config["require_table_aliases"].as_bool().unwrap_or(false);

        Ok(Self {
            base: RuleAL04 {
                lint_references_and_aliases: Self::lint_references_and_aliases,
                context: RuleRF02Config {
                    ignore_words,
                    ignore_words_regex,
                    subqueries_ignore_external_references,
                    require_table_aliases,
                },
            },
        }
        .erased())
    }

    fn name(&self) -> &'static str {
        "references.qualification"
    }

    fn description(&self) -> &'static str {
        "References should be qualified if select has more than one referenced table/view."
    }

    fn long_description(&self) -> &'static str {
        r"
**Anti-pattern**

In this example, the reference `vee` has not been declared, and the variables `a` and `b` are potentially ambiguous.

```sql
SELECT a, b
FROM foo
LEFT JOIN vee ON vee.a = foo.a
```

**Best practice**

Add the references.

```sql
SELECT foo.a, vee.b
FROM foo
LEFT JOIN vee ON vee.a = foo.a
```

With `require_table_aliases`, a table without an alias in a select with more
than one table is reported too. CTEs, table variables and the T-SQL trigger
tables `inserted` and `deleted` are not reported.
"
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::References]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        self.base.eval(context)
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(const { SyntaxSet::new(&[SyntaxKind::SelectStatement]) }).into()
    }
}

impl RuleRF02 {
    fn row_reference_key(segment: &ErasedSegment, dialect: DialectKind) -> String {
        let normalized = segment.raw_normalized();
        let quoted = segment.is_type(SyntaxKind::QuotedIdentifier)
            || segment
                .get_raw_segments()
                .iter()
                .any(|part| part.is_type(SyntaxKind::QuotedIdentifier));

        if quoted && matches!(dialect, DialectKind::Postgres | DialectKind::Redshift) {
            normalized.to_string()
        } else {
            normalized.to_lowercase()
        }
    }

    /// Get any BigQuery variables declared in the linted file.
    ///
    /// BigQuery declarations are limited to the top level or the beginning of a
    /// `BEGIN` block, so collecting them from the file root avoids treating later
    /// uses as ambiguous column references.
    fn find_sql_variables(rule_context: &RuleContext) -> HashSet<String> {
        if rule_context.dialect.name != DialectKind::Bigquery {
            return HashSet::new();
        }

        let Some(root_segment) = rule_context.parent_stack.first() else {
            return HashSet::new();
        };

        root_segment
            .recursive_crawl(
                const { &SyntaxSet::new(&[SyntaxKind::DeclareSegment]) },
                true,
                &SyntaxSet::EMPTY,
                true,
            )
            .into_iter()
            .flat_map(|declare| declare.segments().to_vec())
            .filter(|identifier| {
                matches!(
                    identifier.get_type(),
                    SyntaxKind::Identifier
                        | SyntaxKind::NakedIdentifier
                        | SyntaxKind::QuotedIdentifier
                )
            })
            .map(|identifier| identifier.raw().to_lowercase())
            .collect()
    }

    fn unaliased_tables(
        table_aliases: &[AliasInfo],
        rule_context: &RuleContext,
        context: &RuleRF02Config,
    ) -> Vec<LintResult> {
        if table_aliases.len() <= 1 {
            return Vec::new();
        }

        let cte_names: HashSet<String> = enclosing_cte_names(&rule_context.parent_stack).collect();
        let is_tsql = rule_context.dialect.name == DialectKind::Tsql;

        table_aliases
            .iter()
            .filter(|alias| !alias.aliased)
            .filter_map(|alias| {
                let table = alias.object_reference.as_ref()?;
                // A table variable has an empty ref_str, so test its raw name instead.
                // Only a name without a schema can be a CTE or a trigger table:
                // ref_str is just its last part.
                let unqualified_name =
                    (!table.reference().is_qualified()).then(|| alias.ref_str.to_lowercase());
                let is_exempt = table.raw().starts_with('@')
                    || context.is_ignored(table.raw())
                    || unqualified_name.is_some_and(|name| {
                        cte_names.contains(&name)
                            || (is_tsql && TRIGGER_TABLES.contains(&name.as_str()))
                    });
                (!is_exempt).then_some(table)
            })
            .map(|table| {
                LintResult::new(
                    Some(table.clone()),
                    Vec::new(),
                    Some(format!(
                        "Table {} has no alias in a select with more than one table/view.",
                        table.raw()
                    )),
                    None,
                )
            })
            .collect()
    }

    /// Determine if a subquery is part of the `from` clause.
    ///
    /// Any subqueries in the `from_clause` should be ignored, unless they are a
    /// nested correlated query (i.e. inside a `where_clause`).
    fn is_root_from_clause(rule_context: &RuleContext) -> bool {
        for x in rule_context.parent_stack.iter().rev() {
            if x.is_type(SyntaxKind::FromClause) {
                return true;
            } else if x.is_type(SyntaxKind::WhereClause) {
                return false;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn lint_references_and_aliases(
        mut table_aliases: Vec<AliasInfo>,
        standalone_aliases: Vec<SmolStr>,
        references: Vec<ObjectReferenceSegment>,
        col_aliases: Vec<ColumnAliasInfo>,
        using_cols: Vec<SmolStr>,
        parent_select: Option<ErasedSegment>,
        rule_context: &RuleContext,
        context: &RuleRF02Config,
    ) -> Vec<LintResult> {
        // Do not remove: require_table_aliases replaces TSQLLint's multi-table-alias rule.
        let mut violation_buff = if context.require_table_aliases {
            Self::unaliased_tables(&table_aliases, rule_context, context)
        } else {
            Vec::new()
        };

        let parent_select_info = parent_select.and_then(|parent| {
            get_select_statement_info(&parent, rule_context.dialect.into(), true)
        });
        if let Some(parent_select_info) = parent_select_info {
            // If we are looking at a subquery, include any table references
            // from the parent (outer) select.
            for table_alias in parent_select_info.table_aliases {
                let is_from = Self::is_root_from_clause(rule_context);
                if !table_alias
                    .from_expression_element
                    .path_to(&rule_context.segment)
                    .is_empty()
                    || is_from
                    || context.subqueries_ignore_external_references
                {
                    // Skip the subquery alias itself, or if the subquery is
                    // inside a `from`/`join` clause that isn't a nested
                    // `where` clause.
                    continue;
                }
                table_aliases.push(table_alias);
            }
        }

        if table_aliases.len() <= 1 {
            return violation_buff;
        }

        let sql_variables = Self::find_sql_variables(rule_context);
        let dialect = rule_context.dialect.name;
        let order_by_aliases = postgres_order_by_alias_references(&rule_context.segment, dialect);
        let row_reference_aliases: HashSet<_> = if matches!(
            dialect,
            DialectKind::Bigquery | DialectKind::Postgres | DialectKind::Redshift
        ) {
            table_aliases
                .iter()
                .filter_map(|alias| {
                    alias
                        .segment
                        .as_ref()
                        .map(|segment| Self::row_reference_key(segment, dialect))
                })
                .collect()
        } else {
            HashSet::new()
        };

        for r in references {
            if order_by_aliases.contains(&r.0.id()) {
                continue;
            }

            if context.is_ignored(r.0.raw()) || sql_variables.contains(&r.0.raw().to_lowercase()) {
                continue;
            }

            let this_ref_type = r.qualification();
            let col_alias_names = col_aliases
                .iter()
                .filter_map(|c| {
                    if !c.column_reference_segments.contains(&r.0) {
                        Some(c.alias_identifier_name.as_str())
                    } else {
                        None
                    }
                })
                .collect_vec();

            if this_ref_type == "unqualified"
                && !col_alias_names.contains(&r.0.raw().as_ref())
                && !using_cols.contains(r.0.raw())
                && !standalone_aliases.contains(r.0.raw())
                && !row_reference_aliases.contains(&Self::row_reference_key(&r.0, dialect))
            {
                violation_buff.push(LintResult::new(
                    r.0.clone().into(),
                    Vec::new(),
                    format!(
                        "Unqualified reference {} found in select with more than one referenced \
                         table/view.",
                        r.0.raw()
                    )
                    .into(),
                    None,
                ));
            }
        }

        violation_buff
    }
}
