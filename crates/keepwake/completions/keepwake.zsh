#compdef keepwake

_keepwake() {
    local -a commands
    commands=(
        'start:keep the computer awake'
        'status:show the running session'
        'stop:stop the running session'
        'tray:open the tray app'
        'completions:print completions for a shell'
        'help:show help'
    )
    if (( CURRENT == 2 )); then
        _describe -t commands 'command' commands
        _arguments '(- *)'{-h,--help}'[show help]' '(- *)--version[show the version]'
        return
    fi
    local command=$words[2]
    shift words
    (( CURRENT-- ))
    case $command in
    start)
        _arguments \
            '(-b --background)'{-b,--background}'[run in the background]' \
            '(-d --display)'{-d,--display}'[keep the display on too]' \
            '(-l --lid)'{-l,--lid}'[keep awake with the lid closed]' \
            '(--while *)--until[keep awake until a time]:time (18\:00, 6pm or 6\:30pm): ' \
            '(--until *)--while[keep awake until a process exits]:process number or name: ' \
            '(- *)'{-h,--help}'[show help]' \
            '(--until --while)*:duration (45s, 30m, 2h, 1d or 1h30m): '
        ;;
    completions)
        _arguments '(- *)'{-h,--help}'[show help]' '1:shell:(bash zsh fish powershell)'
        ;;
    help)
        (( CURRENT == 2 )) && _describe -t commands 'command' commands
        ;;
    status | stop | tray)
        _arguments '(- *)'{-h,--help}'[show help]'
        ;;
    esac
}

# The first case is an autoloaded file in $fpath, the second is `source` or `eval`.
if [[ $funcstack[1] == _keepwake ]]; then
    _keepwake "$@"
else
    compdef _keepwake keepwake
fi
