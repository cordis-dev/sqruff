use std::fs;

use assert_cmd::Command;
use serde_json::{Value, json};

mod common;
use common::sqruff_path;

fn lint(sql: &[u8], rules: &str) -> Vec<Value> {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("report.cfg"),
        format!("[sqruff]\ndialect = ansi\nrules = {rules}\n"),
    )
    .unwrap();
    fs::write(temp.path().join("query.sql"), sql).unwrap();

    let assert = Command::new(sqruff_path())
        .current_dir(temp.path())
        .args(["--ignore-local-config", "--config", "report.cfg"])
        .args(["lint", "--format", "json", "query.sql"])
        .assert()
        .code(1);
    let mut results: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    let Value::Array(diagnostics) = results["query.sql"].take() else {
        panic!("expected diagnostics for query.sql");
    };
    diagnostics
}

fn lint_range(sql: &[u8]) -> Value {
    let diagnostics = lint(sql, "ST01");
    assert_eq!(diagnostics.len(), 1);
    diagnostics[0]["range"].clone()
}

#[test]
fn reports_whether_each_issue_can_be_fixed() {
    let diagnostics = lint(b"SELECT foo FROM bar JOIN baz;\n", "AM05,AM08");
    let fixable: Vec<_> = diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic["code"].as_str().unwrap(),
                diagnostic["fixable"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(fixable, [("AM05", true), ("AM08", false)]);
}

#[test]
fn reports_where_an_issue_ends() {
    assert_eq!(
        lint_range("select '😀', case when a then b else null end from t;\n".as_bytes()),
        json!({"start": {"line": 1, "character": 13}, "end": {"line": 1, "character": 45}})
    );
}

#[test]
fn reports_where_a_multi_line_issue_ends() {
    assert_eq!(
        lint_range(b"select case\n  when a then b\n  else null\nend from t;\n"),
        json!({"start": {"line": 1, "character": 8}, "end": {"line": 4, "character": 4}})
    );
}

#[test]
fn keeps_errors_without_a_position_at_line_zero() {
    assert_eq!(
        lint_range(b"select '\xe9' from t;\n"),
        json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}})
    );
}
