use std::fs;

use assert_cmd::Command;
use serde_json::{Value, json};

mod common;
use common::sqruff_path;

fn lint_range(sql: &[u8]) -> Value {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("report.cfg"),
        "[sqruff]\ndialect = ansi\nrules = ST01\n",
    )
    .unwrap();
    fs::write(temp.path().join("query.sql"), sql).unwrap();

    let assert = Command::new(sqruff_path())
        .current_dir(temp.path())
        .args(["--ignore-local-config", "--config", "report.cfg"])
        .args(["lint", "--format", "json", "query.sql"])
        .assert()
        .code(1);
    let results: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    let diagnostics = results["query.sql"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1);
    diagnostics[0]["range"].clone()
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
