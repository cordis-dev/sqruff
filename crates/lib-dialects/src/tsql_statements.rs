//! T-SQL statements that administer a server or a database rather than query it.

use sqruff_lib_core::dialects::Dialect;
use sqruff_lib_core::dialects::syntax::SyntaxKind;
use sqruff_lib_core::helpers::{Config, ToMatchable};
use sqruff_lib_core::parser::grammar::Ref;
use sqruff_lib_core::parser::grammar::anyof::{AnyNumberOf, one_of, optionally_bracketed};
use sqruff_lib_core::parser::grammar::delimited::Delimited;
use sqruff_lib_core::parser::grammar::sequence::{Bracketed, Sequence};
use sqruff_lib_core::parser::matchable::{Matchable, MatchableTrait};
use sqruff_lib_core::parser::node_matcher::NodeMatcher;
use sqruff_lib_core::parser::parsers::MultiStringParser;

use super::ansi::{any_keywords, keywords, optional_sequence};

fn delimited(item: Matchable) -> Matchable {
    Delimited::new(vec![item]).to_matchable()
}

fn with_options() -> Matchable {
    optional_sequence(vec![
        Ref::keyword("WITH").to_matchable(),
        optionally_bracketed(vec![delimited(
            Ref::new("NamedOptionGrammar").to_matchable(),
        )])
        .to_matchable(),
    ])
}

fn statistics_options() -> Matchable {
    optional_sequence(vec![
        Ref::keyword("WITH").to_matchable(),
        delimited(
            one_of(vec![
                Sequence::new(vec![
                    Ref::keyword("SAMPLE").to_matchable(),
                    Ref::new("NumericLiteralSegment").to_matchable(),
                    any_keywords(&["PERCENT", "ROWS"]),
                ])
                .to_matchable(),
                Ref::new("NamedOptionGrammar").to_matchable(),
            ])
            .to_matchable(),
        ),
    ])
}

fn event_session_items() -> Matchable {
    let details = |items: Vec<Matchable>| {
        Bracketed::new(items)
            .config(|this| this.optional())
            .to_matchable()
    };
    let settings = || {
        optional_sequence(vec![
            Ref::keyword("SET").to_matchable(),
            delimited(Ref::new("NamedOptionGrammar").to_matchable()),
        ])
    };

    Delimited::new(vec![
        Sequence::new(vec![
            keywords("ADD EVENT"),
            Ref::new("ObjectReferenceSegment").to_matchable(),
            details(vec![
                settings(),
                optional_sequence(vec![
                    Ref::keyword("ACTION").to_matchable(),
                    Bracketed::new(vec![delimited(
                        Ref::new("ObjectReferenceSegment").to_matchable(),
                    )])
                    .to_matchable(),
                ]),
                optional_sequence(vec![
                    Ref::keyword("WHERE").to_matchable(),
                    Ref::new("ExpressionSegment").to_matchable(),
                ]),
            ]),
        ])
        .to_matchable(),
        Sequence::new(vec![
            keywords("ADD TARGET"),
            Ref::new("ObjectReferenceSegment").to_matchable(),
            details(vec![settings()]),
        ])
        .to_matchable(),
        Sequence::new(vec![
            any_keywords(&["DROP EVENT", "DROP TARGET"]),
            Ref::new("ObjectReferenceSegment").to_matchable(),
        ])
        .to_matchable(),
    ])
    .config(|this| this.optional_delimiter())
    .to_matchable()
}

fn event_session(verb: &'static str) -> Vec<Matchable> {
    vec![
        keywords(verb),
        keywords("EVENT SESSION"),
        Ref::new("ObjectReferenceSegment").to_matchable(),
        Ref::keyword("ON").to_matchable(),
        any_keywords(&["SERVER", "DATABASE"]),
    ]
}

pub(crate) fn add_statements(dialect: &mut Dialect) {
    let naked_identifier = dialect.grammar("NakedIdentifierSegment");
    let unquoted_word = naked_identifier.as_regex().unwrap();
    dialect.add([
        (
            // Not an identifier, so that rules for names of columns and tables leave it alone.
            "OptionNameSegment".into(),
            unquoted_word
                .with_kind(SyntaxKind::PropertyNameIdentifier)
                .to_matchable()
                .into(),
        ),
        (
            "OptionWordValueSegment".into(),
            unquoted_word
                .with_kind(SyntaxKind::Literal)
                .to_matchable()
                .into(),
        ),
        (
            // Only real units: another word starts the next clause or statement.
            "OptionUnitSegment".into(),
            MultiStringParser::new(
                [
                    "KB", "MB", "GB", "TB", "PERCENT", "SECONDS", "MINUTES", "HOURS", "DAYS",
                ]
                .map(String::from)
                .to_vec(),
                SyntaxKind::Keyword,
            )
            .to_matchable()
            .into(),
        ),
        (
            "NamedOptionGrammar".into(),
            Sequence::new(vec![
                one_of(vec![
                    Ref::new("OptionNameSegment").to_matchable(),
                    Ref::new("SingleIdentifierGrammar").to_matchable(),
                ])
                .to_matchable(),
                optional_sequence(vec![
                    Ref::new("EqualsSegment").to_matchable(),
                    one_of(vec![
                        any_keywords(&["ON", "OFF", "TABLE"]),
                        Sequence::new(vec![
                            Ref::new("NumericLiteralSegment").to_matchable(),
                            Ref::new("OptionUnitSegment").optional().to_matchable(),
                        ])
                        .to_matchable(),
                        Ref::new("QuotedLiteralSegmentOptWithN").to_matchable(),
                        Ref::new("HexadecimalLiteralSegment").to_matchable(),
                        Ref::new("ParameterNameSegment").to_matchable(),
                        Ref::new("OptionWordValueSegment").to_matchable(),
                        Ref::new("ObjectReferenceSegment").to_matchable(),
                        Bracketed::new(vec![Ref::new("ExpressionSegment").to_matchable()])
                            .to_matchable(),
                    ])
                    .to_matchable(),
                ]),
            ])
            .to_matchable()
            .into(),
        ),
    ]);

    dialect.add([
        (
            "AlterIndexStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::AlterIndexStatement, |_| {
                Sequence::new(vec![
                    keywords("ALTER INDEX"),
                    one_of(vec![
                        Ref::keyword("ALL").to_matchable(),
                        Ref::new("IndexReferenceSegment").to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::keyword("ON").to_matchable(),
                    Ref::new("TableReferenceSegment").to_matchable(),
                    one_of(vec![
                        Sequence::new(vec![
                            any_keywords(&["REBUILD", "REORGANIZE"]),
                            optional_sequence(vec![
                                Ref::keyword("PARTITION").to_matchable(),
                                Ref::new("EqualsSegment").to_matchable(),
                                one_of(vec![
                                    Ref::keyword("ALL").to_matchable(),
                                    Ref::new("NumericLiteralSegment").to_matchable(),
                                    Ref::new("ParameterNameSegment").to_matchable(),
                                ])
                                .to_matchable(),
                            ]),
                            one_of(vec![
                                Ref::new("RelationalIndexOptionsSegment").to_matchable(),
                                with_options(),
                            ])
                            .config(|this| this.optional())
                            .to_matchable(),
                        ])
                        .to_matchable(),
                        Sequence::new(vec![
                            Ref::keyword("SET").to_matchable(),
                            Bracketed::new(vec![delimited(
                                Ref::new("NamedOptionGrammar").to_matchable(),
                            )])
                            .to_matchable(),
                        ])
                        .to_matchable(),
                        any_keywords(&["DISABLE", "RESUME", "PAUSE", "ABORT"]),
                    ])
                    .to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "CreateStatisticsStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::CreateStatisticsStatement, |_| {
                Sequence::new(vec![
                    keywords("CREATE STATISTICS"),
                    Ref::new("ObjectReferenceSegment").to_matchable(),
                    Ref::keyword("ON").to_matchable(),
                    Ref::new("TableReferenceSegment").to_matchable(),
                    Ref::new("BracketedColumnReferenceListGrammar").to_matchable(),
                    Ref::new("WhereClauseSegment").optional().to_matchable(),
                    statistics_options(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "UpdateStatisticsStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::UpdateStatisticsStatement, |_| {
                Sequence::new(vec![
                    keywords("UPDATE STATISTICS"),
                    Ref::new("TableReferenceSegment").to_matchable(),
                    one_of(vec![
                        Ref::new("SingleIdentifierGrammar").to_matchable(),
                        Ref::new("BracketedColumnReferenceListGrammar").to_matchable(),
                    ])
                    .config(|this| this.optional())
                    .to_matchable(),
                    statistics_options(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "DropStatisticsStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::DropStatisticsStatement, |_| {
                Sequence::new(vec![
                    keywords("DROP STATISTICS"),
                    delimited(Ref::new("ObjectReferenceSegment").to_matchable()),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "CheckpointStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::CheckpointStatement, |_| {
                Sequence::new(vec![
                    Ref::keyword("CHECKPOINT").to_matchable(),
                    Ref::new("NumericLiteralSegment").optional().to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "BackupDeviceGrammar".into(),
            Sequence::new(vec![
                any_keywords(&["DISK", "TAPE", "URL"]),
                Ref::new("EqualsSegment").to_matchable(),
                one_of(vec![
                    Ref::new("QuotedLiteralSegmentOptWithN").to_matchable(),
                    Ref::new("ParameterNameSegment").to_matchable(),
                ])
                .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "BackupStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::BackupStatement, |_| {
                Sequence::new(vec![
                    any_keywords(&["BACKUP DATABASE", "BACKUP LOG"]),
                    one_of(vec![
                        Ref::new("DatabaseReferenceSegment").to_matchable(),
                        Ref::new("ParameterNameSegment").to_matchable(),
                    ])
                    .to_matchable(),
                    Ref::keyword("TO").to_matchable(),
                    delimited(
                        one_of(vec![
                            Ref::new("BackupDeviceGrammar").to_matchable(),
                            Ref::new("ObjectReferenceSegment").to_matchable(),
                        ])
                        .to_matchable(),
                    ),
                    with_options(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "BulkInsertStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::BulkInsertStatement, |_| {
                Sequence::new(vec![
                    keywords("BULK INSERT"),
                    Ref::new("TableReferenceSegment").to_matchable(),
                    Ref::keyword("FROM").to_matchable(),
                    Ref::new("QuotedLiteralSegmentOptWithN").to_matchable(),
                    with_options(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "ToggleTriggerGrammar".into(),
            Sequence::new(vec![
                any_keywords(&["ENABLE TRIGGER", "DISABLE TRIGGER"]),
                one_of(vec![
                    Ref::keyword("ALL").to_matchable(),
                    delimited(Ref::new("TriggerReferenceSegment").to_matchable()),
                ])
                .to_matchable(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "ToggleChangeTrackingGrammar".into(),
            Sequence::new(vec![
                any_keywords(&["ENABLE CHANGE_TRACKING", "DISABLE CHANGE_TRACKING"]),
                with_options(),
            ])
            .to_matchable()
            .into(),
        ),
        (
            "ToggleTriggerStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::ToggleTriggerStatement, |_| {
                Sequence::new(vec![
                    Ref::new("ToggleTriggerGrammar").to_matchable(),
                    Ref::keyword("ON").to_matchable(),
                    one_of(vec![
                        keywords("ALL SERVER"),
                        Ref::keyword("DATABASE").to_matchable(),
                        Ref::new("TableReferenceSegment").to_matchable(),
                    ])
                    .to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "AlterLoginStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::AlterLoginStatement, |_| {
                Sequence::new(vec![
                    keywords("ALTER LOGIN"),
                    Ref::new("ObjectReferenceSegment").to_matchable(),
                    one_of(vec![
                        any_keywords(&["ENABLE", "DISABLE"]),
                        Sequence::new(vec![
                            Ref::keyword("WITH").to_matchable(),
                            delimited(
                                one_of(vec![
                                    keywords("NO CREDENTIAL"),
                                    Sequence::new(vec![
                                        Ref::new("NamedOptionGrammar").to_matchable(),
                                        AnyNumberOf::new(vec![
                                            any_keywords(&["MUST_CHANGE", "HASHED", "UNLOCK"]),
                                            Sequence::new(vec![
                                                Ref::keyword("OLD_PASSWORD").to_matchable(),
                                                Ref::new("EqualsSegment").to_matchable(),
                                                Ref::new("QuotedLiteralSegmentOptWithN")
                                                    .to_matchable(),
                                            ])
                                            .to_matchable(),
                                        ])
                                        .to_matchable(),
                                    ])
                                    .to_matchable(),
                                ])
                                .to_matchable(),
                            ),
                        ])
                        .to_matchable(),
                        Sequence::new(vec![
                            any_keywords(&["ADD CREDENTIAL", "DROP CREDENTIAL"]),
                            Ref::new("ObjectReferenceSegment").to_matchable(),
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
            "DropLoginStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::DropLoginStatement, |_| {
                Sequence::new(vec![
                    keywords("DROP LOGIN"),
                    Ref::new("ObjectReferenceSegment").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "AlterServerRoleStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::AlterServerRoleStatement, |_| {
                Sequence::new(vec![
                    keywords("ALTER SERVER ROLE"),
                    Ref::new("RoleReferenceSegment").to_matchable(),
                    Ref::new("AlterRoleActionGrammar").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "DropServerRoleStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::DropServerRoleStatement, |_| {
                Sequence::new(vec![
                    keywords("DROP SERVER ROLE"),
                    Ref::new("RoleReferenceSegment").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "AlterSchemaStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::AlterSchemaStatement, |_| {
                Sequence::new(vec![
                    keywords("ALTER SCHEMA"),
                    Ref::new("SchemaReferenceSegment").to_matchable(),
                    Ref::keyword("TRANSFER").to_matchable(),
                    optional_sequence(vec![
                        any_keywords(&["OBJECT", "TYPE", "XML SCHEMA COLLECTION"]),
                        Ref::new("CastOperatorSegment").to_matchable(),
                    ]),
                    Ref::new("ObjectReferenceSegment").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "CreateEventSessionStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::CreateEventSessionStatement, |_| {
                let mut items = event_session("CREATE");
                items.extend([event_session_items(), with_options()]);
                Sequence::new(items).to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "AlterEventSessionStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::AlterEventSessionStatement, |_| {
                let mut items = event_session("ALTER");
                items.push(
                    one_of(vec![
                        Sequence::new(vec![
                            Ref::keyword("STATE").to_matchable(),
                            Ref::new("EqualsSegment").to_matchable(),
                            any_keywords(&["START", "STOP"]),
                        ])
                        .to_matchable(),
                        event_session_items(),
                        with_options(),
                    ])
                    .to_matchable(),
                );
                Sequence::new(items).to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "DropEventSessionStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::DropEventSessionStatement, |_| {
                Sequence::new(event_session("DROP")).to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "SynonymReferenceSegment".into(),
            NodeMatcher::new(SyntaxKind::SynonymReference, |dialect| {
                dialect
                    .grammar("ObjectReferenceSegment")
                    .match_grammar(dialect)
                    .unwrap()
            })
            .to_matchable()
            .into(),
        ),
        (
            "CreateSynonymStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::CreateSynonymStatement, |_| {
                Sequence::new(vec![
                    keywords("CREATE SYNONYM"),
                    Ref::new("SynonymReferenceSegment").to_matchable(),
                    Ref::keyword("FOR").to_matchable(),
                    Ref::new("ObjectReferenceSegment").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "DropSynonymStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::DropSynonymStatement, |_| {
                Sequence::new(vec![
                    keywords("DROP SYNONYM"),
                    Ref::new("IfExistsGrammar").optional().to_matchable(),
                    Ref::new("SynonymReferenceSegment").to_matchable(),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "CreateAssemblyStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::CreateAssemblyStatement, |_| {
                Sequence::new(vec![
                    keywords("CREATE ASSEMBLY"),
                    Ref::new("ObjectReferenceSegment").to_matchable(),
                    optional_sequence(vec![
                        Ref::keyword("AUTHORIZATION").to_matchable(),
                        Ref::new("RoleReferenceSegment").to_matchable(),
                    ]),
                    Ref::keyword("FROM").to_matchable(),
                    Delimited::new(vec![
                        Ref::new("LiteralGrammar").to_matchable(),
                        Ref::new("HexadecimalLiteralSegment").to_matchable(),
                        Ref::new("ParameterNameSegment").to_matchable(),
                    ])
                    .to_matchable(),
                    optional_sequence(vec![
                        keywords("WITH PERMISSION_SET"),
                        Ref::new("EqualsSegment").to_matchable(),
                        any_keywords(&["SAFE", "EXTERNAL_ACCESS", "UNSAFE"]),
                    ]),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "DropAssemblyStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::DropAssemblyStatement, |_| {
                Sequence::new(vec![
                    keywords("DROP ASSEMBLY"),
                    Ref::new("IfExistsGrammar").optional().to_matchable(),
                    delimited(Ref::new("ObjectReferenceSegment").to_matchable()),
                    optional_sequence(vec![keywords("WITH NO DEPENDENTS")]),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
        (
            "KillStatementSegment".into(),
            NodeMatcher::new(SyntaxKind::KillStatement, |_| {
                Sequence::new(vec![
                    Ref::keyword("KILL").to_matchable(),
                    one_of(vec![
                        Ref::new("NumericLiteralSegment").to_matchable(),
                        Ref::new("QuotedLiteralSegment").to_matchable(),
                    ])
                    .to_matchable(),
                    optional_sequence(vec![keywords("WITH STATUSONLY")]),
                ])
                .to_matchable()
            })
            .to_matchable()
            .into(),
        ),
    ]);
}
