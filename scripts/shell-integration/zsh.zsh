[[ -o interactive ]] || return 0
[[ ${RUSMUX_ZSH_INTEGRATION:-0} == 1 ]] && return 0

autoload -Uz add-zsh-hook

__rusmux_precmd() {
    local status=$?
    local cwd_url=${PWD//%/%25}
    cwd_url=${cwd_url// /%20}
    cwd_url=${cwd_url//#/%23}
    cwd_url=${cwd_url//\?/%3F}
    printf '\e]7;file://localhost%s\a' "$cwd_url"
    printf '\e]133;D;%s\a\e]133;A\a' "$status"
}

__rusmux_preexec() {
    printf '\e]133;C\a'
}

add-zsh-hook precmd __rusmux_precmd
add-zsh-hook preexec __rusmux_preexec
PROMPT="${PROMPT}%{$'\e]133;B\a'%}"
typeset -g RUSMUX_ZSH_INTEGRATION=1
