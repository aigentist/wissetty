# PowerShell Keyboard Shortcuts - Display the shortcuts of PSReadLine
# Must run in Windows PowerShell 5.1

[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
$escape = [string][char]27

function Write-Section([string]$Title) { [Console]::WriteLine("`n$escape[1m$Title$escape[0m") }

function Write-Shortcut([string]$Key, [string]$Description) {
    [Console]::WriteLine("  $escape[0;36m$($Key.PadRight(20))$escape[0m$Description")
}

Write-Section 'Wissetty'
Write-Shortcut 'Enter' 'Run a line that starts with : in Wissetty'
Write-Shortcut 'Tab' 'Pick a command after : or a file after @'
Write-Shortcut 'Alt+V' 'Attach the image of the clipboard (experiment)'

# The mode is set in the profile, which this script does not load
Write-Section 'Windows Mode (default on Windows)'
Write-Shortcut 'Ctrl+Left / Right' 'Move by one word'
Write-Shortcut 'Home / End' 'Move to the beginning or end of the line'
Write-Shortcut 'Ctrl+Backspace' 'Delete the word before the cursor'
Write-Shortcut 'Escape' 'Delete the line'
Write-Shortcut 'Shift+Enter' 'Add a line'
Write-Shortcut 'Up / Down' 'Previous or next command'
Write-Shortcut 'Ctrl+R' 'Search the history'
Write-Shortcut 'Ctrl+Space' 'Show all completions'
Write-Shortcut 'Ctrl+Z / Ctrl+Y' 'Undo or redo'

Write-Section 'Emacs Mode'
Write-Shortcut 'Alt+B / Alt+F' 'Move by one word'
Write-Shortcut 'Ctrl+A / Ctrl+E' 'Move to the beginning or end of the line'
Write-Shortcut 'Ctrl+W' 'Delete the word before the cursor'
Write-Shortcut 'Ctrl+U / Ctrl+K' 'Delete to the beginning or end of the line'
Write-Shortcut 'Ctrl+P / Ctrl+N' 'Previous or next command'
Write-Shortcut 'Ctrl+R' 'Search the history'

Write-Section 'Vi Mode'
Write-Shortcut 'Escape' 'Enter the command mode'
Write-Shortcut 'i / a' 'Insert before or after the cursor'
Write-Shortcut 'w / b' 'Move by one word'
Write-Shortcut '0 / $' 'Move to the beginning or end of the line'
Write-Shortcut 'dd / dw' 'Delete the line or a word'
Write-Shortcut 'k / j' 'Previous or next command'

Write-Section 'More'
Write-Shortcut 'Ctrl+Alt+?' 'Show the shortcuts of your configuration'
Write-Shortcut 'Get-PSReadLineOption' 'Show the mode (EditMode)'
[Console]::WriteLine('')
