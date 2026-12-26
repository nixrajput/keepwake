# Works with bash 3.2, which macOS ships, and without the bash-completion package.
_keepwake() {
    local current=${COMP_WORDS[COMP_CWORD]}
    local commands="start status stop tray completions help"
    local words="-h --help"
    if [ "$COMP_CWORD" -eq 1 ]; then
        words="$commands -h --help --version"
    else
        case ${COMP_WORDS[1]} in
        start)
            case ${COMP_WORDS[COMP_CWORD - 1]} in
            --until | --while) words="" ;;
            *) words="-b --background -d --display -l --lid --until --while -h --help" ;;
            esac
            ;;
        completions) [ "$COMP_CWORD" -eq 2 ] && words="bash zsh fish powershell -h --help" ;;
        help) words=$commands ;;
        status | stop | tray) ;;
        *) words="" ;;
        esac
    fi
    # shellcheck disable=SC2207 # The words hold no spaces, and bash 3.2 has no mapfile.
    COMPREPLY=($(compgen -W "$words" -- "$current"))
}
complete -F _keepwake keepwake
