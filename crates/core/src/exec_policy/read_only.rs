//! Application-level Git Bash policy for Windows hosts without a process sandbox.
//! Called on every stage of a literal command sequence, before launching the shell.

pub(super) fn allows(command: &[String]) -> bool {
    let Some((program, args)) = command.split_first() else {
        return false;
    };
    match program.as_str() {
        "pwd" | "cd" | "ls" | "cat" | "head" | "tail" | "wc" | "nl" | "stat" | "readlink"
        | "realpath" | "basename" | "dirname" | "grep" | "egrep" | "fgrep" | "cut" | "tr"
        | "echo" | "which" | "whoami" | "uname" => true,
        "rg" => !args
            .iter()
            .any(|arg| matches!(arg.split('=').next(), Some("--pre" | "--hostname-bin"))),
        "sed" => matches!(args, [flag, range, paths @ ..]
            if flag == "-n"
                && range.ends_with('p')
                && range.chars().all(|c| c.is_ascii_digit() || matches!(c, ',' | ';' | '$' | 'p' | ' '))
                && paths.iter().all(|path| !path.starts_with('-'))),
        "find" => args.iter().all(|arg| {
            !arg.starts_with('-')
                || matches!(
                    arg.as_str(),
                    "-name"
                        | "-iname"
                        | "-path"
                        | "-ipath"
                        | "-type"
                        | "-maxdepth"
                        | "-mindepth"
                        | "-print"
                        | "-print0"
                        | "-prune"
                        | "-not"
                        | "-o"
                        | "-a"
                )
        }),
        "git" => {
            let mut args = args;
            while let Some((flag, rest)) = args.split_first() {
                match flag.as_str() {
                    "--no-pager" | "--no-optional-locks" => args = rest,
                    "-C" if !rest.is_empty() => args = &rest[1..],
                    _ => break,
                }
            }
            let Some((subcommand, options)) = args.split_first() else {
                return false;
            };
            matches!(
                subcommand.as_str(),
                "status" | "diff" | "log" | "show" | "grep" | "ls-files" | "rev-parse" | "blame"
            ) && options.iter().all(|arg| {
                !arg.starts_with('-')
                    || matches!(
                        arg.as_str(),
                        "--" | "-s"
                            | "-b"
                            | "-sb"
                            | "--short"
                            | "--branch"
                            | "--porcelain"
                            | "--oneline"
                            | "--decorate"
                            | "--graph"
                            | "--all"
                            | "--stat"
                            | "--name-only"
                            | "--name-status"
                            | "--cached"
                            | "--staged"
                            | "--no-color"
                            | "--no-ext-diff"
                            | "--no-textconv"
                            | "--check"
                            | "--show-toplevel"
                            | "--abbrev-ref"
                            | "-p"
                            | "-n"
                            | "-i"
                            | "-F"
                            | "-E"
                            | "-L"
                    )
                    || arg
                        .strip_prefix('-')
                        .is_some_and(|n| n.parse::<u32>().is_ok())
                    || arg
                        .strip_prefix("--max-count=")
                        .is_some_and(|n| n.parse::<u32>().is_ok())
            })
        }
        _ => false,
    }
}

#[cfg(test)]
#[path = "../../test/exec_policy/read_only_tests.rs"]
mod tests;
