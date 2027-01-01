#!/usr/bin/env bash

# Bash Keyboard Shortcuts - Display the shortcuts of Readline
# Must run in Bash 3.2, which macOS ships

BOLD=$'\e[1m'
DIM=$'\e[2m'
CYAN=$'\e[0;36m'
RESET=$'\e[0m'

print_section() { printf '\n%s\n' "$BOLD$1$RESET"; }
print_note() { printf '  %s\n' "$DIM$1$RESET"; }

# Usage: print_shortcut "key" "description"
print_shortcut() {
    local pad=$((20 - ${#1}))
    printf '  %s%*s%s\n' "$CYAN$1$RESET" "$((pad > 0 ? pad : 1))" "" "$2"
}

platform="$(uname)"
alt_key="Alt"
case "$platform" in
    Darwin) platform="macOS" alt_key="Option" ;;
    MINGW* | MSYS* | CYGWIN*) platform="Windows" ;;
esac

# The mode is set in .bashrc or .inputrc, so ask an interactive shell
vi_mode=false
if [[ "$("$BASH" -ic '[[ -o vi ]] && echo wissetty-vi-mode' 2>/dev/null </dev/null)" == *wissetty-vi-mode* ]]; then
    vi_mode=true
fi

print_section "Configuration"
print_note "Platform: $platform"
if [[ "$vi_mode" == "true" ]]; then
    print_note "Mode: Vi/Vim keybindings"
else
    print_note "Mode: Emacs keybindings (default)"
fi

print_section "Wissetty"
print_shortcut "Enter" "Run a line that starts with : in Wissetty"
print_shortcut "Tab" "Pick a command after : or a file after @"
print_shortcut "$alt_key+: / $alt_key+;" "Put : before the typed text"
print_shortcut "$alt_key+E" "Edit the typed text in your editor"
print_shortcut "$alt_key+V" "Attach the image of the clipboard (experiment)"
if [[ "$vi_mode" == "true" ]]; then
    print_section "Mode Switching"
    print_shortcut "ESC / Ctrl+[" "Enter command mode (normal)"
    print_shortcut "i" "Enter insert mode"
    print_shortcut "a" "Enter insert mode (after cursor)"
    print_shortcut "A" "Enter insert mode (end of line)"
    print_shortcut "I" "Enter insert mode (start of line)"

    print_section "Navigation (Command Mode)"
    print_shortcut "w" "Move forward one word"
    print_shortcut "b" "Move backward one word"
    print_shortcut "0 / ^" "Move to beginning of line"
    print_shortcut "\$" "Move to end of line"

    print_section "Editing (Command Mode)"
    print_shortcut "dd" "Delete entire line"
    print_shortcut "D" "Delete from cursor to end of line"
    print_shortcut "cc" "Change entire line"
    print_shortcut "C" "Change from cursor to end of line"
    print_shortcut "cw" "Change word"
    print_shortcut "dw" "Delete word"
    print_shortcut "u" "Undo"
    print_shortcut "p" "Paste after cursor"
    print_shortcut "P" "Paste before cursor"

    print_section "History (Command Mode)"
    print_shortcut "k / ↑" "Previous command"
    print_shortcut "j / ↓" "Next command"
    print_shortcut "/" "Search history backward"
    print_shortcut "?" "Search history forward"
    print_shortcut "n" "Next search match"
    print_shortcut "N" "Previous search match"

    print_section "Insert Mode"
    print_shortcut "Ctrl+W" "Delete word before cursor"
    print_shortcut "Ctrl+U" "Delete from cursor to start"

    print_section "Other"
    print_shortcut "v" "Edit command in \$EDITOR and run it"
    print_shortcut "Ctrl+C" "Cancel current command"
    print_shortcut "Ctrl+Z" "Suspend current command"
    print_shortcut "Tab" "Complete command/path"
else
    print_shortcut "Ctrl+X Ctrl+E" "Continue a line that starts with : in the editor"

    print_section "Line Navigation"
    print_shortcut "Ctrl+A" "Move to beginning of line"
    print_shortcut "Ctrl+E" "Move to end of line"
    print_shortcut "$alt_key+F" "Move forward one word"
    print_shortcut "$alt_key+B" "Move backward one word"

    print_section "Editing"
    print_shortcut "Ctrl+U" "Kill line before cursor"
    print_shortcut "Ctrl+K" "Kill line after cursor"
    print_shortcut "Ctrl+W" "Kill word before cursor"
    print_shortcut "$alt_key+D" "Kill word after cursor"
    print_shortcut "Ctrl+Y" "Yank (paste) killed text"
    print_shortcut "Ctrl+_" "Undo last edit"

    print_section "History"
    print_shortcut "Ctrl+R" "Search command history backward"
    print_shortcut "Ctrl+S" "Search command history forward (after: stty -ixon)"
    print_shortcut "Ctrl+P / ↑" "Previous command"
    print_shortcut "Ctrl+N / ↓" "Next command"
    print_shortcut "$alt_key+<" "Move to first history entry"
    print_shortcut "$alt_key+>" "Move to last history entry"

    print_section "Other"
    print_shortcut "Ctrl+L" "Clear screen"
    print_shortcut "Ctrl+C" "Cancel current command"
    print_shortcut "Ctrl+Z" "Suspend current command"
    print_shortcut "Tab" "Complete command/path"

    printf '\n'
    print_note "If $alt_key key shortcuts don't work, run: wissetty bash doctor"
    print_note "To enable Vi mode, add to ~/.bashrc: set -o vi"
fi

printf '\n'
