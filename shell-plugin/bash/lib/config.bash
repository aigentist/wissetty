#!/usr/bin/env bash

# Configuration variables for the wissetty plugin. None of them is exported.

# Every public WISSETTY_* variable falls back to its FORGE_* name from before
# the rename. FORGE_BIN only counts when it points to a wissetty binary, since
# it may still be set for the original forge.
_WISSETTY_BIN="${WISSETTY_BIN:-wissetty}"
if [[ -z "${WISSETTY_BIN-}" && -n "${FORGE_BIN-}" && "${FORGE_BIN##*/}" == wissetty* ]]; then
    _WISSETTY_BIN="$FORGE_BIN"
fi
_WISSETTY_MAX_COMMIT_DIFF="${WISSETTY_MAX_COMMIT_DIFF:-${FORGE_MAX_COMMIT_DIFF:-100000}}"

# Lines that belong to wissetty: `:command`, `:command text`, `: text` and
# `:. text`. Kept in variables because Bash takes a quoted pattern after =~
# literally.
_WISSETTY_LINE_PATTERN='^:([a-zA-Z][a-zA-Z0-9_-]*( .*)?|\.? .*)$'
_WISSETTY_COMMAND_PATTERN='^:([a-zA-Z][a-zA-Z0-9_-]*)( (.*))?$'
_WISSETTY_PROMPT_PATTERN='^:(\.?) (.*)$'
_WISSETTY_COMMAND_PREFIX_PATTERN='^:([a-zA-Z][a-zA-Z0-9_-]*)?$'

# Cached output of `list commands`
_WISSETTY_COMMANDS=""

# Conversation and agent of this shell
_WISSETTY_CONVERSATION_ID=""
_WISSETTY_ACTIVE_AGENT=""
# Previous conversation for `:conversation -` (like cd -)
_WISSETTY_PREVIOUS_CONVERSATION_ID=""

# Session-scoped overrides (set via :model and :reasoning-effort). When not
# empty, every wissetty process started by the plugin receives them.
_WISSETTY_SESSION_MODEL=""
_WISSETTY_SESSION_PROVIDER=""
_WISSETTY_SESSION_REASONING_EFFORT=""

# Terminal context capture: master switch, size of the ring buffer, and
# OSC 133 marker emission ("auto", "on" or "off")
_WISSETTY_TERM="${WISSETTY_TERM:-${FORGE_TERM:-true}}"
_WISSETTY_TERM_MAX_COMMANDS="${WISSETTY_TERM_MAX_COMMANDS:-${FORGE_TERM_MAX_COMMANDS:-5}}"
_WISSETTY_TERM_OSC133="${WISSETTY_TERM_OSC133:-${FORGE_TERM_OSC133:-auto}}"
# Whether `:` prompts send the last lines of the tmux pane: "tmux" or "off"
_WISSETTY_TERM_OUTPUT=off
if [[ "$_WISSETTY_TERM" == "true" && "${WISSETTY_TERM_OUTPUT:-}" == "tmux" ]]; then
    _WISSETTY_TERM_OUTPUT=tmux
fi
_WISSETTY_TERM_COMMANDS=()
_WISSETTY_TERM_EXIT_CODES=()
_WISSETTY_TERM_TIMESTAMPS=()

# Line taken over by the Enter handler, run before the next prompt
_WISSETTY_PENDING_LINE=""
# Line that an editor key was pressed on, for the `:edit` action
_WISSETTY_EDIT_LINE=""
# Text to place in the next prompt line
_WISSETTY_PREFILL=""
# Placeholders of long pastes and their texts. They are kept until the shell
# ends, because a line can come back after other prompts.
_WISSETTY_PASTES=()
_WISSETTY_PASTE_TEXTS=()
# How a placeholder starts. Its blanks are no-break spaces.
_WISSETTY_PASTE_START=$'[Pasted\xc2\xa0text\xc2\xa0#'
# Line break of a prompt in the history. Bash would load an entry of several
# lines as separate entries in a new shell. The no-break space after the sign
# tells it from a sign in the text.
_WISSETTY_LINE_BREAK=$'\xe2\x90\xa4\xc2\xa0'
# 1 while Readline edits a new command, 0 while a command is being read or run
_WISSETTY_AT_PROMPT=0

# Colors for messages
_WISSETTY_BOLD=$'\e[1m'
_WISSETTY_GRAY=$'\e[90m'
_WISSETTY_RESET=$'\e[0m'
