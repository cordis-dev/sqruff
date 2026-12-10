use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::parser::segments::ErasedSegment;

pub fn identifiers_policy_applicable(policy: &str, parent_stack: &[ErasedSegment]) -> bool {
    match policy {
        "all" => true,
        "none" => false,
        _ => {
            let is_alias = parent_stack.iter().any(|segment| {
                [
                    SyntaxKind::AliasExpression,
                    SyntaxKind::ColumnDefinition,
                    SyntaxKind::WithCompoundStatement,
                ]
                .into_iter()
                .any(|it| segment.is_type(it))
            });
            let is_inside_from = parent_stack
                .iter()
                .any(|segment| segment.is_type(SyntaxKind::FromClause));

            match policy {
                "aliases" if is_alias => true,
                "column_aliases" if is_alias => !is_inside_from,
                "table_aliases" if is_alias => is_inside_from,
                _ => false,
            }
        }
    }
}

/// The lowercased names of the CTEs of every WITH that holds the segment.
pub fn enclosing_cte_names(parent_stack: &[ErasedSegment]) -> impl Iterator<Item = String> + '_ {
    parent_stack
        .iter()
        .filter(|parent| parent.is_type(SyntaxKind::WithCompoundStatement))
        .flat_map(|with| {
            with.children(const { &SyntaxSet::new(&[SyntaxKind::CommonTableExpression]) })
                .filter_map(|cte| cte.segments().iter().find(|part| part.is_code()))
                .map(|name| name.raw_normalized().to_lowercase())
        })
}
