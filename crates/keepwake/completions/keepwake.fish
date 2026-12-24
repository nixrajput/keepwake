set -l commands start status stop tray completions help
set -l no_command "not __fish_seen_subcommand_from $commands"

complete -c keepwake -f
complete -c keepwake -s h -l help -d 'Show help'
complete -c keepwake -n $no_command -l version -d 'Show the version'
complete -c keepwake -n $no_command -a start -d 'Keep the computer awake'
complete -c keepwake -n $no_command -a status -d 'Show the running session'
complete -c keepwake -n $no_command -a stop -d 'Stop the running session'
complete -c keepwake -n $no_command -a tray -d 'Open the tray app'
complete -c keepwake -n $no_command -a completions -d 'Print completions for a shell'
complete -c keepwake -n $no_command -a help -d 'Show help'

set -l start '__fish_seen_subcommand_from start'
complete -c keepwake -n $start -s b -l background -d 'Run in the background'
complete -c keepwake -n $start -s d -l display -d 'Keep the display on too'
complete -c keepwake -n $start -s l -l lid -d 'Keep awake with the lid closed'
complete -c keepwake -n $start -x -l until -d 'Keep awake until a time: 18:00, 6pm or 6:30pm'
complete -c keepwake -n $start -x -l while -d 'Keep awake until a process exits: its number or name'

complete -c keepwake -n '__fish_seen_subcommand_from completions' -a 'bash zsh fish powershell'
complete -c keepwake -n '__fish_seen_subcommand_from help' -a "$commands"
