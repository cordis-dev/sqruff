use crate::commands::FixArgs;
use crate::commands::Format;
use crate::linter;
use sqruff_lib::core::config::FluffConfig;
use sqruff_lib::core::linter::encoding::Encoding;
use std::collections::HashSet;
use std::io::{self, Write};
use std::path::Path;

pub(crate) fn run_fix(
    args: FixArgs,
    config: FluffConfig,
    ignorer: impl Fn(&Path) -> bool + Send + Sync,
    collect_parse_errors: bool,
) -> i32 {
    let FixArgs {
        paths,
        format,
        quiet,
        verbose: _,
        disregard_sqruffignores,
    } = args;
    let fix_even_unparsable = config
        .get("fix_even_unparsable", "core")
        .as_bool()
        .unwrap_or(false);
    let large_file_skip_fail = config
        .get("large_file_skip_fail", "core")
        .as_bool()
        .unwrap_or(false);
    let mut linter = match linter(config, format, collect_parse_errors, quiet, true) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    let result = match linter.lint_paths_with_ignore_files(
        paths,
        true,
        &ignorer,
        !disregard_sqruffignores,
    ) {
        Ok(result) => result,
        Err(e) => {
            eprintln!("{}", e.value);
            return 1;
        }
    };

    let skipped_files_should_fail = large_file_skip_fail && result.files_skipped() > 0;
    if !result.has_violations() && !result.has_fixable_violations() {
        match format {
            Format::Human if !quiet => {
                println!("{} files processed, nothing to fix.", result.len())
            }
            Format::Json | Format::Sarif | Format::GithubAnnotationNative | Format::Gitlab => {
                linter.formatter().unwrap().completion_message(result.len());
            }
            _ => {}
        }
        skipped_files_should_fail as i32
    } else {
        let any_unfixable_errors = result.has_unfixable_violations();
        let files = result.len();
        let mut seen = HashSet::new();
        let mut any_not_fixed = false;

        for file in result {
            if !file.has_fixes() || (file.has_parse_or_templating_errors() && !fix_even_unparsable)
            {
                continue;
            }
            let path = file.path();
            // The same file can be selected more than once, e.g. `fix . a.sql`.
            if !seen.insert(std::fs::canonicalize(path).unwrap_or_else(|_| path.into())) {
                continue;
            }
            let original = match std::fs::read(path) {
                Ok(original) => original,
                Err(error) => {
                    eprintln!("Cannot read {path}, so it was not fixed: {error}");
                    any_not_fixed = true;
                    continue;
                }
            };
            let encoding = Encoding::detect(&original);
            let fixed = encoding
                .decode(&original)
                .and_then(|original| file.fix_original(&original))
                .map(|fixed| encoding.encode(fixed));
            let Some(fixed) = fixed else {
                eprintln!("{path} changed after it was linted, so it was not fixed.");
                any_not_fixed = true;
                continue;
            };
            std::fs::write(path, fixed).unwrap();
        }

        linter.formatter_mut().unwrap().completion_message(files);

        (any_unfixable_errors || skipped_files_should_fail || any_not_fixed) as i32
    }
}

pub(crate) fn run_fix_stdin(
    config: FluffConfig,
    format: Format,
    quiet: bool,
    stdin_filename: Option<&Path>,
    ignorer: &(dyn Fn(&Path) -> bool + Send + Sync),
    disregard_ignores: bool,
    collect_parse_errors: bool,
) -> i32 {
    let read_in = match crate::stdin::read_std_in() {
        Ok(read_in) => read_in,
        Err(error) => {
            eprintln!("Error reading from stdin: {error}");
            return 1;
        }
    };
    let fix_even_unparsable = config
        .get("fix_even_unparsable", "core")
        .as_bool()
        .unwrap_or(false);

    let linter = match linter(config, format, collect_parse_errors, quiet, true) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    if crate::stdin::stdin_filename_is_ignored(
        stdin_filename,
        !disregard_ignores,
        linter.config().ignore_local_config(),
        ignorer,
    ) {
        let mut stdout = io::stdout().lock();
        stdout.write_all(read_in.as_bytes()).unwrap();
        stdout.flush().unwrap();
        return 0;
    }
    let result = match linter.lint_string(&read_in, None, true) {
        Ok(result) => result,
        Err(e) => {
            eprintln!("{}", e.value);
            return 1;
        }
    };

    let has_unfixable_errors = result.has_unfixable_violations();

    let has_fixes = result.has_fixable_violations()
        && result.has_fixes()
        && (fix_even_unparsable || !result.has_parse_or_templating_errors());
    let output = if has_fixes {
        match result.fix_original(&read_in) {
            Some(fixed) => fixed,
            // The templater changed the source text.
            None => result.fix_string(),
        }
    } else {
        read_in
    };
    let mut stdout = io::stdout().lock();
    stdout.write_all(output.as_bytes()).unwrap();
    stdout.flush().unwrap();

    // if all fixable violations are fixable, return 0 else return 1
    has_unfixable_errors as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::Path;
    use std::thread::sleep;
    use std::time::Duration;

    fn ignore_none(_: &Path) -> bool {
        false
    }

    #[test]
    fn run_fix_does_not_update_mtime_when_no_changes() {
        let mut tmp = tempfile::Builder::new().suffix(".sql").tempfile().unwrap();
        writeln!(tmp, "SELECT 1 FROM").unwrap();
        tmp.flush().unwrap();
        let tmp = tmp.into_temp_path();
        let path = tmp.to_path_buf();

        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        sleep(Duration::from_secs(1));

        let args = FixArgs {
            paths: vec![path.clone()],
            format: Format::Human,
            quiet: false,
            verbose: 0,
            disregard_sqruffignores: false,
        };
        let config = FluffConfig::default();
        assert_eq!(run_fix(args, config, ignore_none, true), 1);

        let after = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn run_fix_applies_warning_only_fixes() {
        let (code, fixed) = fix_bytes(b"     SELECT 1", "rules = LT02\nwarnings = LT02");

        assert_eq!(code, 0);
        assert_eq!(fixed, b"SELECT 1");
    }

    #[test]
    fn run_fix_applies_warning_and_error_fixes() {
        let (code, fixed) = fix_bytes(
            b"     SELECT a from foo",
            "rules = LT02,CP01\nwarnings = LT02",
        );

        assert_eq!(code, 0);
        assert_eq!(fixed, b"SELECT a FROM foo");
    }

    fn fix_bytes(input: &[u8], settings: &str) -> (i32, Vec<u8>) {
        let mut tmp = tempfile::Builder::new().suffix(".sql").tempfile().unwrap();
        tmp.write_all(input).unwrap();
        tmp.flush().unwrap();

        let args = FixArgs {
            paths: vec![tmp.path().to_path_buf()],
            format: Format::None,
            quiet: false,
            verbose: 0,
            disregard_sqruffignores: false,
        };
        let config =
            FluffConfig::from_source(&format!("[sqruff]\ndialect = ansi\n{settings}\n"), None);

        let code = run_fix(args, config, ignore_none, true);
        (code, std::fs::read(tmp.path()).unwrap())
    }

    #[test]
    fn run_fix_keeps_bom_and_crlf() {
        let (code, fixed) = fix_bytes(
            b"\xEF\xBB\xBFselect a,b from t;\r\nselect\r\n  c from u;\r\n",
            "rules = LT01",
        );

        assert_eq!(code, 0);
        assert_eq!(
            fixed,
            b"\xEF\xBB\xBFselect a, b from t;\r\nselect\r\n  c from u;\r\n"
        );
    }

    #[test]
    fn run_fix_writes_inserted_newlines_as_crlf_in_crlf_files() {
        let (_, fixed) = fix_bytes(
            b"select a from t union select b from u;\r\n",
            "rules = LT11",
        );

        assert_eq!(fixed, b"select a from t\r\nunion\r\nselect b from u;\r\n");
    }

    #[test]
    fn run_fix_inserts_lone_cr_in_lone_cr_files() {
        let (code, fixed) = fix_bytes(
            b"with a as (\r  select 1\r)\rselect * from a\r",
            "rules = LT08",
        );

        assert_eq!(code, 0);
        assert_eq!(fixed, b"with a as (\r  select 1\r)\r\rselect * from a\r");
    }

    #[test]
    fn run_fix_keeps_mixed_line_endings_when_no_newline_is_inserted() {
        let (code, fixed) = fix_bytes(
            b"select a,b from t;\r\nselect c,d from t;\n",
            "rules = LT01",
        );

        assert_eq!(code, 0);
        assert_eq!(fixed, b"select a, b from t;\r\nselect c, d from t;\n");
    }

    #[test]
    fn run_fix_does_not_add_crlf_to_moved_literal_in_mixed_files() {
        let (_, fixed) = fix_bytes(
            b"select\n  f(a) as z,\n  'a\nb' as c,\n  d\r\nfrom t\n",
            "rules = ST06,LT02",
        );

        let fixed = String::from_utf8(fixed).unwrap();
        assert!(fixed.contains("'a\nb' as c"), "{fixed:?}");
        assert!(!fixed.contains('\r'), "{fixed:?}");
    }

    #[test]
    fn run_fix_fixes_file_selected_twice_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sql");
        std::fs::write(&path, "select a,b,c   from t;\n").unwrap();

        let args = FixArgs {
            paths: vec![dir.path().to_path_buf(), path.clone()],
            format: Format::None,
            quiet: false,
            verbose: 0,
            disregard_sqruffignores: false,
        };
        let config = FluffConfig::from_source("[sqruff]\ndialect = ansi\nrules = LT01\n", None);

        assert_eq!(run_fix(args, config, ignore_none, true), 0);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "select a, b, c from t;\n"
        );
    }

    #[test]
    fn run_fix_keeps_utf16_encoding() {
        for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
            let input = encoding.encode("\u{feff}select 'é' ,a from t;\r\n");
            let (code, fixed) = fix_bytes(&input, "rules = LT01");

            assert_eq!(code, 0);
            assert_eq!(fixed, encoding.encode("\u{feff}select 'é', a from t;\r\n"));
        }
    }

    #[test]
    fn run_fix_leaves_file_that_is_not_utf16() {
        let input = b"\xFF\xFEa\0,\0b\0\x3D\xD8";
        let (code, fixed) = fix_bytes(input, "rules = LT01");

        assert_eq!(code, 1);
        assert_eq!(fixed, input);
    }

    #[test]
    fn run_fix_leaves_file_that_is_not_utf8() {
        let input = b"select 'caf\xE9' ,a from t;\n";
        let (code, fixed) = fix_bytes(input, "rules = LT01");

        assert_eq!(code, 1);
        assert_eq!(fixed, input);
    }
}
