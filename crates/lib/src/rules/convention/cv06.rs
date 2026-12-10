use hashbrown::{HashMap, HashSet};
use itertools::Itertools;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::{SyntaxKind, SyntaxSet};
use sqruff_lib_core::lint_fix::LintFix;
use sqruff_lib_core::parser::segments::{ErasedSegment, SegmentBuilder, Tables};
use sqruff_lib_core::utils::functional::segments::Segments;

use crate::core::config::Value;
use crate::core::rules::context::RuleContext;
use crate::core::rules::crawlers::{Crawler, RootOnlyCrawler};
use crate::core::rules::{Erased, ErasedRule, LintResult, Rule, RuleGroups};

#[derive(Default, Clone, Debug)]
pub struct RuleCV06 {
    multiline_newline: bool,
    require_final_semicolon: bool,
}

impl Rule for RuleCV06 {
    fn load_from_config(&self, config: &HashMap<String, Value>) -> Result<ErasedRule, String> {
        let multiline_newline = config["multiline_newline"].as_bool().unwrap();
        let require_final_semicolon = config["require_final_semicolon"].as_bool().unwrap();
        Ok(Self {
            multiline_newline,
            require_final_semicolon,
        }
        .erased())
    }

    fn name(&self) -> &'static str {
        "convention.terminator"
    }

    fn description(&self) -> &'static str {
        "Statements must end with a semi-colon."
    }

    fn long_description(&self) -> &'static str {
        r"
**Anti-pattern**

A statement is not immediately terminated with a semi-colon. The `•` represents space.

```sql
SELECT
    a
FROM foo

;

SELECT
    b
FROM bar••;
```

**Best practice**

Immediately terminate the statement with a semi-colon.

```sql
SELECT
    a
FROM foo;
```

In T-SQL every statement must end with a semi-colon, including the last one,
so `require_final_semicolon` has no effect there. Control flow (`BEGIN...END`,
`TRY...CATCH`, `IF`, `WHILE`, `GOTO` and labels) and `CREATE PROCEDURE`,
`CREATE FUNCTION` and `CREATE TRIGGER` are exempt."
    }

    fn groups(&self) -> &'static [RuleGroups] {
        &[RuleGroups::All, RuleGroups::Convention]
    }

    fn eval(&self, context: &RuleContext) -> Vec<LintResult> {
        debug_assert!(context.segment.is_type(SyntaxKind::File));

        let mut results = vec![];
        let is_tsql = context.dialect.name == DialectKind::Tsql;
        // Do not remove: T-SQL does not need ; between statements, so only this finds missing ones.
        if is_tsql {
            self.terminate_tsql_statements(
                context.tables,
                &context.segment,
                false,
                None,
                &mut results,
            );
        }
        let mut containers = vec![context.segment.clone()];
        containers.extend(
            context
                .segment
                .segments()
                .iter()
                .filter(|segment| segment.is_type(SyntaxKind::Batch))
                .cloned(),
        );

        for container in containers {
            for (idx, segment) in container.segments().iter().enumerate() {
                let mut res = None;
                if segment.is_type(SyntaxKind::StatementTerminator) {
                    // T-SQL statement terminators are peers of statements inside a batch.
                    if Self::is_segment_semicolon(segment)
                        && !Self::is_delimiter_argument(&container.segments()[..idx])
                    {
                        res = self.handle_semicolon(
                            context.tables,
                            segment.clone(),
                            container.clone(),
                        );
                    }
                } else if self.require_final_semicolon
                    // T-SQL already checked every statement above, including the last one.
                    && !is_tsql
                    && container == context.segment
                    && idx == container.segments().len() - 1
                {
                    // Only enforce the final terminator once, at file level.
                    if !Self::has_final_non_semicolon_terminator(&container) {
                        res = self.ensure_final_semicolon(context.tables, container.clone());
                    }
                }
                if let Some(res) = res {
                    results.push(res);
                }
            }
        }
        results
    }

    fn is_fix_compatible(&self) -> bool {
        true
    }

    fn crawl_behaviour(&self) -> Crawler {
        RootOnlyCrawler.into()
    }
}

impl RuleCV06 {
    fn is_segment_semicolon(segment: &ErasedSegment) -> bool {
        segment.is_type(SyntaxKind::StatementTerminator) && segment.raw() == ";"
    }

    fn is_line_comment(segment: &ErasedSegment) -> bool {
        segment.is_comment() && !segment.is_type(SyntaxKind::BlockComment)
    }

    // In MySQL `DELIMITER ;` the semicolon is the new delimiter, not a terminator to move.
    fn is_delimiter_argument(preceding: &[ErasedSegment]) -> bool {
        preceding
            .iter()
            .rev()
            .find(|segment| segment.is_code())
            .is_some_and(|statement| {
                statement.is_type(SyntaxKind::DelimiterStatement)
                    || statement
                        .child(const { &SyntaxSet::single(SyntaxKind::DelimiterStatement) })
                        .is_some()
            })
    }

    fn get_last_statement(file_segment: &ErasedSegment) -> Option<ErasedSegment> {
        file_segment
            .recursive_crawl(
                const { &SyntaxSet::new(&[SyntaxKind::Statement]) },
                false,
                &SyntaxSet::EMPTY,
                false,
            )
            .into_iter()
            .last()
    }

    fn get_statement_container(
        parent_segment: &ErasedSegment,
        statement: &ErasedSegment,
    ) -> Option<ErasedSegment> {
        if parent_segment
            .segments()
            .iter()
            .any(|segment| segment == statement)
        {
            return Some(parent_segment.clone());
        }

        parent_segment
            .segments()
            .iter()
            .find_map(|segment| Self::get_statement_container(segment, statement))
    }

    fn get_final_statement_terminator(file_segment: &ErasedSegment) -> Option<ErasedSegment> {
        let last_statement = Self::get_last_statement(file_segment)?;
        let statement_end = last_statement.get_position_marker()?.templated_slice.end;

        file_segment
            .recursive_crawl(
                const {
                    &SyntaxSet::new(&[
                        SyntaxKind::StatementTerminator,
                        SyntaxKind::SlashBufferExecutor,
                    ])
                },
                true,
                &SyntaxSet::EMPTY,
                false,
            )
            .into_iter()
            .rfind(|segment| {
                segment
                    .get_position_marker()
                    .is_some_and(|marker| marker.templated_slice.end >= statement_end)
            })
    }

    fn has_final_non_semicolon_terminator(file_segment: &ErasedSegment) -> bool {
        Self::get_final_statement_terminator(file_segment)
            .is_some_and(|segment| !Self::is_segment_semicolon(&segment))
    }

    // Adjust anchor_segment to not move trailing inline comment.
    //
    // We don't want to move inline comments that are on the same line
    // as the preceding code segment as they could contain noqa instructions.
    fn handle_trailing_inline_comments(
        parent_segment: ErasedSegment,
        anchor_segment: ErasedSegment,
    ) -> ErasedSegment {
        // See if we have a trailing inline comment on the same line as the preceding
        // segment.
        for comment_segment in parent_segment
            .recursive_crawl(
                const {
                    &SyntaxSet::new(&[
                        SyntaxKind::Comment,
                        SyntaxKind::InlineComment,
                        SyntaxKind::BlockComment,
                    ])
                },
                true,
                &SyntaxSet::EMPTY,
                false,
            )
            .iter()
        {
            assert!(comment_segment.get_position_marker().is_some());
            assert!(anchor_segment.get_position_marker().is_some());
            if comment_segment
                .get_position_marker()
                .unwrap()
                .working_line_no
                == anchor_segment
                    .get_position_marker()
                    .unwrap()
                    .working_line_no
                && Self::is_line_comment(comment_segment)
            {
                return comment_segment.clone();
            }
        }
        anchor_segment
    }

    fn is_one_line_statement(parent_segment: ErasedSegment, segment: ErasedSegment) -> bool {
        let statement_segment = parent_segment
            .path_to(&segment)
            .iter()
            .filter(|&it| it.segment.is_type(SyntaxKind::Statement))
            .map(|it| it.segment.clone())
            .next();

        statement_segment.is_some_and(|statement| Self::has_no_newline(&statement))
    }

    fn has_no_newline(segment: &ErasedSegment) -> bool {
        !segment.is_type(SyntaxKind::Newline)
            && !segment.descendant_type_set().contains(SyntaxKind::Newline)
    }

    fn handle_semicolon(
        &self,
        tables: &Tables,
        target_segment: ErasedSegment,
        parent_segment: ErasedSegment,
    ) -> Option<LintResult> {
        let info = Self::get_segment_move_context(target_segment.clone(), parent_segment.clone())?;
        let semicolon_newline = if !info.is_one_line {
            self.multiline_newline
        } else {
            false
        };

        if !semicolon_newline {
            self.handle_semicolon_same_line(tables, target_segment, parent_segment, info)
        } else {
            self.handle_semicolon_newline(tables, target_segment, parent_segment, info)
        }
    }

    fn handle_semicolon_same_line(
        &self,
        tables: &Tables,
        target_segment: ErasedSegment,
        parent_segment: ErasedSegment,
        info: SegmentMoveContext,
    ) -> Option<LintResult> {
        if info.before_segment.is_empty() {
            return None;
        }

        // If preceding segments are found then delete the old
        // semicolon and its preceding whitespace and then insert
        // the semicolon in the correct location.
        let fixes = self.create_semicolon_and_delete_whitespace(
            target_segment,
            parent_segment,
            info.insert_anchor,
            info.whitespace_deletions,
            vec![
                SegmentBuilder::token(tables.next_id(), ";", SyntaxKind::StatementTerminator)
                    .finish(),
            ],
        );

        Some(LintResult::new(
            Some(info.anchor_segment),
            fixes,
            None,
            None,
        ))
    }

    /// Adjust segments to not move preceding inline comments.
    ///
    /// We don't want to move inline comments that are on the same line
    /// as the preceding code segment as they could contain noqa instructions.
    fn handle_preceding_inline_comments(
        before_segment: Segments,
        anchor_segment: ErasedSegment,
    ) -> (Segments, ErasedSegment) {
        // See if we have a preceding inline comment on the same line as the preceding
        // segment.
        let same_line_comment =
            Self::find_same_line_comment(before_segment.iter(), &anchor_segment);

        // If so then make that our new anchor segment and adjust
        // before_segment accordingly.
        if let Some(same_line_comment) = same_line_comment {
            let anchor_segment = same_line_comment.clone();
            let before_segment = before_segment
                .iter()
                .take_while(|s| *s != same_line_comment)
                .cloned()
                .collect();
            let before_segment = Segments::from_vec(before_segment, None);
            (before_segment, anchor_segment)
        } else {
            (before_segment, anchor_segment)
        }
    }

    /// Find a line comment on the same line as the end of `anchor_segment`.
    fn find_same_line_comment<'a>(
        segments: impl IntoIterator<Item = &'a ErasedSegment>,
        anchor_segment: &ErasedSegment,
    ) -> Option<&'a ErasedSegment> {
        segments.into_iter().find(|s| {
            Self::is_line_comment(s)
                && s.get_position_marker().is_some()
                && s.get_position_marker().unwrap().working_loc().0
                    == anchor_segment
                        .get_raw_segments()
                        .last()
                        .unwrap()
                        .get_position_marker()
                        .unwrap()
                        .working_loc()
                        .0
        })
    }

    fn handle_semicolon_newline(
        &self,
        tables: &Tables,
        target_segment: ErasedSegment,
        parent_segment: ErasedSegment,
        info: SegmentMoveContext,
    ) -> Option<LintResult> {
        // Adjust before_segment and anchor_segment for preceding inline
        // comments. Inline comments can contain noqa logic so we need to add the
        // newline after the inline comment.
        let (before_segment, anchor_segment) = Self::handle_preceding_inline_comments(
            info.before_segment.clone(),
            info.anchor_segment.clone(),
        );

        if before_segment.len() == 1
            && before_segment
                .all_match(|segment: &ErasedSegment| segment.is_type(SyntaxKind::Newline))
        {
            return None;
        }

        // If preceding segment is not a single newline then delete the old
        // semicolon/preceding whitespace and then insert the
        // semicolon in the correct location.
        let anchor_segment =
            Self::handle_trailing_inline_comments(parent_segment.clone(), anchor_segment.clone());
        // With no comment to keep in place, the semicolon goes right after the code.
        let insert_anchor = if anchor_segment == info.anchor_segment {
            info.insert_anchor.clone()
        } else {
            anchor_segment.clone()
        };
        let fixes = if insert_anchor == target_segment {
            vec![LintFix::replace(
                insert_anchor,
                vec![
                    SegmentBuilder::whitespace(tables.next_id(), "\n"),
                    SegmentBuilder::token(tables.next_id(), ";", SyntaxKind::StatementTerminator)
                        .finish(),
                ],
                None,
            )]
        } else {
            self.create_semicolon_and_delete_whitespace(
                target_segment,
                parent_segment,
                insert_anchor,
                info.whitespace_deletions.clone(),
                vec![
                    SegmentBuilder::newline(tables.next_id(), "\n"),
                    SegmentBuilder::token(tables.next_id(), ";", SyntaxKind::StatementTerminator)
                        .finish(),
                ],
            )
        };

        Some(LintResult::new(Some(anchor_segment), fixes, None, None))
    }

    fn create_semicolon_and_delete_whitespace(
        &self,
        target_segment: ErasedSegment,
        parent_segment: ErasedSegment,
        anchor_segment: ErasedSegment,
        mut whitespace_deletions: Segments,
        create_segments: Vec<ErasedSegment>,
    ) -> Vec<LintFix> {
        let anchor_segment = choose_anchor_segment(
            &parent_segment,
            EditType::CreateAfter,
            &anchor_segment,
            true,
        );

        let mut lintfix_fn: fn(
            ErasedSegment,
            Vec<ErasedSegment>,
            Option<Vec<ErasedSegment>>,
        ) -> LintFix = LintFix::create_after;
        if HashSet::<ErasedSegment>::from_iter(whitespace_deletions.base.clone())
            .contains(&anchor_segment)
        {
            lintfix_fn = LintFix::replace;
            whitespace_deletions =
                whitespace_deletions.filter(|it: &ErasedSegment| it.id() != anchor_segment.id());
        }

        let mut fixes = vec![
            lintfix_fn(anchor_segment, create_segments, None),
            LintFix::delete(target_segment),
        ];
        fixes.extend(whitespace_deletions.into_iter().map(LintFix::delete));
        fixes
    }

    fn ensure_final_semicolon(
        &self,
        tables: &Tables,
        parent_segment: ErasedSegment,
    ) -> Option<LintResult> {
        let last_statement = Self::get_last_statement(&parent_segment)?;
        let statement_container = Self::get_statement_container(&parent_segment, &last_statement)?;
        let last_statement_idx = statement_container
            .segments()
            .iter()
            .position(|segment| segment == &last_statement)?;
        self.terminate_statement(tables, &statement_container, last_statement_idx, || {
            Self::is_one_line_statement(parent_segment, last_statement)
        })
    }

    fn terminate_tsql_statements(
        &self,
        tables: &Tables,
        container: &ErasedSegment,
        container_terminated: bool,
        container_outermost: Option<&ErasedSegment>,
        results: &mut Vec<LintResult>,
    ) {
        let segments = container.segments();
        // Whether the statement being checked belongs to a CREATE SCHEMA before it.
        let mut in_create_schema = false;
        for (idx, segment) in segments.iter().enumerate() {
            let holds_statement = segment
                .descendant_type_set()
                .contains(SyntaxKind::Statement);
            let is_statement = segment.is_type(SyntaxKind::Statement);
            if !is_statement && !holds_statement {
                continue;
            }
            let next_code = segments[idx + 1..].iter().find(|next| next.is_code());
            // CREATE SCHEMA takes every CREATE TABLE, CREATE VIEW, GRANT, REVOKE and DENY
            // that follows it without a terminator, so a ; there would move them out of
            // the schema.
            let schema_continues = is_statement
                && (in_create_schema
                    || Self::first_code_kind(segment) == Some(SyntaxKind::CreateSchemaStatement))
                && next_code.is_some_and(|next| {
                    next.is_type(SyntaxKind::Statement)
                        && matches!(
                            Self::first_code_kind(next),
                            Some(
                                SyntaxKind::CreateTableStatement
                                    | SyntaxKind::CreateTableGraphStatement
                                    | SyntaxKind::CreateViewStatement
                                    | SyntaxKind::GrantStatement
                                    | SyntaxKind::RevokeStatement
                                    | SyntaxKind::DenyStatement
                            )
                        )
                });
            if is_statement {
                in_create_schema = schema_continues;
            }
            // The terminator of IF ... RETURN; follows the IF, so it also ends the RETURN.
            let terminated = schema_continues
                || match next_code {
                    Some(next) => {
                        Self::is_segment_semicolon(next) || next.is_type(SyntaxKind::Unparsable)
                    }
                    None => container_terminated,
                };
            // The outermost statement that ends where this segment ends. A terminator
            // added here ends that statement once parsed again, so its lines decide
            // whether the terminator goes on its own line.
            let outermost = match (next_code, container_outermost) {
                (None, Some(outer)) => Some(outer),
                _ => is_statement.then_some(segment),
            };
            if is_statement && !terminated && Self::needs_tsql_terminator(segment) {
                let is_one_line = || Self::has_no_newline(outermost.unwrap_or(segment));
                results.extend(self.terminate_statement(tables, container, idx, is_one_line));
            }
            if holds_statement {
                self.terminate_tsql_statements(tables, segment, terminated, outermost, results);
            }
        }
    }

    fn first_code_kind(statement: &ErasedSegment) -> Option<SyntaxKind> {
        statement
            .segments()
            .iter()
            .find(|segment| segment.is_code())
            .map(|first| first.get_type())
    }

    fn needs_tsql_terminator(statement: &ErasedSegment) -> bool {
        Self::first_code_kind(statement).is_some_and(|first| {
            !matches!(
                first,
                SyntaxKind::BeginEndBlock
                    | SyntaxKind::AtomicBeginEndBlock
                    | SyntaxKind::TryCatch
                    | SyntaxKind::IfThenStatement
                    | SyntaxKind::WhileStatement
                    | SyntaxKind::GotoStatement
                    | SyntaxKind::LabelSegment
                    | SyntaxKind::CreateProcedureStatement
                    | SyntaxKind::CreateFunctionStatement
                    | SyntaxKind::CreateTriggerStatement
                    // sqlcmd reads `:setvar` and `:r` to the end of the line, `;` included.
                    | SyntaxKind::SqlcmdCommandSegment
            )
        })
    }

    fn terminate_statement(
        &self,
        tables: &Tables,
        statement_container: &ErasedSegment,
        last_statement_idx: usize,
        is_one_line: impl FnOnce() -> bool,
    ) -> Option<LintResult> {
        let last_statement = statement_container.segments()[last_statement_idx].clone();

        // Some dialects include the terminator inside the statement itself.
        let mut last_raw = &last_statement;
        while let Some(last) = last_raw.segments().last() {
            last_raw = last;
        }
        if Self::is_segment_semicolon(last_raw) {
            return None;
        }

        let after_statement = &statement_container.segments()[last_statement_idx + 1..];
        // Code after the last statement, such as a T-SQL GO, ends the search for the anchor.
        let (trailing, rest) = after_statement.split_at(
            after_statement
                .iter()
                .take_while(|segment| !segment.is_code())
                .count(),
        );
        // A T-SQL terminator is a peer of its statement. Do not add a second one.
        if rest.first().is_some_and(Self::is_segment_semicolon) {
            return None;
        }

        // Report where the statement ends, so a noqa on its last line applies.
        let trigger_segment = trailing.first().unwrap_or(last_raw).clone();

        let semicolon_newline = self.multiline_newline && !is_one_line();

        // Create the final semicolon if it does not yet exist.
        if !semicolon_newline {
            let fixes = vec![LintFix::create_after(
                last_statement,
                vec![
                    SegmentBuilder::token(tables.next_id(), ";", SyntaxKind::StatementTerminator)
                        .finish(),
                ],
                None,
            )];
            Some(LintResult::new(Some(trigger_segment), fixes, None, None))
        } else {
            // Semi-colon on new line. Preserve any trailing inline comment.
            let anchor_segment = Self::find_same_line_comment(trailing, &last_statement)
                .cloned()
                .unwrap_or(last_statement);
            let fixes = vec![LintFix::create_after(
                anchor_segment,
                vec![
                    SegmentBuilder::newline(tables.next_id(), "\n"),
                    SegmentBuilder::token(tables.next_id(), ";", SyntaxKind::StatementTerminator)
                        .finish(),
                ],
                None,
            )];

            Some(LintResult::new(Some(trigger_segment), fixes, None, None))
        }
    }

    fn get_segment_move_context(
        target_segment: ErasedSegment,
        parent_segment: ErasedSegment,
    ) -> Option<SegmentMoveContext> {
        // Locate the segment to be moved (i.e. context.segment) and search back
        // over the raw stack to find the end of the preceding statement.

        let raw_stack = Segments::from_vec(parent_segment.get_raw_segments(), None);
        let reversed_raw_stack = raw_stack.reversed();

        let after_target = reversed_raw_stack.after(&target_segment);
        let before_code = after_target.take_while(|s| !s.is_code());
        let before_segment = before_code.filter(|segment: &ErasedSegment| !segment.is_meta());

        // A semicolon before the first statement has no statement to move to.
        let first_code = after_target.get(before_code.len(), None)?;

        // Report on the segment right after the code, as SQLFluff does. It sits on the
        // line where the code ends, which same-line comment checks rely on.
        let anchor_segment = before_code.last().unwrap_or(&target_segment).clone();
        // The semicolon goes right after the code. A zero-width meta there, such as a
        // dedent, is a fine anchor; a newline or comment after a closing bracket is not.
        let insert_anchor = match before_code.last() {
            Some(segment) if !segment.is_meta() => first_code.clone(),
            _ => anchor_segment.clone(),
        };
        let is_one_line = Self::is_one_line_statement(parent_segment, first_code);

        // We can tidy up any whitespace between the segment and the preceding
        // code/comment segment. Don't mess with the comment spacing/placement.
        let whitespace_deletions = before_segment.take_while(|segment| segment.is_whitespace());
        // Keep the newline that ends a line comment when code follows the semicolon,
        // or that code joins the comment.
        let after_line_comment = before_segment
            .get(whitespace_deletions.len(), None)
            .is_some_and(|segment| Self::is_line_comment(&segment));
        let is_spacing =
            |segment: &ErasedSegment| segment.is_type(SyntaxKind::Whitespace) || segment.is_meta();
        let whitespace_deletions = if after_line_comment
            && raw_stack
                .iter_after(&target_segment)
                .find(|segment| !is_spacing(segment))
                .is_some_and(|segment| !segment.is_type(SyntaxKind::Newline))
        {
            // The code after the semicolon now starts the line, so drop the spacing
            // that followed the semicolon too.
            let spacing_after = raw_stack
                .iter_after(&target_segment)
                .take_while(|segment| is_spacing(segment))
                .filter(|segment| segment.is_type(SyntaxKind::Whitespace))
                .cloned();
            Segments::from_vec(
                whitespace_deletions
                    .into_iter()
                    .filter(|segment| !segment.is_type(SyntaxKind::Newline))
                    .chain(spacing_after)
                    .collect(),
                None,
            )
        } else {
            whitespace_deletions
        };
        Some(SegmentMoveContext {
            anchor_segment,
            insert_anchor,
            is_one_line,
            before_segment,
            whitespace_deletions,
        })
    }
}

struct SegmentMoveContext {
    anchor_segment: ErasedSegment,
    insert_anchor: ErasedSegment,
    is_one_line: bool,
    before_segment: Segments,
    whitespace_deletions: Segments,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum EditType {
    CreateAfter,
}

fn choose_anchor_segment(
    root_segment: &ErasedSegment,
    edit_type: EditType,
    segment: &ErasedSegment,
    filter_meta: bool,
) -> ErasedSegment {
    if !matches!(edit_type, EditType::CreateAfter) {
        return segment.clone();
    }

    let mut anchor = segment.clone();
    let mut child = segment.clone();

    let mut path = root_segment
        .path_to(segment)
        .into_iter()
        .map(|it| it.segment)
        .collect_vec();
    path.reverse();

    for seg in path {
        if seg.can_start_end_non_code() {
            break;
        }

        let mut children_lists = Vec::new();
        if filter_meta {
            children_lists.push(
                seg.segments()
                    .iter()
                    .filter(|child| !child.is_meta())
                    .cloned()
                    .collect_vec(),
            );
        }
        children_lists.push(seg.segments().to_vec());
        for children in children_lists {
            match edit_type {
                EditType::CreateAfter if children.last().unwrap().id() == child.id() => {
                    anchor = seg.clone();
                    child = seg;
                    break;
                }
                _ => {}
            }
        }
    }

    anchor
}
