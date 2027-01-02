# MCP servers

# Runs an `mcp` command on a server picked from a list
function _wissetty_mcp_with_server([string]$Command, [string]$Text, [string[]]$Options = @()) {
    $name = _wissetty_select (@('mcp') + $Options) $Text
    if ($name) { _wissetty_exec mcp, $Command, '--', $name }
}

function _wissetty_action_mcp { _wissetty_exec mcp, list }
function _wissetty_action_mcp_show([string]$Text) { _wissetty_mcp_with_server show $Text }
function _wissetty_action_mcp_login([string]$Text) { _wissetty_mcp_with_server login $Text '--remote' }
function _wissetty_action_mcp_logout([string]$Text) { _wissetty_mcp_with_server logout $Text '--remote' }
function _wissetty_action_mcp_edit { _wissetty_exec mcp, edit }
function _wissetty_action_mcp_toggle { _wissetty_exec mcp, toggle }

function _wissetty_action_mcp_reload {
    _wissetty_exec mcp, reload
    # The reload only drops the stored tools, the list loads them
    if ($ExitCode -eq 0) { _wissetty_exec mcp, list }
}
