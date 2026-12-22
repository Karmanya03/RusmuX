if set -q RUSMUX_FISH_INTEGRATION
    return
end

if functions -q fish_prompt; and not functions -q __rusmux_original_fish_prompt
    functions --copy fish_prompt __rusmux_original_fish_prompt
end

function fish_prompt
    if set -q __rusmux_last_status
        printf '\e]133;D;%d\a' $__rusmux_last_status
    end
    printf '\e]133;A\a'
    if functions -q __rusmux_original_fish_prompt
        __rusmux_original_fish_prompt
    else
        printf '%s> ' (prompt_pwd)
    end
    printf '\e]133;B\a'
end

function __rusmux_preexec --on-event fish_preexec
    printf '\e]133;C\a'
end

function __rusmux_postexec --on-event fish_postexec
    set -g __rusmux_last_status $status
end

set -g RUSMUX_FISH_INTEGRATION 1
