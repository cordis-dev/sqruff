use hashbrown::{HashMap, HashSet};
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::lint_fix::LintFix;
use sqruff_lib_core::parser::segments::ErasedSegment;

use super::code_children;
use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

const VARIABLE: SyntaxSet = SyntaxSet::new(&[SyntaxKind::TsqlVariable]);

#[derive(Clone, Debug, Default)]
pub struct RuleTQ09;

impl Rule for RuleTQ09 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ09.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.variable_case"
    }

    fn description(&self) -> &'static str {
        "Variables should be used with the same case as they are declared."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

Variable and parameter names follow the server collation. On a server with a
case-sensitive collation, `@Total` and `@total` are different variables, so
the code fails with "Must declare the scalar variable".

```sql
DECLARE @Total INT = 0;
SELECT @total;
```

**Best practice**

Use the declared case everywhere.

```sql
DECLARE @Total INT = 0;
SELECT @Total;
```

The fix changes the variable to the declared case. When the batch declares
the name in more than one case, such as `@Total` and `@TOTAL`, the variable
is reported without a fix: which one was meant is unclear.
"#
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Tsql]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        if context.dialect.name != DialectKind::Tsql {
            return Vec::new();
        }

        let mut declarations = Vec::new();
        let mut arguments = Vec::new();
        let mut variables = Vec::new();
        for segment in context.segment.recursive_crawl(
            const {
                &SyntaxSet::new(&[
                    SyntaxKind::TsqlVariable,
                    SyntaxKind::DeclareSegment,
                    SyntaxKind::CreateProcedureStatement,
                    SyntaxKind::CreateFunctionStatement,
                    SyntaxKind::FunctionParameterList,
                    SyntaxKind::ExecuteScriptStatement,
                ])
            },
            true,
            &SyntaxSet::EMPTY,
            false,
        ) {
            if segment.is_type(SyntaxKind::TsqlVariable) {
                variables.push(segment);
            } else if segment.is_type(SyntaxKind::ExecuteScriptStatement) {
                arguments.extend(named_arguments(&segment));
            } else {
                declarations.extend(declared_variables(&segment));
            }
        }
        if declarations.is_empty() {
            return Vec::new();
        }
        // Every spelling declared for a name. On a case-sensitive server, @a and @A are two
        // variables.
        let mut declared_names: HashMap<String, Vec<&str>> = HashMap::new();
        for declaration in &declarations {
            let spellings = declared_names
                .entry(declaration.raw().to_lowercase())
                .or_default();
            if !spellings.contains(&declaration.raw().as_str()) {
                spellings.push(declaration.raw());
            }
        }
        let skipped = declarations
            .iter()
            .chain(&arguments)
            .map(ErasedSegment::id)
            .collect::<HashSet<_>>();

        variables
            .into_iter()
            .filter(|variable| !skipped.contains(&variable.id()) && !variable.raw().starts_with("@@"))
            .filter_map(|variable| {
                let spellings = declared_names.get(&variable.raw().to_lowercase())?;
                let declared = spellings[0];
                (!spellings.contains(&variable.raw().as_str())).then(|| {
                    // Same variable on a case-insensitive server; on a case-sensitive one
                    // the code fails today, and the fix makes it use the declared variable.
                    let fixes = (spellings.len() == 1)
                        .then(|| {
                            LintFix::replace(
                                variable.clone(),
                                vec![variable.edit(
                                    context.tables.next_id(),
                                    Some(declared.to_owned()),
                                    None,
                                )],
                                None,
                            )
                        })
                        .into_iter()
                        .collect();
                    LintResult::new(
                        Some(variable.clone()),
                        fixes,
                        Some(format!(
                            "{} is declared as {declared}; a case-sensitive server rejects the different case.",
                            variable.raw()
                        )),
                        None,
                    )
                })
            })
            .collect()
    }

    fn is_fix_compatible(&self) -> bool {
        true
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(const { SyntaxSet::new(&[SyntaxKind::Batch]) }).into()
    }
}

/// The variables that a DECLARE, a procedure, a function's `RETURNS @t TABLE` or a function
/// parameter list declares.
fn declared_variables(owner: &ErasedSegment) -> Vec<ErasedSegment> {
    let bracketed = owner.child(&const { SyntaxSet::new(&[SyntaxKind::Bracketed]) });
    let (own, inner) = match owner.get_type() {
        SyntaxKind::FunctionParameterList => (None, bracketed.as_ref()),
        // Procedure parameters may be bracketed: CREATE PROCEDURE p (@a INT) AS ...
        SyntaxKind::CreateProcedureStatement => (Some(owner), bracketed.as_ref()),
        _ => (Some(owner), None),
    };
    own.into_iter()
        .chain(inner)
        .flat_map(|holder| holder.children(&VARIABLE))
        .cloned()
        .collect()
}

/// The parameter names in `EXEC p @name = value`, which belong to the procedure called.
fn named_arguments(call: &ErasedSegment) -> Vec<ErasedSegment> {
    code_children(call)
        .windows(2)
        .filter(|pair| {
            pair[0].is_type(SyntaxKind::TsqlVariable)
                && pair[1].is_type(SyntaxKind::ComparisonOperator)
        })
        .map(|pair| pair[0].clone())
        .collect()
}
