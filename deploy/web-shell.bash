# Interactive Bash in a Docker web PTY. Keep the user's aliases and shell setup.
[[ -r ~/.bashrc ]] && source ~/.bashrc

__mh_prompt() {
    local result=$? root=$MH_SHELL_ROOT label tail
    case "${root##*/}" in
        _integration) label=Integration ;;
        _exec_*) label="@${root##*/_exec_}" ;;
        *) label=Workspace ;;
    esac
    if [[ $PWD == "$root" ]]; then
        __mh_prompt_dir=$label
    elif [[ $PWD == "$root/"* ]]; then
        tail=${PWD#"$root"/}
        if [[ $tail == */*/* ]]; then
            local parent=${PWD%/*}
            tail="…/${parent##*/}/${PWD##*/}"
        fi
        __mh_prompt_dir="$label/$tail"
    elif [[ $PWD == "$HOME" ]]; then
        __mh_prompt_dir="~"
    else
        __mh_prompt_dir=${PWD##*/}
        __mh_prompt_dir=${__mh_prompt_dir:-/}
    fi
    __mh_prompt_dir=${__mh_prompt_dir//[[:cntrl:]]/?}
    [[ $PWD == *[[:cntrl:]]* ]] || printf '\033]9;9;%s\007' "$PWD"
    printf '\033]133;A\007'
    return "$result"
}
PROMPT_COMMAND+=(__mh_prompt)
PS1='\[\e[36m\]${__mh_prompt_dir}\[\e[0m\] \$ '
