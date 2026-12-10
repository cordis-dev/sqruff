use std::rc::Rc;

use hashbrown::HashMap;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::lint_fix::LintFix;
use sqruff_lib_core::parser::segments::ErasedSegment;

use super::{direct_table_reference, identifier_name, table_reference_parts};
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

The fix removes `CONSTRAINT` and the name. It leaves the constraint alone when
its name appears anywhere else in the file, such as in a later
`DROP CONSTRAINT` or in dynamic SQL, which would stop working without it.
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
        let named_constraints: Vec<_> = context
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
            .filter_map(|constraint| {
                let keyword = constraint
                    .segments()
                    .iter()
                    .position(|child| child.is_keyword("CONSTRAINT"))?;
                Some((constraint, keyword))
            })
            .collect();
        if named_constraints.is_empty() {
            return Vec::new();
        }

        let file_text = file_text(context);
        named_constraints
            .into_iter()
            .map(|(constraint, keyword)| {
                let fixes = remove_name(&constraint, keyword, &file_text);
                LintResult::new(
                    Some(constraint),
                    fixes,
                    Some(self.description().into()),
                    None,
                )
            })
            .collect()
    }

    fn is_fix_compatible(&self) -> bool {
        true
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

/// What the reference check searches, collected once per pass.
#[derive(Clone)]
struct FileText {
    /// The id and lowercased text of every token in the rendered file.
    tokens: Rc<[(u32, String)]>,
    /// The lowercased source, when templating changed it: template code that was not
    /// rendered, such as a skipped `{% if %}` branch, can still use the name.
    source: Option<Rc<str>>,
}

fn file_text(context: &RuleContext) -> FileText {
    if let Some(text) = context.try_get::<FileText>() {
        return text;
    }
    let file = context.parent_stack.first().unwrap_or(&context.segment);
    let tokens = file
        .get_raw_segments()
        .iter()
        .map(|token| (token.id(), token.raw().to_lowercase()))
        .collect();
    let source = context
        .templated_file
        .as_ref()
        .filter(|templated| {
            templated
                .templated_str
                .as_ref()
                .is_some_and(|rendered| *rendered != templated.source_str)
        })
        .map(|templated| templated.source_str.to_lowercase().into());
    let text = FileText { tokens, source };
    context.set(text.clone());
    text
}

/// Deletes `CONSTRAINT name` and the whitespace around the name. Nothing is deleted when
/// the name appears anywhere else in the file, even in a string or a comment: a reference
/// such as `DROP CONSTRAINT name` or dynamic SQL would break without it.
///
/// `keyword` is the index of `CONSTRAINT` among the constraint's children.
fn remove_name(constraint: &ErasedSegment, keyword: usize, file: &FileText) -> Vec<LintFix> {
    let children = constraint.segments();
    let Some(name) = (keyword + 1..children.len()).find(|&i| children[i].is_code()) else {
        return Vec::new();
    };
    // Deleting the newline after a `--` comment here would pull the rest into the comment.
    if children[keyword + 1..name]
        .iter()
        .any(ErasedSegment::is_comment)
    {
        return Vec::new();
    }

    let name_tokens = children[name].get_raw_segments();
    let Some(name_text) = name_tokens
        .iter()
        .rfind(|token| token.is_code())
        .map(identifier_name)
    else {
        return Vec::new();
    };
    // These are written doubled inside brackets, quotes or string literals, so a reference
    // would not contain the name as written here.
    if name_text.contains([']', '"', '\'']) {
        return Vec::new();
    }
    let is_referenced = file.tokens.iter().any(|(id, text)| {
        !name_tokens.iter().any(|own| own.id() == *id) && text.contains(&name_text)
    }) || file
        .source
        .as_ref()
        .is_some_and(|source| source.matches(name_text.as_str()).nth(1).is_some());
    if is_referenced {
        return Vec::new();
    }

    let trailing_whitespace = children[name + 1..]
        .iter()
        .take_while(|child| child.is_whitespace() || child.is_meta())
        .count();
    children[keyword..=name + trailing_whitespace]
        .iter()
        .filter(|child| child.is_code() || child.is_whitespace())
        .map(|child| LintFix::delete(child.clone()))
        .collect()
}
