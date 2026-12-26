use std::cmp::Ordering;

use nohash_hasher::IntMap;

use super::segments::{ErasedSegment, SegmentBuilder, Tables};
use crate::dialects::init::DialectKind;
use crate::dialects::syntax::SyntaxKind;
use crate::parser::markers::PositionMarker;

fn get_point_pos_at_idx(segments: &[ErasedSegment], idx: u32) -> PositionMarker {
    let idx = idx as usize;
    if idx < segments.len() {
        segments[idx]
            .get_position_marker()
            .unwrap()
            .start_point_marker()
    } else {
        segments[idx - 1]
            .get_position_marker()
            .unwrap()
            .end_point_marker()
    }
}

#[derive(Debug, Clone)]
pub enum Matched {
    SyntaxKind(SyntaxKind),
    Newtype(SyntaxKind),
}

#[derive(Default, Debug, Clone)]
pub struct MatchResult {
    pub span: Span,
    pub matched: Option<Matched>,
    pub insert_segments: Vec<(u32, SyntaxKind)>,
    pub child_matches: Vec<MatchResult>,
}

impl MatchResult {
    pub fn from_span(start: u32, end: u32) -> Self {
        Self {
            span: Span { start, end },
            ..Default::default()
        }
    }

    pub fn empty_at(idx: u32) -> Self {
        Self::from_span(idx, idx)
    }

    pub fn len(&self) -> u32 {
        self.span.end - self.span.start
    }

    pub fn is_empty(&self) -> bool {
        !self.has_match()
    }

    #[allow(clippy::len_zero)]
    pub fn has_match(&self) -> bool {
        self.len() > 0 || !self.insert_segments.is_empty()
    }

    pub fn is_better_than(&self, other: &MatchResult) -> bool {
        self.len() > other.len()
    }

    /// Number of nodes that applying this match will materialize, excluding
    /// the lexer tokens already present in the input.
    pub fn node_count(&self) -> usize {
        usize::from(self.matched.is_some())
            + self.insert_segments.len()
            + self
                .child_matches
                .iter()
                .map(MatchResult::node_count)
                .sum::<usize>()
    }

    /// Turns a wrapped match into the only child of an unwrapped one.
    fn into_unwrapped(self) -> Self {
        if self.matched.is_none() {
            return self;
        }

        Self {
            span: self.span,
            child_matches: vec![self],
            ..Default::default()
        }
    }

    pub(crate) fn append(self, mut other: MatchResult) -> Self {
        if self.is_empty() {
            return other;
        }

        if other.is_empty() {
            return self;
        }

        // Extending in place keeps long lists linear: a rebuild copies every earlier child.
        let mut appended = self.into_unwrapped();
        appended.span.end = other.span.end;
        if other.matched.is_some() {
            appended.child_matches.push(other);
        } else {
            appended.insert_segments.append(&mut other.insert_segments);
            appended.child_matches.append(&mut other.child_matches);
        }

        appended
    }

    pub(crate) fn wrap(self, outer_matched: Matched) -> Self {
        if self.is_empty() {
            return self;
        }

        Self {
            matched: Some(outer_matched),
            ..self.into_unwrapped()
        }
    }

    pub fn apply(
        self,
        tables: &Tables,
        dialect: DialectKind,
        segments: &[ErasedSegment],
    ) -> Vec<ErasedSegment> {
        enum Trigger {
            MatchResult(MatchResult),
            Meta(SyntaxKind),
        }

        let mut result_segments = Vec::new();
        let mut trigger_locs: IntMap<u32, Vec<Trigger>> = IntMap::with_capacity_and_hasher(
            self.insert_segments.len() + self.child_matches.len(),
            Default::default(),
        );

        for (pos, insert) in self.insert_segments {
            trigger_locs
                .entry(pos)
                .or_default()
                .push(Trigger::Meta(insert));
        }

        for match_result in self.child_matches {
            trigger_locs
                .entry(match_result.span.start)
                .or_default()
                .push(Trigger::MatchResult(match_result));
        }

        let mut max_idx = self.span.start;
        let mut keys: Vec<u32> = Vec::from_iter(trigger_locs.keys().copied());
        keys.sort();

        for idx in keys {
            match idx.cmp(&max_idx) {
                Ordering::Greater => {
                    result_segments.extend_from_slice(&segments[max_idx as usize..idx as usize]);
                    max_idx = idx;
                }
                Ordering::Less => {
                    unreachable!("This MatchResult was wrongly constructed")
                }
                Ordering::Equal => {}
            }

            for trigger in trigger_locs.remove(&idx).unwrap() {
                match trigger {
                    Trigger::MatchResult(trigger) => {
                        max_idx = trigger.span.end;
                        result_segments.append(&mut trigger.apply(tables, dialect, segments));
                    }
                    Trigger::Meta(meta) => {
                        let pos = get_point_pos_at_idx(segments, idx);
                        let meta = SegmentBuilder::token(tables.next_id(), "", meta)
                            .with_position(pos)
                            .finish();
                        result_segments.push(meta);
                    }
                }
            }
        }

        if max_idx < self.span.end {
            result_segments.extend_from_slice(&segments[max_idx as usize..self.span.end as usize])
        }

        let Some(matched) = self.matched else {
            return result_segments;
        };

        match matched {
            Matched::SyntaxKind(kind) => {
                vec![
                    SegmentBuilder::node(tables.next_id(), kind, dialect, result_segments)
                        .position_from_segments()
                        .finish(),
                ]
            }
            Matched::Newtype(kind) => {
                let old = result_segments.pop().unwrap();

                vec![
                    SegmentBuilder::token(old.id(), old.raw().as_ref(), kind)
                        .with_position(old.get_position_marker().unwrap().clone())
                        .finish(),
                ]
            }
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyword(start: u32, end: u32) -> MatchResult {
        MatchResult::from_span(start, end).wrap(Matched::SyntaxKind(SyntaxKind::Keyword))
    }

    #[test]
    fn append_extends_the_list_without_moving_earlier_children() {
        let mut list = keyword(0, 1).append(keyword(1, 2));
        list.child_matches.reserve(1);
        let children = list.child_matches.as_ptr();

        let list = list.append(keyword(2, 3));

        assert_eq!(list.child_matches.as_ptr(), children);
        assert_eq!(list.child_matches.len(), 3);
        assert_eq!(list.span, Span { start: 0, end: 3 });
        assert!(list.matched.is_none());
    }

    #[test]
    fn append_flattens_an_unwrapped_match() {
        let mut other = keyword(1, 2).append(keyword(2, 3));
        other.insert_segments.push((3, SyntaxKind::Dedent));

        let list = keyword(0, 1).append(other);

        assert_eq!(list.child_matches.len(), 3);
        assert_eq!(list.insert_segments, [(3, SyntaxKind::Dedent)]);
        assert_eq!(list.span, Span { start: 0, end: 3 });
    }
}
