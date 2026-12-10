use hashbrown::HashMap;
use itertools::Itertools as _;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};

use super::{code_children, function_name, has_keyword, identifier_name};
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

const TEXT_TYPES: &[&str] = &[
    "char",
    "varchar",
    "nchar",
    "nvarchar",
    "binary",
    "varbinary",
    "character",
    "char varying",
    "character varying",
    "national char",
    "national character",
    "national char varying",
    "national character varying",
    "binary varying",
];

const NUMBER_TYPES: &[&str] = &["decimal", "numeric", "dec"];

#[derive(Clone, Debug, Default)]
pub struct RuleTQ05;

impl Rule for RuleTQ05 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ05.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.data_type_length"
    }

    fn description(&self) -> &'static str {
        "Text, binary and decimal types should state their size."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

A variable, parameter or column declared as `VARCHAR`, `NVARCHAR`, `CHAR`,
`NCHAR`, `BINARY` or `VARBINARY` without a size holds one character, so
longer values are cut off. `DECIMAL` and `NUMERIC` without a precision are
`DECIMAL(18, 0)`, which drops all decimals, also inside `CAST` and `CONVERT`.
Text and binary types inside `CAST` and `CONVERT` are not reported: there the
default is 30 characters, which fits the numbers and dates they usually
convert.

```sql
DECLARE @name NVARCHAR = N'Jane';
DECLARE @price DECIMAL = 12.75;
```

**Best practice**

State the size.

```sql
DECLARE @name NVARCHAR(100) = N'Jane';
DECLARE @price DECIMAL(10, 2) = 12.75;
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

        let parts = code_children(&context.segment);
        if parts.iter().any(|part| {
            !part.is_type(SyntaxKind::Keyword) && !part.is_type(SyntaxKind::DataTypeIdentifier)
        }) {
            return Vec::new();
        }

        let name = parts.iter().map(identifier_name).join(" ");

        let problem = if TEXT_TYPES.contains(&name.as_str()) {
            if is_conversion_target(context) {
                return Vec::new();
            }
            if name.contains("binary") {
                "without a length holds only 1 byte."
            } else {
                "without a length holds only 1 character."
            }
        } else if NUMBER_TYPES.contains(&name.as_str()) && !is_identity_column(context) {
            "without a precision has precision 18 and scale 0, which drops all decimals."
        } else {
            return Vec::new();
        };
        let message = format!("{} {problem}", name.to_uppercase());

        vec![LintResult::new(
            Some(context.segment.clone()),
            Vec::new(),
            Some(message),
            None,
        )]
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(const { SyntaxSet::new(&[SyntaxKind::DataType]) }).into()
    }
}

fn is_conversion_target(context: &RuleContext) -> bool {
    context
        .parent_stack
        .iter()
        .rev()
        .find(|parent| parent.is_type(SyntaxKind::Function))
        .is_some_and(|function| {
            matches!(
                function_name(function).as_str(),
                "CAST" | "CONVERT" | "TRY_CAST" | "TRY_CONVERT"
            )
        })
}

/// An IDENTITY column, or the type given to `IDENTITY(NUMERIC, 1, 1)` in `SELECT ... INTO`,
/// which parses as an IDENTITY keyword followed by brackets rather than as a function.
fn is_identity_column(context: &RuleContext) -> bool {
    match context.parent_stack.as_slice() {
        [.., element, bracketed] if bracketed.is_type(SyntaxKind::Bracketed) => {
            element.is_type(SyntaxKind::SelectClauseElement)
                && element
                    .segments()
                    .iter()
                    .find(|segment| segment.is_code())
                    .is_some_and(|first| first.is_keyword("IDENTITY"))
        }
        [.., column] if column.is_type(SyntaxKind::ColumnDefinition) => column
            .children(const { &SyntaxSet::new(&[SyntaxKind::ColumnConstraintSegment]) })
            .any(|constraint| has_keyword(constraint, "IDENTITY")),
        _ => false,
    }
}
