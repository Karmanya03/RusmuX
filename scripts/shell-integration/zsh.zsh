[[ -o interactive ]] || return 0
[[ ${RUSMUX_ZSH_INTEGRATION:-0} == 1 ]] && return 0

autoload -Uz add-zsh-hook

__rusmux_precmd() {
    local status=$?
    printf '\e]133;D;%s\a\e]133;A\a' "$status"
}

__rusmux_preexec() {
    printf '\e]133;C\a'
}

add-zsh-hook precmd __rusmux_precmd
add-zsh-hook preexec __rusmux_preexec
PROMPT="${PROMPT}%{$'\e]133;B\a'%}"
typeset -g RUSMUX_ZSH_INTEGRATION=1
