use itertools::Itertools;
use sqruff_lib_core::dialects::Dialect;
use sqruff_lib_core::dialects::init::DialectKind;
use sqruff_lib_core::dialects::syntax::SyntaxKind;
use sqruff_lib_core::helpers::{Config, ToMatchable};
use sqruff_lib_core::parser::grammar::anyof::{AnyNumberOf, one_of, optionally_bracketed};
use sqruff_lib_core::parser::grammar::delimited::Delimited;
use sqruff_lib_core::parser::grammar::sequence::{Bracketed, Sequence};
use sqruff_lib_core::parser::grammar::{Anything, Nothing, Ref};
use sqruff_lib_core::parser::lexer::{Cursor, Matcher, Pattern};
use sqruff_lib_core::parser::matchable::{Matchable, MatchableTrait};
use sqruff_lib_core::parser::node_matcher::NodeMatcher;
use sqruff_lib_core::parser::parsers::{
    CaseFold, MultiStringParser, RegexParser, StringParser, TypedParser,
};
use sqruff_lib_core::parser::segments::generator::SegmentGenerator;
use sqruff_lib_core::parser::segments::meta::MetaSegment;
use sqruff_lib_core::parser::types::ParseMode;

use crate::sqlite_keywords::{RESERVED_KEYWORDS, UNRESERVED_KEYWORDS};
use sqruff_lib_core::dialects::init::DialectConfig;
use sqruff_lib_core::value::Value;

sqruff_lib_core::dialect_config!(SQLiteDialectConfig {});

pub fn dialect(config: Option<&Value>) -> Dialect {
    // Parse and validate dialect configuration, falling back to defaults on failure
    let _dialect_config: SQLiteDialectConfig = config
        .map(SQLiteDialectConfig::from_value)
        .unwrap_or_default();

    raw_dialect().config(|dialect| dialect.expand())
}

pub fn raw_dialect() -> Dialect {
    let sqlite_dialect = super::ansi::raw_dialect();
    let mut sqlite_dialect = sqlite_dialect;
    sqlite_dialect.name = DialectKind::Sqlite;
    sqlite_dialect.client_command = Some(super::ansi::dot_command);

    // SQLite permits an unterminated C-style comment at the end of input.
    // Keep ANSI's nested-comment handling while accepting EOF as a terminator.
    sqlite_dialect.patch_lexer_matchers(vec![
        // A backslash is a plain character in a string: `'\'` is complete.
        Matcher::regex("single_quote", r"'([^']|'')*'", SyntaxKind::SingleQuote),
        Matcher::native(
            "block_comment",
            sqlite_block_comment,
            SyntaxKind::BlockComment,
        )
        .subdivider(Pattern::legacy(
            "newline",
            |_| true,
            r"\r\n|\n",
            SyntaxKind::Newline,
        ))
        .post_subdivide(Pattern::legacy(
            "whitespace",
            |_| true,
            r"[^\S\r\n]+",
            SyntaxKind::Whitespace,
        )),
    ]);

    // Add lexer matchers for SQLite blob literals (X'...' or x'...')
    // These must be inserted before single_quote to take precedence
    sqlite_dialect.insert_lexer_matchers(
        vec![Matcher::regex(
            "bytes_single_quote",
            r"[xX]'([^'\\]|\\.)*'",
            SyntaxKind::BytesSingleQuote,
        )],
        "single_quote",
    );

    // SQLite hexadecimal literals must be tokenized before ordinary numeric
    // literals, which would otherwise consume only the leading zero.
    sqlite_dialect.insert_lexer_matchers(
        vec![Matcher::regex(
            "hexadecimal_literal",
            r"0[xX][\da-fA-F]+",
            SyntaxKind::NumericLiteral,
        )],
        "numeric_literal",
    );

    sqlite_dialect.insert_lexer_matchers(
        vec![Matcher::string(
            "double_equals",
            "==",
            SyntaxKind::RawComparisonOperator,
        )],
        "equals",
    );

    // SQLite accepts [name] as a quoted identifier, as T-SQL does.
    sqlite_dialect.insert_lexer_matchers(
        vec![Matcher::regex(
            "square_bracket_identifier",
            r"\[[^\]]*\]",
            SyntaxKind::DoubleQuote,
        )],
        "start_square_bracket",
    );

    // SQLite bind parameters: @name, :name, ?NNN and $name. These must be
    // lexed before the bare `question`/`colon` matchers so the full parameter
    // token is captured (e.g. `>= @since` instead of splitting `>=`).
    sqlite_dialect.insert_lexer_matchers(
        vec![
            Matcher::regex(
                "at_sign_literal",
                r"@[a-zA-Z0-9_]+",
                SyntaxKind::AtSignLiteral,
            ),
            Matcher::regex("colon_literal", r":[a-zA-Z0-9_]+", SyntaxKind::ColonLiteral),
            Matcher::regex("question_literal", r"\?[0-9]+", SyntaxKind::QuestionLiteral),
            Matcher::regex(
                "dollar_literal",
                r"\$[a-zA-Z0-9_]+",
                SyntaxKind::DollarLiteral,
            ),
        ],
        "question",
    );

    // SQLite JSON path operators must be lexed before the greater-than token.
    sqlite_dialect.insert_lexer_matchers(
        vec![
            Matcher::string(
                "inline_path_operator",
                "->>",
                SyntaxKind::InlinePathOperator,
            ),
            Matcher::string("column_path_operator", "->", SyntaxKind::ColumnPathOperator),
        ],
        "greater_than",
    );

    sqlite_dialect.sets_mut("reserved_keywords").clear();
    sqlite_dialect
        .sets_mut("reserved_keywords")
        .extend(RESERVED_KEYWORDS);
    sqlite_dialect.sets_mut("unreserved_keywords").clear();
    sqlite_dialect
        .sets_mut("unreserved_keywords")
        .extend(UNRESERVED_KEYWORDS);

    // SQLite accepts "name", [name] (lexed as a double quote) and `name` as identifiers.
    sqlite_dialect.replace_grammar(
        "QuotedIdentifierSegment",
        one_of(vec![
            TypedParser::new(SyntaxKind::DoubleQuote, SyntaxKind::QuotedIdentifier).to_matchable(),
            TypedParser::new(SyntaxKind::BackQuote, SyntaxKind::QuotedIdentifier).to_matchable(),
        ])
        .to_matchable(),
    );

    // Unlike in ANSI, an unquoted name can't start with a digit.
    sqlite_dialect.add([(
        "NakedIdentifierSegment".into(),
        SegmentGenerator::new(|dialect| {
            let pattern = dialect.sets("reserved_keywords").iter().join("|");

            RegexParser::new("[A-Z_][A-Z0-9_]*", SyntaxKind::NakedIdentifier)
                .anti_template(&format!("^({pattern})$"))
                .casefold(CaseFold::Upper)
                .to_matchable()
        })
        .into(),
    )]);

    // SQLite supports CTEs with DML statements (INSERT, UPDATE, DELETE)
    // since version 3.8.3. We add these to NonWithSelectableGrammar so
    // WithCompoundStatementSegment can use them.
    sqlite_dialect.add([(
        "NonWithSelectableGrammar".into(),
        one_of(vec![
            Ref::new("SetExpressionSegment").to_matchable(),
            optionally_bracketed(vec![Ref::new("SelectStatementSegment").to_matchable()])
                .to_matchable(),
            Ref::new("NonSetSelectableGrammar").to_matchable(),
            Ref::new("UpdateStatementSegment").to_matchable(),
            Ref::new("InsertStatementSegment").to_matchable(),
            Ref::new("DeleteStatementSegment").to_matchable(),
        ])
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.add([
        // SQLite blob literal segment (X'...' or x'...')
        (
            "BytesQuotedLiteralSegment".into(),
            TypedParser::new(SyntaxKind::BytesSingleQuote, SyntaxKind::BytesQuotedLiteral)
                .to_matchable()
                .into(),
        ),
        // SQLite bind parameter segments.
        (
            "AtSignLiteralSegment".into(),
            TypedParser::new(SyntaxKind::AtSignLiteral, SyntaxKind::AtSignLiteral)
                .to_matchable()
                .into(),
        ),
        (
            "ColonLiteralSegment".into(),
            TypedParser::new(SyntaxKind::ColonLiteral, SyntaxKind::ColonLiteral)
                .to_matchable()
                .into(),
        ),
        (
            "QuestionLiteralSegment".into(),
            TypedParser::new(SyntaxKind::QuestionLiteral, SyntaxKind::QuestionLiteral)
                .to_matchable()
                .into(),
        ),
        (
            "DollarLiteralSegment".into(),
            TypedParser::new(SyntaxKind::DollarLiteral, SyntaxKind::DollarLiteral)
                .to_matchable()
                .into(),
        ),
        (
            "QuestionMarkSegment".into(),
            StringParser::new("?", SyntaxKind::QuestionMark)
                .to_matchable()
                .into(),
        ),
        (
            "ColumnPathOperatorSegment".into(),
            StringParser::new("->", SyntaxKind::ColumnPathOperator)
                .to_matchable()
                .into(),
        ),
        (
            "InlinePathOperatorSegment".into(),
            StringParser::new("->>", SyntaxKind::ColumnPathOperator)
                .to_matchable()
                .into(),
        ),
        // SQLite allows named and argument based parameters to prevent SQL
        // injection: @name, ?, :name, ?NNN and $name.
        (
            "ParameterizedSegment".into(),
            NodeMatcher::new(SyntaxKind::ParameterizedExpression, |_| {
                one_of(vec![
                    Ref::new("AtSignLiteralSegment").to_matchable(),
                    Ref::new("QuestionMarkSegment").to_matchable(),
                    Ref::new("ColonLiteralSegment").to_matchable(),
                    Ref::new("QuestionLiteralSegment").to_matchable(),
                    Ref::new("DollarLiteralSegment").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        // Extend LiteralGrammar to include blob literals
        (
            "LiteralGrammar".into(),
            sqlite_dialect
                .grammar("LiteralGrammar")
                .copy(
                    Some(vec![
                        Ref::new("ParameterizedSegment").to_matchable(),
                        Ref::new("BytesQuotedLiteralSegment").to_matchable(),
                    ]),
                    None,
                    None,
                    None,
                    Vec::new(),
                    false,
                )
                .into(),
        ),
        (
            // A single value or a bracketed expression. A full expression would also take
            // the constraint in `DEFAULT 1 NOT NULL`.
            "ColumnConstraintDefaultGrammar".into(),
            NodeMatcher::new(SyntaxKind::Expression, |_| {
                Ref::new("Tail_Recurse_Expression_A_Grammar").to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "PatternMatchingGrammar".into(),
            Sequence::new(vec![
                Ref::keyword("NOT").optional().to_matchable(),
                one_of(vec![
                    Ref::keyword("GLOB").to_matchable(),
                    Ref::keyword("REGEXP").to_matchable(),
                    Ref::keyword("MATCH").to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "PrimaryKeyGrammar".into(),
            Sequence::new(vec![
                Ref::keyword("PRIMARY").to_matchable(),
                Ref::keyword("KEY").to_matchable(),
                one_of(vec![
                    Ref::keyword("ASC").to_matchable(),
                    Ref::keyword("DESC").to_matchable(),
                ])
                .config(|config| config.optional())
                .to_matchable(),
                Ref::new("ConflictClauseSegment").optional().to_matchable(),
                Sequence::new(vec![Ref::keyword("AUTOINCREMENT").to_matchable()])
                    .config(|config| {
                        config.optional();
                    })
                    .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "ConflictClauseSegment".into(),
            NodeMatcher::new(SyntaxKind::ConflictClause, |_| {
                Sequence::new(vec![
                    Ref::keyword("ON").to_matchable(),
                    Ref::keyword("CONFLICT").to_matchable(),
                    one_of(vec![
                        Ref::keyword("ROLLBACK").to_matchable(),
                        Ref::keyword("ABORT").to_matchable(),
                        Ref::keyword("FAIL").to_matchable(),
                        Ref::keyword("IGNORE").to_matchable(),
                        Ref::keyword("REPLACE").to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "TemporaryTransientGrammar".into(),
            Ref::new("TemporaryGrammar").to_matchable().into(),
        ),
        (
            "DateTimeLiteralGrammar".into(),
            Sequence::new(vec![
                one_of(vec![
                    Ref::keyword("DATE").to_matchable(),
                    Ref::keyword("DATETIME").to_matchable(),
                ])
                .to_matchable(),
                TypedParser::new(SyntaxKind::SingleQuote, SyntaxKind::DateConstructorLiteral)
                    .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "BaseExpressionElementGrammar".into(),
            one_of(vec![
                Ref::new("LiteralGrammar").to_matchable(),
                Ref::new("BareFunctionSegment").to_matchable(),
                Ref::new("FunctionSegment").to_matchable(),
                Ref::new("ColumnReferenceSegment").to_matchable(),
                Ref::new("ExpressionSegment").to_matchable(),
                Sequence::new(vec![
                    Ref::new("DatatypeSegment").to_matchable(),
                    Ref::new("LiteralGrammar").to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "AutoIncrementGrammar".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "CommentClauseSegment".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "IntervalExpressionSegment".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "TimeZoneGrammar".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "FetchClauseSegment".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "TrimParametersGrammar".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "LikeGrammar".into(),
            Sequence::new(vec![Ref::keyword("LIKE").to_matchable()])
                .to_matchable()
                .into(),
        ),
        (
            "OverlapsClauseSegment".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "MLTableExpressionSegment".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "MergeIntoLiteralGrammar".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "SamplingExpressionSegment".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "OrderByClauseTerminators".into(),
            one_of(vec![
                Ref::keyword("LIMIT").to_matchable(),
                Ref::keyword("WINDOW").to_matchable(),
                Ref::new("FrameClauseUnitGrammar").to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "WhereClauseTerminatorGrammar".into(),
            one_of(vec![
                Ref::keyword("LIMIT").to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("GROUP").to_matchable(),
                    Ref::keyword("BY").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("ORDER").to_matchable(),
                    Ref::keyword("BY").to_matchable(),
                ])
                .to_matchable(),
                Ref::keyword("WINDOW").to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "FromClauseTerminatorGrammar".into(),
            one_of(vec![
                Ref::keyword("WHERE").to_matchable(),
                Ref::keyword("LIMIT").to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("GROUP").to_matchable(),
                    Ref::keyword("BY").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("ORDER").to_matchable(),
                    Ref::keyword("BY").to_matchable(),
                ])
                .to_matchable(),
                Ref::keyword("WINDOW").to_matchable(),
                Ref::new("SetOperatorSegment").to_matchable(),
                Ref::new("WithNoSchemaBindingClauseSegment").to_matchable(),
                Ref::new("WithDataClauseSegment").to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "GroupByClauseTerminatorGrammar".into(),
            one_of(vec![
                Sequence::new(vec![
                    Ref::keyword("ORDER").to_matchable(),
                    Ref::keyword("BY").to_matchable(),
                ])
                .to_matchable(),
                Ref::keyword("LIMIT").to_matchable(),
                Ref::keyword("HAVING").to_matchable(),
                Ref::keyword("WINDOW").to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "PostFunctionGrammar".into(),
            Sequence::new(vec![
                Ref::new("FilterClauseGrammar").optional().to_matchable(),
                Ref::new("OverClauseSegment").optional().to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "FrameClauseUnitGrammar".into(),
            one_of(vec![
                Ref::keyword("ROWS").to_matchable(),
                Ref::keyword("RANGE").to_matchable(),
                Ref::keyword("GROUPS").to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "FrameClauseSegment".into(),
            NodeMatcher::new(SyntaxKind::FrameClause, |_| {
                Sequence::new(vec![
                    Ref::new("FrameClauseUnitGrammar").to_matchable(),
                    one_of(vec![
                        Sequence::new(vec![
                            Ref::keyword("UNBOUNDED").to_matchable(),
                            Ref::keyword("PRECEDING").to_matchable(),
                        ])
                        .to_matchable(),
                        Sequence::new(vec![
                            Ref::keyword("CURRENT").to_matchable(),
                            Ref::keyword("ROW").to_matchable(),
                        ])
                        .to_matchable(),
                        Sequence::new(vec![
                            Ref::new("ExpressionSegment").to_matchable(),
                            Ref::keyword("PRECEDING").to_matchable(),
                        ])
                        .to_matchable(),
                        Sequence::new(vec![
                            Ref::keyword("BETWEEN").to_matchable(),
                            one_of(vec![
                                Sequence::new(vec![
                                    Ref::keyword("UNBOUNDED").to_matchable(),
                                    Ref::keyword("PRECEDING").to_matchable(),
                                ])
                                .to_matchable(),
                                Sequence::new(vec![
                                    Ref::keyword("CURRENT").to_matchable(),
                                    Ref::keyword("ROW").to_matchable(),
                                ])
                                .to_matchable(),
                                Sequence::new(vec![
                                    Ref::new("ExpressionSegment").to_matchable(),
                                    Ref::keyword("FOLLOWING").to_matchable(),
                                ])
                                .to_matchable(),
                                Sequence::new(vec![
                                    Ref::new("ExpressionSegment").to_matchable(),
                                    Ref::keyword("PRECEDING").to_matchable(),
                                ])
                                .to_matchable(),
                            ])
                            .to_matchable(),
                            Ref::keyword("AND").to_matchable(),
                            one_of(vec![
                                Sequence::new(vec![
                                    Ref::keyword("UNBOUNDED").to_matchable(),
                                    Ref::keyword("FOLLOWING").to_matchable(),
                                ])
                                .to_matchable(),
                                Sequence::new(vec![
                                    Ref::keyword("CURRENT").to_matchable(),
                                    Ref::keyword("ROW").to_matchable(),
                                ])
                                .to_matchable(),
                                Sequence::new(vec![
                                    Ref::new("ExpressionSegment").to_matchable(),
                                    Ref::keyword("FOLLOWING").to_matchable(),
                                ])
                                .to_matchable(),
                                Sequence::new(vec![
                                    Ref::new("ExpressionSegment").to_matchable(),
                                    Ref::keyword("PRECEDING").to_matchable(),
                                ])
                                .to_matchable(),
                            ])
                            .to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .to_matchable(),
                    Sequence::new(vec![
                        Ref::keyword("EXCLUDE").to_matchable(),
                        one_of(vec![
                            Sequence::new(vec![
                                Ref::keyword("NO").to_matchable(),
                                Ref::keyword("OTHERS").to_matchable(),
                            ])
                            .to_matchable(),
                            Sequence::new(vec![
                                Ref::keyword("CURRENT").to_matchable(),
                                Ref::keyword("ROW").to_matchable(),
                            ])
                            .to_matchable(),
                            Ref::keyword("TIES").to_matchable(),
                            Ref::keyword("GROUP").to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .config(|this| this.optional())
                    .to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "IgnoreRespectNullsGrammar".into(),
            Nothing::new().to_matchable().into(),
        ),
        (
            "SelectClauseTerminatorGrammar".into(),
            one_of(vec![
                Ref::keyword("FROM")
                    .exclude(super::ansi::is_distinct_from_lookbehind())
                    .to_matchable(),
                Ref::keyword("WHERE").to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("ORDER").to_matchable(),
                    Ref::keyword("BY").to_matchable(),
                ])
                .to_matchable(),
                Ref::keyword("LIMIT").to_matchable(),
                Ref::new("SetOperatorSegment").to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "FunctionContentsGrammar".into(),
            AnyNumberOf::new(vec![
                Ref::new("ExpressionSegment").to_matchable(),
                Sequence::new(vec![
                    Ref::new("ExpressionSegment").to_matchable(),
                    Ref::keyword("AS").to_matchable(),
                    Ref::new("DatatypeSegment").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::new("TrimParametersGrammar").to_matchable(),
                    Ref::new("ExpressionSegment")
                        .optional()
                        .exclude(Ref::keyword("FROM"))
                        .config(|config| {
                            config.exclude = Ref::keyword("FROM").to_matchable().into();
                        })
                        .to_matchable(),
                    Ref::keyword("FROM").to_matchable(),
                    Ref::new("ExpressionSegment").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    one_of(vec![
                        Ref::new("DatetimeUnitSegment").to_matchable(),
                        Ref::new("ExpressionSegment").to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::keyword("FROM").to_matchable(),
                    Ref::new("ExpressionSegment").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("DISTINCT").optional().to_matchable(),
                    one_of(vec![
                        Ref::new("StarSegment").to_matchable(),
                        Delimited::new(vec![
                            Ref::new("FunctionContentsExpressionGrammar").to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable(),
                Ref::new("OrderByClauseSegment").to_matchable(),
                Sequence::new(vec![
                    one_of(vec![
                        Ref::new("QuotedLiteralSegment").to_matchable(),
                        Ref::new("SingleIdentifierGrammar").to_matchable(),
                        Ref::new("ColumnReferenceSegment").to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::keyword("IN").to_matchable(),
                    one_of(vec![
                        Ref::new("QuotedLiteralSegment").to_matchable(),
                        Ref::new("SingleIdentifierGrammar").to_matchable(),
                        Ref::new("ColumnReferenceSegment").to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable(),
                Ref::new("IndexColumnDefinitionSegment").to_matchable(),
                one_of(vec![
                    Ref::keyword("IGNORE").to_matchable(),
                    Sequence::new(vec![
                        one_of(vec![
                            Ref::keyword("ABORT").to_matchable(),
                            Ref::keyword("FAIL").to_matchable(),
                            Ref::keyword("ROLLBACK").to_matchable(),
                        ])
                        .to_matchable(),
                        Ref::new("CommaSegment").to_matchable(),
                        Ref::new("QuotedLiteralSegment").to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "Expression_A_Unary_Operator_Grammar".into(),
            one_of(vec![
                Ref::new("SignedSegmentGrammar")
                    .exclude(Sequence::new(vec![
                        Ref::new("QualifiedNumericLiteralSegment").to_matchable(),
                    ]))
                    .config(|config| {
                        config.exclude = Sequence::new(vec![
                            Ref::new("QualifiedNumericLiteralSegment").to_matchable(),
                        ])
                        .to_matchable()
                        .into();
                    })
                    .to_matchable(),
                Ref::new("TildeSegment").to_matchable(),
                Ref::new("NotOperatorGrammar").to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            // SQLite does not support quantified comparison operators.
            "Expression_A_Grammar".into(),
            Sequence::new(vec![
                Ref::new("Tail_Recurse_Expression_A_Grammar").to_matchable(),
                AnyNumberOf::new(vec![
                    one_of(vec![
                        Ref::new("LikeExpressionGrammar").to_matchable(),
                        Sequence::new(vec![
                            Ref::new("BinaryOperatorGrammar").to_matchable(),
                            Ref::new("Tail_Recurse_Expression_A_Grammar").to_matchable(),
                        ])
                        .to_matchable(),
                        Ref::new("InOperatorGrammar").to_matchable(),
                        Sequence::new(vec![
                            Ref::keyword("IS").to_matchable(),
                            Ref::keyword("NOT").optional().to_matchable(),
                            Ref::new("IsClauseGrammar").to_matchable(),
                        ])
                        .to_matchable(),
                        Ref::new("IsNullGrammar").to_matchable(),
                        Ref::new("NotNullGrammar").to_matchable(),
                        Ref::new("CollateGrammar").to_matchable(),
                        Sequence::new(vec![
                            Ref::keyword("NOT").optional().to_matchable(),
                            Ref::keyword("BETWEEN").to_matchable(),
                            Ref::new("Expression_B_Grammar").to_matchable(),
                            Ref::keyword("AND").to_matchable(),
                            Ref::new("Tail_Recurse_Expression_A_Grammar").to_matchable(),
                        ])
                        .to_matchable(),
                        Sequence::new(vec![
                            Ref::new("PatternMatchingGrammar").to_matchable(),
                            Ref::new("Expression_A_Grammar").to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "IsDistinctFromGrammar".into(),
            Sequence::new(vec![
                Ref::keyword("IS").to_matchable(),
                Ref::keyword("NOT").optional().to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("DISTINCT").to_matchable(),
                    Ref::keyword("FROM").to_matchable(),
                ])
                .config(|this| this.optional())
                .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "NanLiteralSegment".into(),
            Nothing::new().to_matchable().into(),
        ),
    ]);

    let binary_operator_grammar = sqlite_dialect.grammar("BinaryOperatorGrammar");
    sqlite_dialect.replace_grammar(
        "BinaryOperatorGrammar",
        binary_operator_grammar.copy(
            Some(vec![
                Ref::new("ColumnPathOperatorSegment").to_matchable(),
                Ref::new("InlinePathOperatorSegment").to_matchable(),
            ]),
            None,
            None,
            None,
            Vec::new(),
            false,
        ),
    );

    // `==` means the same as `=`.
    sqlite_dialect.replace_grammar(
        "EqualsSegment",
        MultiStringParser::new(
            vec!["=".into(), "==".into()],
            SyntaxKind::RawComparisonOperator,
        )
        .to_matchable(),
    );

    sqlite_dialect.replace_grammar("IsNullGrammar", Ref::keyword("ISNULL").to_matchable());
    sqlite_dialect.replace_grammar(
        "NotNullGrammar",
        one_of(vec![
            Ref::keyword("NOTNULL").to_matchable(),
            Sequence::new(vec![
                Ref::keyword("NOT").to_matchable(),
                Ref::keyword("NULL").to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );

    // SQLite does not support GROUPING SETS, despite inheriting ANSI's
    // GroupByClauseSegment.
    sqlite_dialect.replace_grammar("GroupingSetsClauseSegment", Nothing::new().to_matchable());

    sqlite_dialect.add([(
        "SetOperatorSegment".into(),
        NodeMatcher::new(SyntaxKind::SetOperator, |_| {
            one_of(vec![
                Sequence::new(vec![
                    Ref::keyword("UNION").to_matchable(),
                    one_of(vec![
                        Ref::keyword("DISTINCT").to_matchable(),
                        Ref::keyword("ALL").to_matchable(),
                    ])
                    .config(|config| {
                        config.optional();
                    })
                    .to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    one_of(vec![
                        Ref::keyword("INTERSECT").to_matchable(),
                        Ref::keyword("EXCEPT").to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::keyword("ALL").optional().to_matchable(),
                ])
                .to_matchable(),
            ])
            .config(|config| {
                config.exclude = Sequence::new(vec![
                    Ref::keyword("EXCEPT").to_matchable(),
                    Bracketed::new(vec![Anything::new().to_matchable()]).to_matchable(),
                ])
                .to_matchable()
                .into();
            })
            .to_matchable()
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.add([(
        // A column can be named `left`, an alias can't.
        "LeftAsColumnNameSegment".into(),
        StringParser::new("LEFT", SyntaxKind::NakedIdentifier)
            .to_matchable()
            .into(),
    )]);

    let base_column_reference =
        Delimited::new(vec![Ref::new("SingleIdentifierGrammar").to_matchable()])
            .config(|this| this.delimiter(Ref::new("ObjectReferenceDelimiterGrammar")))
            .to_matchable();
    sqlite_dialect.replace_grammar(
        "ColumnReferenceSegment",
        one_of(vec![
            base_column_reference.clone(),
            Ref::new("LeftAsColumnNameSegment").to_matchable(),
            Ref::new("FunctionSegment").to_matchable(),
            Ref::new("BareFunctionSegment").to_matchable(),
            Ref::new("LiteralGrammar").to_matchable(),
        ])
        .to_matchable(),
    );

    // `IN` also takes the name of a table: `a IN chosen`.
    sqlite_dialect.replace_grammar(
        "InOperatorGrammar",
        one_of(vec![
            sqlite_dialect.grammar("InOperatorGrammar"),
            Sequence::new(vec![
                Ref::keyword("NOT").optional().to_matchable(),
                Ref::keyword("IN").to_matchable(),
                Ref::new("TableReferenceSegment").to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );
    sqlite_dialect.replace_grammar(
        "ExplainStatementSegment",
        Sequence::new(vec![
            Ref::keyword("EXPLAIN").to_matchable(),
            Sequence::new(vec![
                Ref::keyword("QUERY").to_matchable(),
                Ref::keyword("PLAN").to_matchable(),
            ])
            .config(|this| this.optional())
            .to_matchable(),
            super::ansi::explainable_stmt().to_matchable(),
        ])
        .to_matchable(),
    );
    sqlite_dialect.replace_grammar(
        "CollateGrammar",
        Sequence::new(vec![
            Ref::keyword("COLLATE").to_matchable(),
            Ref::new("CollationReferenceSegment").to_matchable(),
        ])
        .to_matchable(),
    );
    sqlite_dialect.replace_grammar(
        "PostTableExpressionGrammar",
        one_of(vec![
            Sequence::new(vec![
                Ref::keyword("INDEXED").to_matchable(),
                Ref::keyword("BY").to_matchable(),
                Ref::new("IndexReferenceSegment").to_matchable(),
            ])
            .to_matchable(),
            Sequence::new(vec![
                Ref::keyword("NOT").to_matchable(),
                Ref::keyword("INDEXED").to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );
    // SQLite accepts any name after MATCH and ignores it.
    sqlite_dialect.replace_grammar(
        "ReferenceMatchGrammar",
        Sequence::new(vec![
            Ref::keyword("MATCH").to_matchable(),
            one_of(vec![
                Ref::keyword("FULL").to_matchable(),
                Ref::new("SingleIdentifierGrammar").to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );
    sqlite_dialect.replace_grammar(
        "ReferenceDefinitionGrammar",
        Sequence::new(vec![
            Ref::keyword("REFERENCES").to_matchable(),
            Ref::new("TableReferenceSegment").to_matchable(),
            Ref::new("ReferencedColumnListGrammar")
                .optional()
                .to_matchable(),
            AnyNumberOf::new(vec![
                Ref::new("ReferenceMatchGrammar").to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("ON").to_matchable(),
                    one_of(vec![
                        Ref::keyword("DELETE").to_matchable(),
                        Ref::keyword("UPDATE").to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::new("ReferentialActionGrammar").to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );

    let json_path_operator = one_of(vec![
        Ref::new("ColumnPathOperatorSegment").to_matchable(),
        Ref::new("InlinePathOperatorSegment").to_matchable(),
    ])
    .to_matchable();

    let base_table_reference = sqlite_dialect
        .grammar("TableReferenceSegment")
        .match_grammar(&sqlite_dialect)
        .unwrap()
        .clone();
    sqlite_dialect.replace_grammar(
        "TableReferenceSegment",
        one_of(vec![
            Sequence::new(vec![
                one_of(vec![
                    base_table_reference.clone(),
                    Ref::new("LiteralGrammar").to_matchable(),
                ])
                .to_matchable(),
                json_path_operator,
                Ref::new("LiteralGrammar").to_matchable(),
            ])
            .to_matchable(),
            base_table_reference,
        ])
        .to_matchable(),
    );

    sqlite_dialect.replace_grammar(
        "DatatypeSegment",
        one_of(vec![
            Sequence::new(vec![
                Ref::keyword("DOUBLE").to_matchable(),
                Ref::keyword("PRECISION").to_matchable(),
            ])
            .to_matchable(),
            Sequence::new(vec![
                Ref::keyword("UNSIGNED").to_matchable(),
                Ref::keyword("BIG").to_matchable(),
                Ref::keyword("INT").to_matchable(),
            ])
            .to_matchable(),
            Sequence::new(vec![
                one_of(vec![
                    Sequence::new(vec![
                        one_of(vec![
                            Ref::keyword("VARYING").to_matchable(),
                            Ref::keyword("NATIVE").to_matchable(),
                        ])
                        .to_matchable(),
                        one_of(vec![Ref::keyword("CHARACTER").to_matchable()]).to_matchable(),
                    ])
                    .to_matchable(),
                    Sequence::new(vec![
                        one_of(vec![Ref::keyword("CHARACTER").to_matchable()]).to_matchable(),
                        one_of(vec![
                            Ref::keyword("VARYING").to_matchable(),
                            Ref::keyword("NATIVE").to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::new("DatatypeIdentifierSegment").to_matchable(),
                ])
                .to_matchable(),
                Ref::new("BracketedArguments").optional().to_matchable(),
                Ref::keyword("UNSIGNED").optional().to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );
    // A type name can't be a reserved keyword. Otherwise a constraint that fails to parse
    // would become part of the column's type.
    sqlite_dialect.add([(
        "DatatypeIdentifierSegment".into(),
        SegmentGenerator::new(|dialect| {
            let pattern = dialect.sets("reserved_keywords").iter().join("|");

            one_of(vec![
                RegexParser::new("[A-Z_][A-Z0-9_]*", SyntaxKind::DataTypeIdentifier)
                    .anti_template(&format!("^({pattern})$"))
                    .to_matchable(),
                Ref::new("SingleIdentifierGrammar")
                    .exclude(Ref::new("NakedIdentifierSegment"))
                    .to_matchable(),
            ])
            .to_matchable()
        })
        .into(),
    )]);

    // SQLite ignores most type names, so a type can have extra words: `TEXT NULLABLE`.
    // They can't come after the arguments: `VARCHAR(10) NULLABLE` is an error.
    sqlite_dialect.add([(
        "ColumnDatatypeSegment".into(),
        NodeMatcher::new(SyntaxKind::DataType, |sqlite_dialect| {
            one_of(vec![
                sqlite_dialect
                    .grammar("DatatypeSegment")
                    .match_grammar(sqlite_dialect)
                    .unwrap(),
                Sequence::new(vec![
                    AnyNumberOf::new(vec![
                        Ref::new("DatatypeIdentifierSegment")
                            .exclude(Ref::new("ColumnConstraintSegment"))
                            .to_matchable(),
                    ])
                    .config(|config| config.min_times(1))
                    .to_matchable(),
                    Ref::new("BracketedArguments").optional().to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable()
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.replace_grammar(
        "ColumnDefinitionSegment",
        Sequence::new(vec![
            one_of(vec![
                Ref::new("SingleIdentifierGrammar").to_matchable(),
                // Unlike standard SQL, SQLite takes a table or column name in single quotes.
                Ref::new("SingleQuotedIdentifierSegment").to_matchable(),
                Ref::new("LeftAsColumnNameSegment").to_matchable(),
            ])
            .to_matchable(),
            Sequence::new(vec![
                Ref::new("ColumnDatatypeSegment")
                    .exclude(Ref::new("ColumnConstraintSegment"))
                    .to_matchable(),
                Bracketed::new(vec![Anything::new().to_matchable()])
                    .config(|config| config.optional())
                    .to_matchable(),
            ])
            .config(|config| config.optional())
            .to_matchable(),
            AnyNumberOf::new(vec![Ref::new("ColumnConstraintSegment").to_matchable()])
                .to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.add([(
        "TableEndClauseSegment".into(),
        NodeMatcher::new(SyntaxKind::TableEndClauseSegment, |_| {
            Delimited::new(vec![
                Sequence::new(vec![
                    Ref::keyword("WITHOUT").to_matchable(),
                    Ref::keyword("ROWID").to_matchable(),
                ])
                .to_matchable(),
                Ref::keyword("STRICT").to_matchable(),
            ])
            .to_matchable()
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.replace_grammar(
        "ValuesClauseSegment",
        Sequence::new(vec![
            Ref::keyword("VALUES").to_matchable(),
            Delimited::new(vec![
                Sequence::new(vec![
                    Bracketed::new(vec![
                        Delimited::new(vec![
                            Ref::keyword("DEFAULT").to_matchable(),
                            Ref::new("ExpressionSegment").to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .config(|config| {
                        config.parse_mode(ParseMode::Greedy);
                    })
                    .to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );
    sqlite_dialect.add([
        (
            "IndexColumnDefinitionSegment".into(),
            NodeMatcher::new(SyntaxKind::IndexColumnDefinition, |_| {
                Sequence::new(vec![
                    one_of(vec![
                        Ref::new("SingleIdentifierGrammar").to_matchable(),
                        // Takes a `COLLATE name` too.
                        Ref::new("ExpressionSegment").to_matchable(),
                    ])
                    .to_matchable(),
                    one_of(vec![
                        Ref::keyword("ASC").to_matchable(),
                        Ref::keyword("DESC").to_matchable(),
                    ])
                    .config(|config| {
                        config.optional();
                    })
                    .to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "ConflictTargetSegment".into(),
            NodeMatcher::new(SyntaxKind::ConflictTarget, |_| {
                Sequence::new(vec![
                    Delimited::new(vec![
                        Ref::new("IndexColumnDefinitionSegment").to_matchable(),
                    ])
                    .to_matchable(),
                    Sequence::new(vec![
                        Ref::keyword("WHERE").to_matchable(),
                        Ref::new("ExpressionSegment").to_matchable(),
                    ])
                    .config(|this| this.optional())
                    .to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "UpsertClauseSegment".into(),
            NodeMatcher::new(SyntaxKind::UpsertClause, |_| {
                Sequence::new(vec![
                    Ref::keyword("ON").to_matchable(),
                    Ref::keyword("CONFLICT").to_matchable(),
                    Ref::new("ConflictTargetSegment").optional().to_matchable(),
                    Ref::keyword("DO").to_matchable(),
                    one_of(vec![
                        Ref::keyword("NOTHING").to_matchable(),
                        Sequence::new(vec![
                            Ref::keyword("UPDATE").to_matchable(),
                            Ref::keyword("SET").to_matchable(),
                            MetaSegment::indent().to_matchable(),
                            Delimited::new(vec![
                                Sequence::new(vec![
                                    one_of(vec![
                                        Ref::new("SingleIdentifierGrammar").to_matchable(),
                                        Ref::new("BracketedColumnReferenceListGrammar")
                                            .to_matchable(),
                                    ])
                                    .to_matchable(),
                                    Ref::new("EqualsSegment").to_matchable(),
                                    Ref::new("ExpressionSegment").to_matchable(),
                                ])
                                .to_matchable(),
                            ])
                            .to_matchable(),
                            MetaSegment::dedent().to_matchable(),
                            Sequence::new(vec![
                                Ref::keyword("WHERE").to_matchable(),
                                Ref::new("ExpressionSegment").to_matchable(),
                            ])
                            .config(|this| this.optional())
                            .to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "InsertStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::InsertStatement, |_| {
                Sequence::new(vec![
                    one_of(vec![
                        Sequence::new(vec![
                            Ref::keyword("INSERT").to_matchable(),
                            Sequence::new(vec![
                                Ref::keyword("OR").to_matchable(),
                                one_of(vec![
                                    Ref::keyword("ABORT").to_matchable(),
                                    Ref::keyword("FAIL").to_matchable(),
                                    Ref::keyword("IGNORE").to_matchable(),
                                    Ref::keyword("REPLACE").to_matchable(),
                                    Ref::keyword("ROLLBACK").to_matchable(),
                                ])
                                .to_matchable(),
                            ])
                            .config(|config| {
                                config.optional();
                            })
                            .to_matchable(),
                        ])
                        .to_matchable(),
                        Ref::keyword("REPLACE").to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::keyword("INTO").to_matchable(),
                    Ref::new("TableReferenceSegment").to_matchable(),
                    Ref::new("BracketedColumnReferenceListGrammar")
                        .optional()
                        .to_matchable(),
                    one_of(vec![
                        Sequence::new(vec![
                            Ref::new("ValuesClauseSegment").to_matchable(),
                            Ref::new("UpsertClauseSegment").optional().to_matchable(),
                        ])
                        .to_matchable(),
                        Sequence::new(vec![
                            optionally_bracketed(vec![
                                Ref::new("SelectableGrammar").to_matchable(),
                            ])
                            .to_matchable(),
                            Ref::new("UpsertClauseSegment").optional().to_matchable(),
                        ])
                        .to_matchable(),
                        Ref::new("DefaultValuesGrammar").to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::new("ReturningClauseSegment").optional().to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "DeleteStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::DeleteStatement, |_| {
                Sequence::new(vec![
                    Ref::keyword("DELETE").to_matchable(),
                    Ref::new("FromClauseSegment").to_matchable(),
                    Ref::new("WhereClauseSegment").optional().to_matchable(),
                    Ref::new("ReturningClauseSegment").optional().to_matchable(),
                    Ref::new("OrderByClauseSegment").optional().to_matchable(),
                    Ref::new("LimitClauseSegment").optional().to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "UpdateStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::UpdateStatement, |_| {
                Sequence::new(vec![
                    Ref::keyword("UPDATE").to_matchable(),
                    Sequence::new(vec![
                        Ref::keyword("OR").to_matchable(),
                        one_of(vec![
                            Ref::keyword("ABORT").to_matchable(),
                            Ref::keyword("FAIL").to_matchable(),
                            Ref::keyword("IGNORE").to_matchable(),
                            Ref::keyword("REPLACE").to_matchable(),
                            Ref::keyword("ROLLBACK").to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .config(|this| this.optional())
                    .to_matchable(),
                    MetaSegment::indent().to_matchable(),
                    Ref::new("TableReferenceSegment").to_matchable(),
                    Ref::new("AliasExpressionSegment").optional().to_matchable(),
                    MetaSegment::dedent().to_matchable(),
                    Ref::new("SetClauseListSegment").to_matchable(),
                    Ref::new("FromClauseSegment").optional().to_matchable(),
                    Ref::new("WhereClauseSegment").optional().to_matchable(),
                    Ref::new("ReturningClauseSegment").optional().to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
    ]);

    sqlite_dialect.replace_grammar(
        "SetClauseSegment",
        Sequence::new(vec![
            one_of(vec![
                Ref::new("SingleIdentifierGrammar").to_matchable(),
                Ref::new("LeftAsColumnNameSegment").to_matchable(),
                Ref::new("BracketedColumnReferenceListGrammar").to_matchable(),
            ])
            .to_matchable(),
            Ref::new("EqualsSegment").to_matchable(),
            Ref::new("ExpressionSegment").to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.replace_grammar(
        "ColumnConstraintSegment",
        Sequence::new(vec![
            Sequence::new(vec![
                Ref::keyword("CONSTRAINT").to_matchable(),
                Ref::new("ObjectReferenceSegment").to_matchable(),
            ])
            .config(|config| config.optional())
            .to_matchable(),
            one_of(vec![
                Sequence::new(vec![
                    Ref::keyword("NOT").optional().to_matchable(),
                    Ref::keyword("NULL").to_matchable(),
                    Ref::new("ConflictClauseSegment").optional().to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("CHECK").to_matchable(),
                    Bracketed::new(vec![Ref::new("ExpressionSegment").to_matchable()])
                        .to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("DEFAULT").to_matchable(),
                    Ref::new("ColumnConstraintDefaultGrammar").to_matchable(),
                ])
                .to_matchable(),
                Ref::new("PrimaryKeyGrammar").to_matchable(),
                Sequence::new(vec![
                    Ref::new("UniqueKeyGrammar").to_matchable(),
                    Ref::new("ConflictClauseSegment").optional().to_matchable(),
                ])
                .to_matchable(),
                Ref::new("AutoIncrementGrammar").to_matchable(),
                Ref::new("ReferenceDefinitionGrammar").to_matchable(),
                Ref::new("CommentClauseSegment").to_matchable(),
                Ref::new("CollateGrammar").to_matchable(),
                Sequence::new(vec![
                    Sequence::new(vec![
                        Ref::keyword("GENERATED").to_matchable(),
                        Ref::keyword("ALWAYS").to_matchable(),
                    ])
                    .config(|this| this.optional())
                    .to_matchable(),
                    Ref::keyword("AS").to_matchable(),
                    Bracketed::new(vec![Ref::new("ExpressionSegment").to_matchable()])
                        .to_matchable(),
                    one_of(vec![
                        Ref::keyword("STORED").to_matchable(),
                        Ref::keyword("VIRTUAL").to_matchable(),
                    ])
                    .config(|this| this.optional())
                    .to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
            one_of(vec![
                Ref::keyword("DEFERRABLE").to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("NOT").to_matchable(),
                    Ref::keyword("DEFERRABLE").to_matchable(),
                ])
                .to_matchable(),
            ])
            .config(|config| {
                config.optional();
            })
            .to_matchable(),
            one_of(vec![
                Sequence::new(vec![
                    Ref::keyword("INITIALLY").to_matchable(),
                    Ref::keyword("DEFERRED").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("INITIALLY").to_matchable(),
                    Ref::keyword("IMMEDIATE").to_matchable(),
                ])
                .to_matchable(),
            ])
            .config(|config| {
                config.optional();
            })
            .to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.replace_grammar(
        "TableConstraintSegment",
        Sequence::new(vec![
            Sequence::new(vec![
                Ref::keyword("CONSTRAINT").to_matchable(),
                Ref::new("ObjectReferenceSegment").to_matchable(),
            ])
            .config(|config| {
                config.optional();
            })
            .to_matchable(),
            one_of(vec![
                Sequence::new(vec![
                    Ref::keyword("CHECK").to_matchable(),
                    Bracketed::new(vec![Ref::new("ExpressionSegment").to_matchable()])
                        .to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    one_of(vec![
                        Sequence::new(vec![
                            Ref::keyword("UNIQUE").to_matchable(),
                            Bracketed::new(vec![indexed_columns_grammar()]).to_matchable(),
                        ])
                        .to_matchable(),
                        Sequence::new(vec![
                            Ref::new("PrimaryKeyGrammar").to_matchable(),
                            Bracketed::new(vec![
                                indexed_columns_grammar(),
                                Ref::keyword("AUTOINCREMENT").optional().to_matchable(),
                            ])
                            .to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::new("ConflictClauseSegment").optional().to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::new("ForeignKeyGrammar").to_matchable(),
                    Ref::new("BracketedColumnReferenceListGrammar").to_matchable(),
                    Ref::new("ReferenceDefinitionGrammar").to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
            one_of(vec![
                Ref::keyword("DEFERRABLE").to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("NOT").to_matchable(),
                    Ref::keyword("DEFERRABLE").to_matchable(),
                ])
                .to_matchable(),
            ])
            .config(|config| {
                config.optional();
            })
            .to_matchable(),
            one_of(vec![
                Sequence::new(vec![
                    Ref::keyword("INITIALLY").to_matchable(),
                    Ref::keyword("DEFERRED").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("INITIALLY").to_matchable(),
                    Ref::keyword("IMMEDIATE").to_matchable(),
                ])
                .to_matchable(),
            ])
            .config(|config| {
                config.optional();
            })
            .to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.replace_grammar(
        "CreateTableStatementSegment",
        Sequence::new(vec![
            Ref::keyword("CREATE").to_matchable(),
            Ref::new("TemporaryTransientGrammar")
                .optional()
                .to_matchable(),
            Ref::keyword("TABLE").to_matchable(),
            Ref::new("IfNotExistsGrammar").optional().to_matchable(),
            one_of(vec![
                Ref::new("TableReferenceSegment").to_matchable(),
                Ref::new("SingleQuotedIdentifierSegment").to_matchable(),
            ])
            .to_matchable(),
            one_of(vec![
                Bracketed::new(vec![
                    Delimited::new(vec![
                        // The comma between two table constraints is optional.
                        AnyNumberOf::new(vec![Ref::new("TableConstraintSegment").to_matchable()])
                            .config(|config| config.min_times(1))
                            .to_matchable(),
                        Ref::new("ColumnDefinitionSegment").to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("AS").to_matchable(),
                    optionally_bracketed(vec![Ref::new("SelectableGrammar").to_matchable()])
                        .to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
            Ref::new("TableEndClauseSegment").optional().to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.replace_grammar(
        "TransactionStatementSegment",
        one_of(vec![
            Sequence::new(vec![
                one_of(vec![
                    Ref::keyword("BEGIN").to_matchable(),
                    Ref::keyword("COMMIT").to_matchable(),
                    Ref::keyword("ROLLBACK").to_matchable(),
                    Ref::keyword("END").to_matchable(),
                ])
                .to_matchable(),
                one_of(vec![
                    Ref::keyword("DEFERRED").to_matchable(),
                    Ref::keyword("IMMEDIATE").to_matchable(),
                    Ref::keyword("EXCLUSIVE").to_matchable(),
                ])
                .config(|config| config.optional())
                .to_matchable(),
                Ref::keyword("TRANSACTION").optional().to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("TO").to_matchable(),
                    Ref::keyword("SAVEPOINT").optional().to_matchable(),
                    Ref::new("ObjectReferenceSegment").to_matchable(),
                ])
                .config(|config| config.optional())
                .to_matchable(),
            ])
            .to_matchable(),
            Sequence::new(vec![
                Ref::keyword("SAVEPOINT").to_matchable(),
                Ref::new("ObjectReferenceSegment").to_matchable(),
            ])
            .to_matchable(),
            Sequence::new(vec![
                Ref::keyword("RELEASE").to_matchable(),
                Ref::keyword("SAVEPOINT").optional().to_matchable(),
                Ref::new("ObjectReferenceSegment").to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.add([(
        "PragmaReferenceSegment".into(),
        NodeMatcher::new(SyntaxKind::PragmaReference, |_| {
            super::ansi::dotted_reference(
                one_of(vec![
                    Ref::new("SingleIdentifierGrammar").to_matchable(),
                    Ref::new("NakedIdentifierFullSegment").to_matchable(),
                ])
                .to_matchable(),
            )
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.add([(
        "PragmaStatementSegment".into(),
        NodeMatcher::new(SyntaxKind::PragmaStatement, |_| {
            let pragma_value = one_of(vec![
                Ref::new("LiteralGrammar").to_matchable(),
                Ref::new("BooleanLiteralGrammar").to_matchable(),
                Ref::keyword("YES").to_matchable(),
                Ref::keyword("NO").to_matchable(),
                Ref::keyword("ON").to_matchable(),
                Ref::keyword("OFF").to_matchable(),
                Ref::keyword("NONE").to_matchable(),
                Ref::keyword("FULL").to_matchable(),
                Ref::keyword("INCREMENTAL").to_matchable(),
                Ref::keyword("DELETE").to_matchable(),
                Ref::keyword("TRUNCATE").to_matchable(),
                Ref::keyword("PERSIST").to_matchable(),
                Ref::keyword("MEMORY").to_matchable(),
                Ref::keyword("WAL").to_matchable(),
                Ref::keyword("NORMAL").to_matchable(),
                Ref::keyword("EXCLUSIVE").to_matchable(),
                Ref::keyword("FAST").to_matchable(),
                Ref::keyword("EXTRA").to_matchable(),
                Ref::keyword("DEFAULT").to_matchable(),
                Ref::keyword("FILE").to_matchable(),
                Ref::keyword("PASSIVE").to_matchable(),
                Ref::keyword("RESTART").to_matchable(),
                Ref::keyword("RESET").to_matchable(),
                Ref::new("SingleIdentifierGrammar").to_matchable(),
            ]);

            Sequence::new(vec![
                Ref::keyword("PRAGMA").to_matchable(),
                Ref::new("PragmaReferenceSegment").to_matchable(),
                one_of(vec![
                    Bracketed::new(vec![pragma_value.clone().to_matchable()]).to_matchable(),
                    Bracketed::new(vec![Ref::new("ObjectReferenceSegment").to_matchable()])
                        .to_matchable(),
                ])
                .config(|config| {
                    config.optional();
                })
                .to_matchable(),
                Sequence::new(vec![
                    Ref::new("EqualsSegment").to_matchable(),
                    optionally_bracketed(vec![pragma_value.to_matchable()]).to_matchable(),
                ])
                .config(|config| {
                    config.optional();
                })
                .to_matchable(),
            ])
            .to_matchable()
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.replace_grammar(
        "CreateTriggerStatementSegment",
        Sequence::new(vec![
            Ref::keyword("CREATE").to_matchable(),
            Ref::new("TemporaryGrammar").optional().to_matchable(),
            Ref::keyword("TRIGGER").to_matchable(),
            Ref::new("IfNotExistsGrammar").optional().to_matchable(),
            Ref::new("TriggerReferenceSegment").to_matchable(),
            one_of(vec![
                Ref::keyword("BEFORE").to_matchable(),
                Ref::keyword("AFTER").to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("INSTEAD").to_matchable(),
                    Ref::keyword("OF").to_matchable(),
                ])
                .to_matchable(),
            ])
            .config(|config| {
                config.optional();
            })
            .to_matchable(),
            one_of(vec![
                Ref::keyword("DELETE").to_matchable(),
                Ref::keyword("INSERT").to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("UPDATE").to_matchable(),
                    Sequence::new(vec![
                        Ref::keyword("OF").to_matchable(),
                        Delimited::new(vec![Ref::new("ColumnReferenceSegment").to_matchable()])
                            .to_matchable(),
                    ])
                    .config(|config| {
                        config.optional();
                    })
                    .to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
            Ref::keyword("ON").to_matchable(),
            Ref::new("TableReferenceSegment").to_matchable(),
            Sequence::new(vec![
                Ref::keyword("FOR").to_matchable(),
                Ref::keyword("EACH").to_matchable(),
                Ref::keyword("ROW").to_matchable(),
            ])
            .config(|config| {
                config.optional();
            })
            .to_matchable(),
            Sequence::new(vec![
                Ref::keyword("WHEN").to_matchable(),
                MetaSegment::indent().to_matchable(),
                optionally_bracketed(vec![Ref::new("ExpressionSegment").to_matchable()])
                    .to_matchable(),
                MetaSegment::dedent().to_matchable(),
            ])
            .config(|config| {
                config.optional();
            })
            .to_matchable(),
            Ref::keyword("BEGIN").to_matchable(),
            MetaSegment::indent().to_matchable(),
            Delimited::new(vec![
                Ref::new("UpdateStatementSegment").to_matchable(),
                Ref::new("InsertStatementSegment").to_matchable(),
                Ref::new("DeleteStatementSegment").to_matchable(),
                Ref::new("SelectableGrammar").to_matchable(),
            ])
            .config(|config| {
                config.delimiter(
                    AnyNumberOf::new(vec![Ref::new("DelimiterGrammar").to_matchable()]).config(
                        |config| {
                            config.min_times = 1;
                        },
                    ),
                );
                config.allow_trailing = true;
            })
            .to_matchable(),
            MetaSegment::dedent().to_matchable(),
            Ref::keyword("END").to_matchable(),
        ])
        .to_matchable(),
    );
    sqlite_dialect.add([(
        "UnorderedSelectStatementSegment".into(),
        NodeMatcher::new(SyntaxKind::SelectStatement, |_| {
            Sequence::new(vec![
                Ref::new("SelectClauseSegment").to_matchable(),
                Ref::new("FromClauseSegment").optional().to_matchable(),
                Ref::new("WhereClauseSegment").optional().to_matchable(),
                Ref::new("GroupByClauseSegment").optional().to_matchable(),
                Ref::new("HavingClauseSegment").optional().to_matchable(),
                Ref::new("OverlapsClauseSegment").optional().to_matchable(),
                Ref::new("NamedWindowSegment").optional().to_matchable(),
            ])
            .to_matchable()
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.add([(
        "SelectStatementSegment".into(),
        NodeMatcher::new(SyntaxKind::SelectStatement, |sqlite_dialect| {
            sqlite_dialect
                .grammar("UnorderedSelectStatementSegment")
                .match_grammar(sqlite_dialect)
                .unwrap()
                .copy(
                    Some(vec![
                        Ref::new("OrderByClauseSegment").optional().to_matchable(),
                        Ref::new("FetchClauseSegment").optional().to_matchable(),
                        Ref::new("LimitClauseSegment").optional().to_matchable(),
                        Ref::new("NamedWindowSegment").optional().to_matchable(),
                    ]),
                    None,
                    None,
                    None,
                    Vec::new(),
                    false,
                )
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.replace_grammar(
        "CreateIndexStatementSegment",
        Sequence::new(vec![
            Ref::keyword("CREATE").to_matchable(),
            Ref::keyword("UNIQUE").optional().to_matchable(),
            Ref::keyword("INDEX").to_matchable(),
            Ref::new("IfNotExistsGrammar").optional().to_matchable(),
            Ref::new("IndexReferenceSegment").to_matchable(),
            Ref::keyword("ON").to_matchable(),
            Ref::new("TableReferenceSegment").to_matchable(),
            Sequence::new(vec![
                Bracketed::new(vec![
                    Delimited::new(vec![
                        Ref::new("IndexColumnDefinitionSegment").to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
            Ref::new("WhereClauseSegment").optional().to_matchable(),
        ])
        .to_matchable(),
    );

    // Each module reads the text of its arguments in its own way: FTS4 takes `content='a'` but
    // not `content = 'a'`.
    sqlite_dialect.add([(
        "VirtualTableArgumentsSegment".into(),
        NodeMatcher::new(SyntaxKind::VirtualTableArguments, |_| {
            one_of(vec![
                Delimited::new(vec![
                    Sequence::new(vec![
                        Ref::new("SingleIdentifierGrammar").to_matchable(),
                        Ref::new("EqualsSegment").to_matchable(),
                        one_of(vec![
                            Ref::new("QuotedLiteralSegment").to_matchable(),
                            Ref::new("NumericLiteralSegment").to_matchable(),
                            Ref::new("ObjectReferenceSegment").to_matchable(),
                        ])
                        .to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::new("QuotedLiteralSegment").to_matchable(),
                    Ref::new("NumericLiteralSegment").to_matchable(),
                    Ref::new("SingleIdentifierGrammar").to_matchable(),
                ])
                .to_matchable(),
                Anything::new().to_matchable(),
            ])
            .to_matchable()
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.add([(
        "CreateVirtualTableStatementSegment".into(),
        NodeMatcher::new(SyntaxKind::CreateVirtualTableStatement, |_| {
            Sequence::new(vec![
                Ref::keyword("CREATE").to_matchable(),
                Ref::keyword("VIRTUAL").to_matchable(),
                Ref::keyword("TABLE").to_matchable(),
                Ref::new("IfNotExistsGrammar").optional().to_matchable(),
                Ref::new("TableReferenceSegment").to_matchable(),
                Ref::keyword("USING").to_matchable(),
                Ref::new("SingleIdentifierGrammar").to_matchable(),
                Bracketed::new(vec![
                    Ref::new("VirtualTableArgumentsSegment")
                        .optional()
                        .to_matchable(),
                ])
                .config(|config| config.optional())
                .to_matchable(),
            ])
            .to_matchable()
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.replace_grammar(
        "CreateViewStatementSegment",
        Sequence::new(vec![
            Ref::keyword("CREATE").to_matchable(),
            Ref::new("TemporaryGrammar").optional().to_matchable(),
            Ref::keyword("VIEW").to_matchable(),
            Ref::new("IfNotExistsGrammar").optional().to_matchable(),
            Ref::new("TableReferenceSegment").to_matchable(),
            Ref::new("BracketedColumnReferenceListGrammar")
                .optional()
                .to_matchable(),
            Ref::keyword("AS").to_matchable(),
            optionally_bracketed(vec![Ref::new("SelectableGrammar").to_matchable()]).to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.add([
        (
            "AttachStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::AttachStatement, |_| {
                // https://www.sqlite.org/lang_attach.html
                Sequence::new(vec![
                    Ref::keyword("ATTACH").to_matchable(),
                    Ref::keyword("DATABASE").optional().to_matchable(),
                    Ref::new("ExpressionSegment").to_matchable(),
                    Ref::keyword("AS").to_matchable(),
                    Ref::new("SchemaReferenceSegment").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "DetachStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::DetachStatement, |_| {
                // https://www.sqlite.org/lang_detach.html
                Sequence::new(vec![
                    Ref::keyword("DETACH").to_matchable(),
                    Ref::keyword("DATABASE").optional().to_matchable(),
                    Ref::new("SchemaReferenceSegment").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "VacuumStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::VacuumStatement, |_| {
                // https://www.sqlite.org/lang_vacuum.html
                Sequence::new(vec![
                    Ref::keyword("VACUUM").to_matchable(),
                    Ref::new("SchemaReferenceSegment").optional().to_matchable(),
                    Sequence::new(vec![
                        Ref::keyword("INTO").to_matchable(),
                        Ref::new("ExpressionSegment").to_matchable(),
                    ])
                    .config(|config| {
                        config.optional();
                    })
                    .to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "ReindexStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::ReindexStatement, |_| {
                // https://www.sqlite.org/lang_reindex.html
                //
                // The optional argument is a collation name, or a table or
                // index name which may be schema-qualified. They are not
                // distinguishable syntactically, so both are matched as an
                // object reference.
                Sequence::new(vec![
                    Ref::keyword("REINDEX").to_matchable(),
                    Ref::new("ObjectReferenceSegment").optional().to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "AnalyzeStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::AnalyzeStatement, |_| {
                // https://www.sqlite.org/lang_analyze.html
                //
                // The optional argument is a schema name, or a table or index
                // name which may be schema-qualified. They are not
                // distinguishable syntactically, so both are matched as an
                // object reference.
                Sequence::new(vec![
                    Ref::keyword("ANALYZE").to_matchable(),
                    Ref::new("ObjectReferenceSegment").optional().to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
    ]);

    sqlite_dialect.replace_grammar(
        "StatementSegment",
        one_of(vec![
            Ref::new("AlterTableStatementSegment").to_matchable(),
            Ref::new("AnalyzeStatementSegment").to_matchable(),
            Ref::new("AttachStatementSegment").to_matchable(),
            Ref::new("CreateIndexStatementSegment").to_matchable(),
            Ref::new("CreateTableStatementSegment").to_matchable(),
            Ref::new("CreateVirtualTableStatementSegment").to_matchable(),
            Ref::new("CreateTriggerStatementSegment").to_matchable(),
            Ref::new("CreateViewStatementSegment").to_matchable(),
            Ref::new("DeleteStatementSegment").to_matchable(),
            Ref::new("DetachStatementSegment").to_matchable(),
            Ref::new("DropIndexStatementSegment").to_matchable(),
            Ref::new("DropTableStatementSegment").to_matchable(),
            Ref::new("DropTriggerStatementSegment").to_matchable(),
            Ref::new("DropViewStatementSegment").to_matchable(),
            Ref::new("ExplainStatementSegment").to_matchable(),
            Ref::new("InsertStatementSegment").to_matchable(),
            Ref::new("PragmaStatementSegment").to_matchable(),
            Ref::new("ReindexStatementSegment").to_matchable(),
            Ref::new("SelectableGrammar").to_matchable(),
            Ref::new("TransactionStatementSegment").to_matchable(),
            Ref::new("UpdateStatementSegment").to_matchable(),
            Ref::new("VacuumStatementSegment").to_matchable(),
            Bracketed::new(vec![Ref::new("StatementSegment").to_matchable()]).to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.replace_grammar(
        "AlterTableStatementSegment",
        Sequence::new(vec![
            Ref::keyword("ALTER").to_matchable(),
            Ref::keyword("TABLE").to_matchable(),
            Ref::new("TableReferenceSegment").to_matchable(),
            one_of(vec![
                Sequence::new(vec![
                    Ref::keyword("RENAME").to_matchable(),
                    Ref::keyword("TO").to_matchable(),
                    Ref::new("SingleIdentifierGrammar").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("RENAME").to_matchable(),
                    Ref::keyword("COLUMN").optional().to_matchable(),
                    Ref::new("ColumnReferenceSegment").to_matchable(),
                    Ref::keyword("TO").to_matchable(),
                    Ref::new("SingleIdentifierGrammar").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("ADD").to_matchable(),
                    Ref::keyword("COLUMN").optional().to_matchable(),
                    Ref::new("ColumnDefinitionSegment").to_matchable(),
                ])
                .to_matchable(),
                Sequence::new(vec![
                    Ref::keyword("DROP").to_matchable(),
                    Ref::keyword("COLUMN").optional().to_matchable(),
                    Ref::new("ColumnReferenceSegment").to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.replace_grammar(
        "CTEDefinitionSegment",
        Sequence::new(vec![
            Ref::new("SingleIdentifierGrammar").to_matchable(),
            Ref::new("CTEColumnList").optional().to_matchable(),
            Ref::keyword("AS").to_matchable(),
            Sequence::new(vec![
                Ref::keyword("NOT").optional().to_matchable(),
                Ref::keyword("MATERIALIZED").to_matchable(),
            ])
            .config(|this| this.optional())
            .to_matchable(),
            Bracketed::new(vec![Ref::new("SelectableGrammar").to_matchable()])
                .config(|this| this.parse_mode = ParseMode::Greedy)
                .to_matchable(),
        ])
        .to_matchable(),
    );

    sqlite_dialect.add([(
        "ReturningClauseSegment".into(),
        Sequence::new(vec![
            Ref::keyword("RETURNING").to_matchable(),
            MetaSegment::indent().to_matchable(),
            one_of(vec![
                Ref::new("StarSegment").to_matchable(),
                Delimited::new(vec![
                    Sequence::new(vec![
                        Ref::new("ExpressionSegment").to_matchable(),
                        Ref::new("AsAliasExpressionSegment")
                            .optional()
                            .to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable(),
            MetaSegment::dedent().to_matchable(),
        ])
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect.add([(
        "AsAliasExpressionSegment".into(),
        NodeMatcher::new(SyntaxKind::AliasExpression, |_| {
            Sequence::new(vec![
                MetaSegment::indent().to_matchable(),
                Ref::keyword("AS").to_matchable(),
                Ref::new("SingleIdentifierGrammar").to_matchable(),
                MetaSegment::dedent().to_matchable(),
            ])
            .to_matchable()
        })
        .to_matchable()
        .into(),
    )]);

    sqlite_dialect
}

/// The columns of a `PRIMARY KEY` or `UNIQUE` table constraint.
fn indexed_columns_grammar() -> Matchable {
    Delimited::new(vec![
        Sequence::new(vec![
            Ref::new("ColumnReferenceSegment").to_matchable(),
            Ref::new("CollateGrammar").optional().to_matchable(),
            one_of(vec![
                Ref::keyword("ASC").to_matchable(),
                Ref::keyword("DESC").to_matchable(),
            ])
            .config(|config| config.optional())
            .to_matchable(),
        ])
        .to_matchable(),
    ])
    .to_matchable()
}

fn sqlite_block_comment(cursor: &mut Cursor) -> bool {
    if cursor.shift() != '/' || cursor.shift() != '*' {
        return false;
    }

    let mut depth = 1usize;
    loop {
        match cursor.shift() {
            '\0' => return true,
            '/' if cursor.peek() == '*' => {
                cursor.shift();
                depth += 1;
            }
            '*' if cursor.peek() == '/' => {
                cursor.shift();
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
            _ => {}
        }
    }
}
