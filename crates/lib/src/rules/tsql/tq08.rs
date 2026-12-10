use hashbrown::HashMap;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};

use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, SegmentSeekerCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

const WINDOWS_1252_EXTRAS: &[char] = &[
    '€', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', 'Ž', '‘', '’', '“', '”', '•', '–',
    '—', '˜', '™', 'š', '›', 'œ', 'ž', 'Ÿ',
];

#[derive(Clone, Debug, Default)]
pub struct RuleTQ08;

impl Rule for RuleTQ08 {
    fn load_from_config(&self, _config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        Ok(RuleTQ08.erased())
    }

    fn name(&self) -> &'static str {
        "tsql.non_unicode_string"
    }

    fn description(&self) -> &'static str {
        "Strings with characters outside Latin1 need the N prefix."
    }

    fn long_description(&self) -> &'static str {
        r#"
**Anti-pattern**

A string without the `N` prefix uses the database code page, which is Latin1
by default. Characters outside it are silently replaced: Cyrillic and emoji
become `?`, and `Łódź` becomes `Lódz`.

```sql
INSERT INTO dbo.Cities (name) VALUES ('Łódź');
```

**Best practice**

Use the `N` prefix for strings that need Unicode.

```sql
INSERT INTO dbo.Cities (name) VALUES (N'Łódź');
```
"#
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Tsql]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        if context.dialect.name != DialectKind::Tsql || !context.segment.raw().starts_with('\'') {
            return Vec::new();
        }
        let Some(character) = context
            .segment
            .raw()
            .chars()
            .find(|character| !is_windows_1252(*character))
        else {
            return Vec::new();
        };

        vec![LintResult::new(
            Some(context.segment.clone()),
            Vec::new(),
            Some(format!(
                "'{character}' is outside Latin1, so without the N prefix it can be stored as '?' or a lookalike."
            )),
            None,
        )]
    }

    fn crawl_behaviour(&self) -> Crawler {
        SegmentSeekerCrawler::new(const { SyntaxSet::new(&[SyntaxKind::QuotedLiteral]) }).into()
    }
}

fn is_windows_1252(character: char) -> bool {
    let code = character as u32;
    code < 0x80 || (0xA0..=0xFF).contains(&code) || WINDOWS_1252_EXTRAS.contains(&character)
}
