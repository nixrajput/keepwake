use crate::args::Shell;

/// The completion script of one shell, for the user to load.
pub fn script(shell: Shell) -> &'static str {
    match shell {
        Shell::Bash => include_str!("../completions/keepwake.bash"),
        Shell::Zsh => include_str!("../completions/keepwake.zsh"),
        Shell::Fish => include_str!("../completions/keepwake.fish"),
        Shell::PowerShell => include_str!("../completions/keepwake.ps1"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::HELP;

    const SHELLS: [Shell; 4] = [Shell::Bash, Shell::Zsh, Shell::Fish, Shell::PowerShell];

    fn commands() -> Vec<&'static str> {
        let mut names: Vec<_> = HELP
            .lines()
            .filter_map(|line| line.strip_prefix("  keepwake "))
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        names.dedup();
        names
    }

    /// Every option that the parser names, so an option without a help line counts too.
    fn options() -> Vec<&'static str> {
        let parser = include_str!("args.rs").split("mod tests").next().unwrap();
        let mut names: Vec<_> = parser
            .split('"')
            .filter(|text| {
                text.starts_with('-')
                    && text.len() > 1
                    && text.bytes().all(|b| b == b'-' || b.is_ascii_lowercase())
            })
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    fn offers(shell: Shell, word: &str) -> bool {
        let words: Vec<_> = script(shell)
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .collect();
        match (shell, word.strip_prefix("--"), word.strip_prefix('-')) {
            (Shell::Fish, Some(long), _) => words.windows(2).any(|w| w == ["-l", long]),
            (Shell::Fish, None, Some(short)) => words.windows(2).any(|w| w == ["-s", short]),
            _ => words.contains(&word),
        }
    }

    #[test]
    fn every_shell_offers_every_command_and_option() {
        assert_eq!(commands().len(), 5, "{:?}", commands());
        assert!(options().contains(&"--background") && options().contains(&"-h"));
        for shell in SHELLS {
            for word in commands().into_iter().chain(options()) {
                assert!(offers(shell, word), "{shell:?} does not offer '{word}'");
            }
        }
    }

    #[test]
    fn every_shell_offers_every_shell_name() {
        for shell in SHELLS {
            for name in ["bash", "zsh", "fish", "powershell"] {
                assert!(offers(shell, name), "{shell:?} does not offer '{name}'");
            }
        }
    }
}
