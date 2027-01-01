# Configuration and state of the plugin

# Reads a setting. Every WISSETTY_* variable falls back to its FORGE_* name from
# before the rename.
function _wissetty_setting([string]$Name, [string]$Default) {
    foreach ($variable in "WISSETTY_$Name", "FORGE_$Name") {
        $value = [Environment]::GetEnvironmentVariable($variable)
        if ($value) { return $value }
    }
    $Default
}

# FORGE_BIN only counts when it points to a wissetty binary, since it may still
# be set for the original forge
if ($env:WISSETTY_BIN) {
    $script:Executable = $env:WISSETTY_BIN
} elseif ($env:FORGE_BIN -and (Split-Path -Leaf $env:FORGE_BIN) -like 'wissetty*') {
    $script:Executable = $env:FORGE_BIN
}
$script:MaxCommitDiff = _wissetty_setting MAX_COMMIT_DIFF 100000

# Lines that belong to wissetty: `:command`, `:command text`, `: text` and
# `:. text`
$script:LinePattern = '(?s)^:([a-zA-Z][a-zA-Z0-9_-]*( .*)?|\.? .*)\z'
$script:CommandPattern = '(?s)^:([a-zA-Z][a-zA-Z0-9_-]*)( (.*))?\z'
$script:CommandPrefixPattern = '^:([a-zA-Z][a-zA-Z0-9_-]*)?\z'

# Cached output of `list commands`
$script:Commands = ''

# Conversation and agent of this shell, and the previous conversation for
# `:conversation -` (like cd -)
$script:ConversationId = ''
$script:PreviousConversationId = ''
$script:ActiveAgent = ''

# Overrides for this session (set via :model and :reasoning-effort). When not
# empty, the processes started by the plugin receive them.
$script:SessionModel = ''
$script:SessionProvider = ''
$script:SessionReasoningEffort = ''

# Recent commands for the terminal context
$script:Term = _wissetty_setting TERM true
$script:TermMaxCommands = [int]((_wissetty_setting TERM_MAX_COMMANDS 5) -as [int])
$script:TermEntries = @()
# Typed command that may be recorded once it has finished
$script:TypedLine = $null
$script:HistoryId = 0

# Line taken over by the Enter handler, which the internal command runs
$script:PendingLine = $null
# Text to place in the next prompt line
$script:Prefill = ''

# Colors for messages
$script:Escape = [string][char]27
$script:Bold = "$Escape[1m"
$script:Gray = "$Escape[90m"
$script:Reset = "$Escape[0m"
