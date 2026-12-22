[[ $- == *i* ]] || return 0
[[ ${RUSMUX_BASH_INTEGRATION:-0} == 1 ]] && return 0

__rusmux_prompt_command() {
    local status=$?
    printf '\033]133;D;%s\a\033]133;A\a' "$status"
}

if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a"* ]]; then
    PROMPT_COMMAND=(__rusmux_prompt_command "${PROMPT_COMMAND[@]}")
else
    PROMPT_COMMAND="__rusmux_prompt_command${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
fi

PS1="${PS1}\[\033]133;B\a\]"
PS0="${PS0}\[\033]133;C\a\]"
RUSMUX_BASH_INTEGRATION=1
