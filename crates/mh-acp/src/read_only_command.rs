use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::{AcpError, platform};

pub fn read_only_command_hint() -> String {
    concat!(
        "Read-only commands in this checkout: git status [-sb|--porcelain|--ignored] [-- paths]; ",
        "git log -n 5 [--oneline|--graph|--decorate|--stat|--all] [revisions] [-- paths] (up to 200 commits); ",
        "git branch [--show-current|--list|-a|-r|-v]; ",
        "git diff --no-ext-diff --no-textconv [--stat|--name-only|--numstat|--cached] [revisions] [-- paths]; ",
        "pwd, ls [-la1h], grep [-inFEvclw] pattern, rg [-inFS] pattern or rg --files, ",
        "find [roots] [-maxdepth count] [-name pattern] [-type f|d|l], cat [-nb], head [-n count], ",
        "tail [-n count], wc [-clmw], sort [-rnufb], and uniq [-cdui]. Use relative paths. ",
        "Pipes and &&, ||, or ; may connect allowed commands. ",
        "Redirection, background execution, and environment overrides are denied."
    ).into()
}

#[derive(Debug)]
pub(crate) struct ReadOnlyCommand {
    executable: &'static str,
    args: Vec<String>,
    paths: Vec<String>,
    needs_files: bool,
}

impl ReadOnlyCommand {
    pub(crate) fn paths_in(&self, cwd: &Path, root: &Path) -> bool {
        if self.paths.is_empty() {
            return true;
        }
        let (Ok(cwd), Ok(root)) = (dunce::canonicalize(cwd), dunce::canonicalize(root)) else {
            return false;
        };
        self.paths.iter().all(|path| {
            let path = cwd.join(path);
            let Ok(resolved) = mh_core::normalize_for_create(&path) else {
                return false;
            };
            let Ok(relative) = resolved.strip_prefix(&root) else {
                return false;
            };
            relative.components().all(relative_component)
                && (!self.needs_files || mh_core::scoped_file::open_read(&path).is_ok())
        })
    }

    pub(crate) fn resolve(self) -> Result<(PathBuf, Vec<String>), AcpError> {
        let mut args = self.args;
        if self.executable == "git" {
            args.insert(0, "--no-pager".into());
            if args
                .get(1)
                .is_some_and(|arg| matches!(arg.as_str(), "diff" | "log"))
            {
                args.splice(2..2, ["--no-ext-diff".into(), "--no-textconv".into()]);
            }
            if args.get(1).is_some_and(|arg| arg == "log") {
                args.insert(2, "--max-count=200".into());
            }
        }
        #[cfg(windows)]
        if self.executable != "git"
            && self.executable != "rg"
            && let Some(git) = platform::probe_executable("git")
            && let Some(binary) = git
                .ancestors()
                .skip(2)
                .take(2)
                .map(|path| {
                    path.join("usr")
                        .join("bin")
                        .join(format!("{}.exe", self.executable))
                })
                .find(|path| path.is_file())
        {
            return Ok((binary, args));
        }
        #[cfg(windows)]
        if self.executable == "find" {
            // Windows provides a different FIND.EXE. The Unix-style utility
            // comes from Git for Windows when available.
            return Err(AcpError::CommandNotFound("find (Git for Windows)".into()));
        }
        platform::resolve_command(self.executable, &args)
    }
}

fn relative_component(part: Component<'_>) -> bool {
    match part {
        Component::CurDir => true,
        Component::Normal(name) => {
            let name = name.to_string_lossy();
            !name.ends_with(['.', ' '])
                && !name.eq_ignore_ascii_case(".git")
                && !name.eq_ignore_ascii_case(".meta-harness")
        }
        _ => false,
    }
}

fn relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('-')
        && path.len() <= 1024
        && !path.contains(['\\', ':'])
        && Path::new(path).components().all(relative_component)
}

fn ref_name(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with(['-', '~', '.'])
        && value.len() <= 200
        && !value.split('/').any(|part| {
            part == ".."
                || part.eq_ignore_ascii_case(".git")
                || part.eq_ignore_ascii_case(".meta-harness")
        })
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/_.-^~".contains(&c))
}

fn bounded_number(value: &str, max: u16) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u16>().is_ok_and(|number| number <= max)
}

fn git_paths(args: &[String]) -> Option<&[String]> {
    let (subcommand, rest) = args.split_first()?;
    let separator = rest
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(rest.len());
    let (options, paths) = rest.split_at(separator);
    let paths = paths.get(1..).unwrap_or_default();
    match subcommand.as_str() {
        "status" => options
            .iter()
            .all(|arg| {
                matches!(
                    arg.as_str(),
                    "-s" | "-b"
                        | "-sb"
                        | "-bs"
                        | "-u"
                        | "-uno"
                        | "-unormal"
                        | "-uall"
                        | "--short"
                        | "--branch"
                        | "--show-stash"
                        | "--porcelain"
                        | "--porcelain=v1"
                        | "--porcelain=v2"
                        | "--ignored"
                        | "--ignored=matching"
                        | "--ignored=traditional"
                        | "--ignore-submodules"
                        | "--untracked-files=no"
                        | "--untracked-files=normal"
                        | "--untracked-files=all"
                )
            })
            .then_some(paths),
        "log" => {
            let mut args = options.iter();
            while let Some(arg) = args.next() {
                let valid = match arg.as_str() {
                    "-n" | "--max-count" => {
                        args.next().is_some_and(|next| bounded_number(next, 200))
                    }
                    "--oneline"
                    | "--decorate"
                    | "--no-decorate"
                    | "--graph"
                    | "--all"
                    | "--stat"
                    | "--name-only"
                    | "--name-status"
                    | "--reverse"
                    | "--first-parent"
                    | "--no-merges"
                    | "--merges"
                    | "--follow"
                    | "--no-show-signature"
                    | "--no-color"
                    | "--pretty=short"
                    | "--pretty=medium"
                    | "--pretty=oneline" => true,
                    _ => {
                        arg.strip_prefix("--max-count=")
                            .or_else(|| arg.strip_prefix('-'))
                            .is_some_and(|value| bounded_number(value, 200))
                            || ref_name(arg)
                    }
                };
                if !valid {
                    return None;
                }
            }
            Some(paths)
        }
        "branch" => {
            let list = options.iter().any(|arg| arg == "--list");
            (paths.is_empty()
                && options.iter().all(|arg| {
                    matches!(
                        arg.as_str(),
                        "--list"
                            | "--show-current"
                            | "--all"
                            | "-a"
                            | "-r"
                            | "--remotes"
                            | "-v"
                            | "-vv"
                            | "--verbose"
                            | "--no-color"
                    ) || (list && ref_name(arg))
                }))
            .then_some(paths)
        }
        "diff" => options
            .iter()
            .all(|arg| {
                matches!(
                    arg.as_str(),
                    "--stat"
                        | "--shortstat"
                        | "--numstat"
                        | "--name-only"
                        | "--name-status"
                        | "--check"
                        | "--no-color"
                        | "--cached"
                        | "--staged"
                        | "--ignore-space-change"
                        | "--ignore-all-space"
                        | "--minimal"
                        | "--no-ext-diff"
                        | "--no-textconv"
                        | "--no-renames"
                        | "--ignore-submodules"
                ) || arg
                    .strip_prefix("--unified=")
                    .is_some_and(|value| bounded_number(value, 100))
                    || ref_name(arg)
            })
            .then_some(paths),
        _ => None,
    }
}

fn command_paths<'a>(args: &'a [String], short: &str, long: &[&str]) -> Option<&'a [String]> {
    for (index, arg) in args.iter().enumerate() {
        if arg == "--" {
            return Some(&args[index + 1..]);
        }
        if !arg.starts_with('-') {
            return Some(&args[index..]);
        }
        if !long.contains(&arg.as_str())
            && !arg.strip_prefix('-').is_some_and(|letters| {
                !letters.is_empty() && letters.chars().all(|flag| short.contains(flag))
            })
        {
            return None;
        }
    }
    Some(&[])
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum RunIf {
    Always,
    Success,
    Failure,
}

#[derive(Debug)]
pub(crate) struct ReadOnlyPlan(pub(crate) Vec<(RunIf, Vec<ReadOnlyCommand>)>);

impl ReadOnlyPlan {
    pub(crate) fn paths_in(&self, cwd: &Path, root: &Path) -> bool {
        self.0
            .iter()
            .flat_map(|(_, pipeline)| pipeline)
            .all(|command| command.paths_in(cwd, root))
    }
}

enum Token {
    Word(String),
    Pipe,
    Next(RunIf),
}

fn take_word(tokens: &mut Vec<Token>, word: &mut Option<String>) {
    if let Some(word) = word.take() {
        tokens.push(Token::Word(word));
    }
}

// Parse operators before argv normalization so a quoted pipe stays data.
fn lex(command: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_control() {
            return None;
        }
        match quote {
            Some(end) if ch == end => quote = None,
            Some('"') if matches!(ch, '\\' | '$' | '`') => return None,
            Some(_) => word.get_or_insert_with(String::new).push(ch),
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    word.get_or_insert_with(String::new);
                }
                ' ' => take_word(&mut tokens, &mut word),
                '|' | '&' | ';' => {
                    take_word(&mut tokens, &mut word);
                    tokens.push(match ch {
                        '|' if chars.next_if_eq(&'|').is_some() => Token::Next(RunIf::Failure),
                        '|' => Token::Pipe,
                        '&' if chars.next_if_eq(&'&').is_some() => Token::Next(RunIf::Success),
                        ';' => Token::Next(RunIf::Always),
                        _ => return None,
                    });
                }
                '<' | '>' | '$' | '`' | '\\' | '(' | ')' | '{' | '}' | '*' | '?' | '[' | ']'
                | '!' | '#' => return None,
                _ => word.get_or_insert_with(String::new).push(ch),
            },
        }
    }
    if quote.is_some() {
        return None;
    }
    take_word(&mut tokens, &mut word);
    Some(tokens)
}

fn line_limit_paths(args: &[String]) -> Option<&[String]> {
    match args {
        [first, count, rest @ ..] if matches!(first.as_str(), "-n" | "--lines") => {
            bounded_number(count, 1000).then(|| rest.strip_prefix(&["--".into()]).unwrap_or(rest))
        }
        [first, rest @ ..] if first.starts_with('-') && first != "--" => first
            .strip_prefix("--lines=")
            .or_else(|| first.strip_prefix('-'))
            .filter(|value| bounded_number(value, 1000))
            .map(|_| rest.strip_prefix(&["--".into()]).unwrap_or(rest)),
        _ => Some(args.strip_prefix(&["--".into()]).unwrap_or(args)),
    }
}

fn find(args: &[String]) -> Option<ReadOnlyCommand> {
    let count = args.iter().take_while(|arg| !arg.starts_with('-')).count();
    let (roots, rest) = args.split_at(count);
    let paths = if roots.is_empty() {
        vec![".".to_owned()]
    } else {
        roots.to_vec()
    };
    if !paths.iter().all(|root| relative_path(root)) {
        return None;
    }
    let (options, tests) = match rest {
        [flag, depth, tests @ ..] if flag == "-maxdepth" && bounded_number(depth, 32) => {
            (&rest[..2], tests)
        }
        _ => (&[][..], rest),
    };
    let tests = tests.strip_suffix(&["-print".to_owned()]).unwrap_or(tests);
    let mut operands = tests.iter();
    while let Some(test) = operands.next() {
        match test.as_str() {
            "-empty" => {}
            "-name" | "-iname" | "-path" | "-ipath"
                if operands
                    .next()
                    .is_some_and(|pattern| !pattern.starts_with('-')) => {}
            "-type"
                if operands
                    .next()
                    .is_some_and(|kind| matches!(kind.as_str(), "f" | "d" | "l")) => {}
            _ => return None,
        }
    }

    // Always use physical traversal and omit Git and Meta-Harness metadata.
    let mut safe = vec!["-P".to_owned()];
    safe.extend(paths.iter().chain(options).cloned());
    safe.extend(
        [
            "(",
            "-iname",
            ".git",
            "-o",
            "-iname",
            ".meta-harness",
            ")",
            "-prune",
            "-o",
        ]
        .map(str::to_owned),
    );
    if !tests.is_empty() {
        safe.push("(".into());
        safe.extend_from_slice(tests);
        safe.push(")".into());
    }
    safe.push("-print".into());
    Some(ReadOnlyCommand {
        executable: "find",
        args: safe,
        paths,
        needs_files: false,
    })
}

fn ripgrep(args: &[String], piped: bool) -> Option<ReadOnlyCommand> {
    let operands = command_paths(
        args,
        "nNisSFwxcvloH",
        &[
            "--no-config",
            "--files",
            "--line-number",
            "--ignore-case",
            "--fixed-strings",
            "--smart-case",
            "--case-sensitive",
            "--count",
            "--files-with-matches",
            "--only-matching",
            "--no-heading",
            "--with-filename",
            "--color=never",
        ],
    )?;
    let listing = args[..args.len() - operands.len()]
        .iter()
        .any(|arg| arg == "--files");
    let paths = if listing {
        operands
    } else {
        operands.split_first()?.1
    };
    if !paths.iter().all(|path| relative_path(path)) {
        return None;
    }
    let mut safe = vec!["--no-config".to_owned()];
    safe.extend_from_slice(args);
    let mut paths = paths.to_vec();
    if paths.is_empty() && (listing || !piped) {
        safe.push(".".into());
        paths.push(".".into());
    }
    Some(ReadOnlyCommand {
        executable: "rg",
        args: safe,
        paths,
        needs_files: false,
    })
}

fn invocation(tokens: Vec<String>, piped: bool) -> Option<ReadOnlyCommand> {
    if tokens.len() > 100
        || tokens
            .iter()
            .any(|token| token.len() > 4096 || token.chars().any(char::is_control))
    {
        return None;
    }
    let (program, args) = tokens.split_first()?;
    match program.as_str() {
        "find" => return find(args),
        "rg" => return ripgrep(args, piped),
        _ => {}
    }
    let (executable, paths, needs_files) = match program.as_str() {
        "git" => ("git", git_paths(args)?, false),
        "pwd"
            if args.is_empty()
                || matches!(args, [flag] if matches!(flag.as_str(), "-L" | "-P")) =>
        {
            ("pwd", &[][..], false)
        }
        "ls" => (
            "ls",
            command_paths(
                args,
                "aAlh1dFtr",
                &[
                    "--all",
                    "--almost-all",
                    "--human-readable",
                    "--reverse",
                    "--directory",
                ],
            )?,
            false,
        ),
        "grep" => {
            let (_, files) = command_paths(
                args,
                "inFEvclwxHho",
                &[
                    "--color=never",
                    "--line-number",
                    "--ignore-case",
                    "--fixed-strings",
                    "--extended-regexp",
                    "--count",
                    "--files-with-matches",
                    "--with-filename",
                ],
            )?
            .split_first()?;
            ("grep", files, true)
        }
        "cat" => ("cat", command_paths(args, "nb", &[])?, true),
        "head" => ("head", line_limit_paths(args)?, true),
        "tail" => ("tail", line_limit_paths(args)?, true),
        "wc" => ("wc", command_paths(args, "clmw", &[])?, true),
        "sort" => ("sort", command_paths(args, "rnufb", &[])?, true),
        "uniq" => {
            let files = command_paths(args, "cdui", &[])?;
            // A second operand would be an output file.
            if files.len() > 1 {
                return None;
            }
            ("uniq", files, true)
        }
        _ => return None,
    };
    if (needs_files && paths.is_empty() && !piped) || !paths.iter().all(|path| relative_path(path))
    {
        return None;
    }
    Some(ReadOnlyCommand {
        executable,
        args: args.to_vec(),
        paths: paths.to_vec(),
        needs_files,
    })
}

pub(crate) fn plan(command: &str, args: &[String]) -> Option<ReadOnlyPlan> {
    let tokens = if args.is_empty() {
        lex(command)?
    } else {
        std::iter::once(command.to_owned())
            .chain(args.iter().cloned())
            .map(Token::Word)
            .collect()
    };
    let mut pipelines = Vec::new();
    let mut pipeline = Vec::new();
    let mut argv = Vec::new();
    let mut run_if = RunIf::Always;
    let mut stages = 0;
    for token in tokens
        .into_iter()
        .chain(std::iter::once(Token::Next(RunIf::Always)))
    {
        if let Token::Word(word) = token {
            argv.push(word);
        } else {
            stages += 1;
            if stages > 8 {
                return None;
            }
            pipeline.push(invocation(std::mem::take(&mut argv), !pipeline.is_empty())?);
            if let Token::Next(next) = token {
                pipelines.push((run_if, std::mem::take(&mut pipeline)));
                run_if = next;
            }
        }
    }
    Some(ReadOnlyPlan(pipelines))
}

fn safe_for_harness(command: &ReadOnlyCommand) -> bool {
    if command.executable == "find" {
        // The Windows shell's FIND.EXE is a text search utility. The broker
        // explicitly selects Unix find from Git for Windows.
        return cfg!(unix);
    }
    if command.executable != "git" {
        return true;
    }
    let options = || command.args.iter().take_while(|arg| *arg != "--");
    match command.args.first().map(String::as_str) {
        Some("diff") => ["--no-ext-diff", "--no-textconv"]
            .iter()
            .all(|flag| options().any(|arg| arg == flag)),
        Some("log") => options().any(|arg| {
            matches!(arg.as_str(), "-n" | "--max-count")
                || arg
                    .strip_prefix("--max-count=")
                    .or_else(|| arg.strip_prefix('-'))
                    .is_some_and(|value| bounded_number(value, 200))
        }),
        _ => true,
    }
}

/// Trust the structured invocation, never an explanatory tool title.
pub(crate) fn permission_request(input: &Value) -> Option<(ReadOnlyPlan, Option<&str>)> {
    let fields = input.as_object()?;
    if fields.keys().any(|key| {
        !matches!(
            key.as_str(),
            "command"
                | "args"
                | "cwd"
                | "workdir"
                | "dir_path"
                | "workingDirectory"
                | "description"
                | "is_background"
        )
    }) || fields
        .get("is_background")
        .is_some_and(|value| value.as_bool() != Some(false))
    {
        return None;
    }
    let command = fields.get("command")?.as_str()?;
    let args = match fields.get("args") {
        Some(args) => serde_json::from_value::<Vec<String>>(args.clone()).ok()?,
        None => Vec::new(),
    };
    // These are executed by the harness. Guard characters that can expand
    // differently across host shells. Operators are still parsed by plan().
    let shell_meta = [
        '<', '>', '$', '`', '\\', '(', ')', '{', '}', '!', '#', '%', '^',
    ];
    // Shells disagree on whether Unicode whitespace separates arguments.
    if command.contains(shell_meta)
        || command.chars().any(|ch| ch != ' ' && ch.is_whitespace())
        || args.iter().any(|arg| {
            arg.contains(shell_meta)
                || arg.chars().any(char::is_whitespace)
                || arg.contains(['\'', '"', '|', '&', ';', '*', '?', '[', ']'])
        })
    {
        return None;
    }
    if cfg!(windows) && command.contains([';', '\'']) {
        return None;
    }
    if lex(command)?
        .iter()
        .any(|token| matches!(token, Token::Word(word) if word.starts_with('~')))
        || args.iter().any(|arg| arg.starts_with('~'))
    {
        return None;
    }
    let plan = plan(command, &args)?;
    if !plan
        .0
        .iter()
        .flat_map(|(_, commands)| commands)
        .all(safe_for_harness)
    {
        return None;
    }
    let mut directories = ["cwd", "workdir", "dir_path", "workingDirectory"]
        .into_iter()
        .filter_map(|key| fields.get(key));
    let cwd = match directories.next() {
        Some(value) => Some(value.as_str()?),
        None => None,
    };
    if directories.next().is_some() {
        return None;
    }
    Some((plan, cwd))
}

pub(crate) fn environment() -> impl Iterator<Item = (String, String)> {
    [
        ("GREP_OPTIONS", ""),
        ("RIPGREP_CONFIG_PATH", ""),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_PAGER", "cat"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_LITERAL_PATHSPECS", "1"),
        ("GIT_CONFIG_COUNT", "3"),
        ("GIT_CONFIG_KEY_0", "core.fsmonitor"),
        ("GIT_CONFIG_VALUE_0", "false"),
        ("GIT_CONFIG_KEY_1", "core.hooksPath"),
        ("GIT_CONFIG_VALUE_1", "/dev/null"),
        ("GIT_CONFIG_KEY_2", "log.showSignature"),
        ("GIT_CONFIG_VALUE_2", "false"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_read_only_options_shell_boundaries_and_path_operands() {
        for command in [
            "git status -sb -- docs/readme.md",
            "git log --graph --decorate -n 20 HEAD~3..HEAD",
            "git branch --list main",
            "git diff --stat HEAD~1 -- src/main.rs",
            "ls -lah ./docs",
            "grep -Ein 'draft|review' docs/notes.md",
            "rg -n status src | head -n 10",
            "rg --files",
            "find . -maxdepth 2 -name '*.md' -type f | sort",
            "git status --short && git log -n 5 --oneline",
            "ls -1 docs | grep -i readme | head -n 5",
            "cat README.md | sort | uniq -c",
            "grep -n needle note.md || tail -n 20 note.md; pwd",
        ] {
            assert!(plan(command, &[]).is_some(), "{command}");
        }
        for command in [
            "git add .",
            "git branch new-branch",
            "git log --show-signature",
            "git log --max-count=201",
            "git diff --output=changes.txt",
            "git -C /elsewhere status",
            "git status -- ../private.txt",
            "ls -RL .",
            "ls .git",
            "ls /",
            "grep -f patterns foo",
            "grep needle -",
            "grep needle ../notes",
            "grep needle note -f patterns",
            "ls . -R",
            "git\nstatus",
            "git status && git add .",
            "git status | tee result",
            "rg --pre formatter needle .",
            "rg --follow needle .",
            "rg --files ../secrets",
            "find ../elsewhere -type f",
            "find . -delete",
            "find . -exec git add .",
            "find . -fprint output",
            "find -L .",
            "cat note | uniq -c input output",
            "sort --output=result input",
            "ls > output",
            "ls &",
            "ls |",
            "grep $(pwd) file",
        ] {
            assert!(plan(command, &[]).is_none(), "{command}");
        }
        assert!(
            permission_request(&json!({"command":"git status | grep branch", "cwd":"."})).is_some()
        );
        assert!(
            permission_request(&json!({"command":"git status","env":{"GIT_DIR":"elsewhere"}}))
                .is_none()
        );
        assert!(
            permission_request(&json!({"command":"git status","cwd":".","dir_path":"elsewhere"}))
                .is_none()
        );
        assert!(permission_request(&json!({"command":"git diff --stat"})).is_none());
        assert!(
            permission_request(&json!({"command":"git diff --no-ext-diff --no-textconv --stat"}))
                .is_some()
        );
        assert!(permission_request(&json!({"command":"grep %USERNAME% file"})).is_none());
        assert!(permission_request(&json!({"command":"rg \"read.*\" docs"})).is_some());
        assert!(permission_request(&json!({"command":"rg read.* docs"})).is_none());
        assert!(permission_request(&json!({"command":"ls .\u{2028}-L"})).is_none());
        #[cfg(unix)]
        assert!(permission_request(&json!({"command":"find . -name '*.md' | sort"})).is_some());
    }
}
