use hashbrown::HashMap;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};

use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};
use crate::utils::reflow::sequence::{
    RebreakType, ReflowSequence, ReflowSequenceIndex, TargetSide,
};

#[derive(Debug, Default, Clone)]
pub struct RuleLT11;

impl Rule for RuleLT11 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleLT11.erased())
    }

    fn name(&self) -> &'static str {
        "layout.set_operators"
    }

    fn description(&self) -> &'static str {
        "Set operators should be surrounded by newlines."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

In this example, `UNION ALL` is not on a line itself.

```sql
SELECT 'a' AS col UNION ALL
SELECT 'b' AS col
```

**Best practice**

Place `UNION ALL` on its own line.

```sql
SELECT 'a' AS col
UNION ALL
SELECT 'b' AS col
```
"#
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Core, RuleGroups::Layout]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        let root = context.parent_stack.first().unwrap();
        ReflowSequence::from_around_target_with_index(
            &context.segment,
            root,
            TargetSide::Both,
            context.config,
            &ReflowSequenceIndex::for_pass(context),
        )
        .rebreak(context.tables, RebreakType::Lines)
        .results()
    }

    fn is_fix_compatible(&self) -> bool {
        true
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(const { SyntaxSet::new(&[SyntaxKind::SetOperator]) }).into()
    }
}

#[cfg(test)]
mod tests {
    use super::RuleLT11;
    use crate::utils::reflow::sequence::assert_one_index_per_pass;

    #[test]
    fn long_union_chain_reuses_one_index_per_pass() {
        let sql = (0..800)
            .map(|idx| format!("SELECT {idx} AS id"))
            .collect::<Vec<_>>()
            .join("\nUNION ALL\n");
        assert_one_index_per_pass(&RuleLT11, &sql, 799, 0);
    }
}
