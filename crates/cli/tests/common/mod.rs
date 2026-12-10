use std::path::PathBuf;

fn absolute_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap().join(path)
    }
}

#[allow(dead_code)]
pub(crate) fn manifest_dir() -> PathBuf {
    if let Some(manifest) = std::env::var_os("SQRUFF_TEST_MANIFEST") {
        return absolute_path(PathBuf::from(manifest))
            .parent()
            .unwrap()
            .to_path_buf();
    }

    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub(crate) fn sqruff_path() -> PathBuf {
    std::env::var_os("SQRUFF_BIN")
        .map(PathBuf::from)
        .map(absolute_path)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_sqruff")))
}

/// Replaces `dir` in CLI output with `replacement`, writing the separator after it as
/// `/`, so expected output files read the same on every OS. `dir` must use the native
/// separator, e.g. built with `join("tests").join("lint")`, not `join("tests/lint")`.
#[allow(dead_code)]
pub(crate) fn replace_test_dir(output: &str, dir: &std::path::Path, replacement: &str) -> String {
    let dir = dir.to_string_lossy();
    let separator = std::path::MAIN_SEPARATOR_STR;
    let mut output = output.replace(&format!("{dir}{separator}"), &format!("{replacement}/"));
    if separator == "\\" {
        // JSON output escapes the backslashes of Windows paths.
        let escaped = dir.replace('\\', "\\\\");
        output = output.replace(&format!("{escaped}\\\\"), &format!("{replacement}/"));
    }
    output.replace(&*dir, replacement)
}
