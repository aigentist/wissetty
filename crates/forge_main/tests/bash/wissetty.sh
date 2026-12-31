#!/bin/sh
# Stands in for the real binary in the terminal tests. Records what it is
# called with and prints what the test has prepared in the home directory.

case "$1 $2" in
    "bash plugin" | "bash theme") exec cat "$HOME/$2.bash" ;;
    "bash format" | "zsh format") exec "$WISSETTY_TEST_BINARY" "$@" </dev/null ;;
    "bash rprompt")
        cat "$HOME/rprompt" 2>/dev/null
        exit 0
        ;;
esac

name="$1"
if [ "$1" = "--agent" ]; then
    name="$3"
fi

# One record per call: the arguments and after them the environment
{
    for argument; do
        printf '%s\0' "$argument"
    done
    printf '\001'
    printf '%s\0' "$WISSETTY_SESSION__MODEL_ID" "$WISSETTY_SESSION__PROVIDER_ID" \
        "$WISSETTY_REASONING__EFFORT" "$_WISSETTY_TERM_COMMANDS" "$_WISSETTY_TERM_EXIT_CODES"
    printf '\002'
} >>"$HOME/calls"

if [ "$name" = "-p" ] && [ -e "$HOME/ask" ]; then
    printf 'question? '
    read -r answer
    printf 'answer=%s\n' "$answer"
fi
if [ "$name" = "-p" ] && [ -e "$HOME/wait" ]; then
    echo waiting
    # A shell that starts another process may miss the signal of Ctrl+C
    exec sleep 30
fi

# `select command` prints the file `out-select-command` and so on, and
# `conversation stats` prints `out-conversation-stats`
file="$HOME/out-$name"
if [ "$name" = select ] || [ "$1 $2" = "conversation stats" ]; then
    file="$file-$2"
fi
# `bash paste-image` and `zsh paste-image` print `out-paste-image`
if [ "$2" = paste-image ]; then
    file="$HOME/out-paste-image"
fi
if [ -e "$file" ]; then
    cat "$file"
fi

# `conversation delete` fails if the test has prepared the file `fail-delete`
if [ "$3 $4" = "conversation delete" ] && [ -e "$HOME/fail-delete" ]; then
    exit 1
fi
