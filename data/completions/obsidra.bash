_obsidra() {
    local cur=${COMP_WORDS[COMP_CWORD]}
    if [[ $cur == -* ]]; then
        COMPREPLY=($(compgen -W '--new-window --new-tab --home --trash --select --view --version --help' -- "$cur"))
    else
        compopt -o filenames 2>/dev/null
        local IFS=$'\n'
        case " ${COMP_WORDS[*]:1:COMP_CWORD-1} " in
        *' --select '* | *' --view '*) COMPREPLY=($(compgen -f -- "$cur")) ;;
        *) COMPREPLY=($(compgen -d -- "$cur")) ;;
        esac
    fi
}
complete -F _obsidra obsidra
