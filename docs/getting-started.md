# Getting started

This page takes you from installation to a first answer, and explains how to update and remove Wissetty. If you already use ForgeCode, read [Moving from ForgeCode](moving-from-forgecode.md) as well.

## Requirements

- An account or API key for at least one [AI provider](providers.md), or a local model server such as Ollama
- Linux, macOS, or Windows 10 or newer, on an x86-64 or ARM64 processor. [Differences between systems](#differences-between-systems) lists what does not work the same everywhere.
- Git, for commit messages, sandboxes and the project overview the agent receives
- ZSH 5.0, Bash 4.4 or, on Windows, PowerShell 7.4 or newer, only for the optional [ZSH](zsh.md), [Bash](bash.md) or [PowerShell](powershell.md) integration
- A [Nerd Font](https://www.nerdfonts.com/), only for the icons. Set `NERD_FONT=0` if your terminal shows boxes instead of icons.

## Install Wissetty

Choose one way. Each one installs the same program, except that you compile it yourself when you build from source.

| System | Ways to install |
| --- | --- |
| Linux, macOS | [Install script](#install-script), [Homebrew](#homebrew), [npm](#npm), [source](#build-from-source) |
| Windows | [npm](#npm), [download](#windows-without-npm), [source](#build-from-source) |
| WSL | As on Linux |
| Android (Termux) | [Install script](#install-script), [npm](#npm) |

Afterwards, check the installation in a new terminal:

```bash
wissetty --version
```

If the shell does not find the command, see [Troubleshooting](troubleshooting.md#check-the-binary-and-effective-settings).

### Install script

```bash
curl -fsSL https://raw.githubusercontent.com/aigentist/wissetty/main/scripts/install.sh | sh
```

The script downloads the latest release, checks its SHA-256 sum and writes only the program, to `~/.local/bin`. It does not change your shell's startup files, and tells you if the directory is missing from your `PATH`.

To choose the version or the directory, add options after `sh -s --`. In Termux, for example, `$PREFIX/bin` is already in the `PATH`:

```bash
curl -fsSL https://raw.githubusercontent.com/aigentist/wissetty/main/scripts/install.sh | sh -s -- --version v1.0.0 --dir "$PREFIX/bin"
```

### Homebrew

```bash
brew install aigentist/tap/wissetty
```

Use the full name for the first installation. Homebrew then adds the tap and trusts only this formula.

### npm

With Node.js 18 or newer:

```bash
npm install -g @wissetty/cli
```

The package contains the program for your system and runs no install scripts. The program is an optional dependency, so do not tell npm to skip those.

### Windows without npm

Run this in PowerShell. It downloads the latest release, checks its SHA-256 sum and writes the program to `%LOCALAPPDATA%\Programs\wissetty`. On an ARM64 computer, replace `x86_64` with `aarch64` in the second line:

```powershell
& {
    $file = "wissetty-x86_64-pc-windows-msvc.exe"
    $ErrorActionPreference = "Stop"
    $ProgressPreference = "SilentlyContinue"
    $url = "https://github.com/aigentist/wissetty/releases/latest/download/$file"
    $dir = "$env:LOCALAPPDATA\Programs\wissetty"
    New-Item -ItemType Directory -Force $dir | Out-Null
    Invoke-WebRequest -UseBasicParsing $url -OutFile "$dir\wissetty.new"
    Invoke-WebRequest -UseBasicParsing "$url.sha256" -OutFile "$dir\wissetty.sha256"
    $expected = (Get-Content "$dir\wissetty.sha256").Split(" ")[0]
    $actual = (Get-FileHash -Algorithm SHA256 "$dir\wissetty.new").Hash
    Remove-Item "$dir\wissetty.sha256"
    if ($actual -ne $expected) { Remove-Item "$dir\wissetty.new"; throw "The SHA-256 sum does not match, nothing was installed" }
    Move-Item -Force "$dir\wissetty.new" "$dir\wissetty.exe"
}
```

The first time, also add the directory to the `PATH` of your user, then open a new terminal:

```powershell
[Environment]::SetEnvironmentVariable("Path", [Environment]::GetEnvironmentVariable("Path", "User") + ";$env:LOCALAPPDATA\Programs\wissetty", "User")
```

### Build from source

You need [Git](https://git-scm.com/), a [Rust toolchain](https://rustup.rs/) and a C compiler:

- **Linux:** install `gcc` or `clang` from your distribution, for example `sudo apt install build-essential` on Debian and Ubuntu.
- **macOS:** run `xcode-select --install`. It installs Apple's command line tools, which also contain Git.
- **Windows:** the `rustup` installer offers to install the Visual Studio C++ tools; accept that. If you install them yourself, choose the workload *Desktop development with C++*. On an ARM64 computer also add *C++ Clang Compiler for Windows* and *MSBuild support for LLVM (clang-cl) toolset* in the Visual Studio Installer.

The commands are the same in a Linux or macOS shell and in PowerShell:

```bash
git clone https://github.com/aigentist/wissetty.git
cd wissetty
cargo install --locked --path crates/forge_main
```

`rustup` picks the compiler version from `rust-toolchain.toml`. The internal crates still have names that start with `forge_`; the installed command is `wissetty`.

With Nix on Linux or macOS, run it from the checkout without installing:

```bash
nix run .
```

## Sign in and run your first prompt

Sign in to a provider. Wissetty lets you choose one and asks for what it needs, such as an API key or a browser login:

```bash
wissetty provider login
```

Then open the directory you want to work in and start Wissetty:

```bash
cd path/to/your/project
wissetty
```

If no model is selected yet, choose one from the list.

After your first choice of a model, Wissetty asks whether the agent should ask before it changes files, runs commands, opens web pages or calls MCP tools. Press Enter for No, the default, or answer `y` to turn on [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules). The question comes only once; you can change the answer later in the [configuration file](configuration.md#agent-behaviour).

Type a question at the prompt:

```text
Explain how this project is organised and where the entry points are.
```

Leave with `/exit` or Ctrl+D.

To ask one question without opening the interactive mode, use `-p`:

```bash
wissetty -p "Which tests cover the login code?"
```

The agent can change files and run commands with your user's rights, and it does not ask first unless you turned on restricted mode. Read [Security and privacy](security-and-privacy.md) before you use it on something important.

Next steps:

- [Usage](usage.md) describes the three ways to work with Wissetty.
- The [ZSH](zsh.md), [Bash](bash.md) and [PowerShell](powershell.md) integrations let you type `: your question` at the normal shell prompt. Set them up with `wissetty setup`.
- [Customization](customization.md) explains how to give the agent instructions for your project.

## Differences between systems

| | Linux and macOS | Windows |
| --- | --- | --- |
| Shell that runs the agent's commands | `$SHELL`, otherwise `/bin/sh` | `%COMSPEC%`, normally `cmd.exe`, also when you start Wissetty in PowerShell |
| `:` prefix in the shell | In [ZSH](zsh.md) and [Bash](bash.md) | In [PowerShell](powershell.md) 7.4 or newer. Not in `cmd.exe`, Windows PowerShell 5.1 or Git Bash; use the interactive mode or `wissetty -p` there. In WSL, ZSH and Bash work as on Linux |
| `wissetty logs` | Works | Needs a `tail` program in the `PATH`. Without it, `wissetty logs --list` shows the files to open |
| Credential files | Readable only by you | Get the permissions of the data directory |
| Data directory | `~/.wissetty` | `%USERPROFILE%\.wissetty` |

Wissetty in WSL is the Linux program. It has its own data directory, separate from the one on Windows.

## Update Wissetty

Wissetty never updates itself. `wissetty update` only prints how to update your kind of installation:

| Installed with | Update |
| --- | --- |
| Install script | Run [the script](#install-script) again, with the same `--dir` if you used one |
| Homebrew | `brew update && brew upgrade wissetty` |
| npm | `npm install -g @wissetty/cli@latest` |
| Windows download | Close Wissetty and run the [first block](#windows-without-npm) again |
| Source | In the checkout, run `git pull`, then `cargo install --locked --path crates/forge_main` |

Open a new terminal afterwards if you use a shell integration.

## Uninstall and manage local data

1. If you use a shell integration, remove the lines from `# >>> wissetty initialize >>>` to `# <<< wissetty initialize <<<` from your `.zshrc`, `.bashrc` or PowerShell profile (`$PROFILE`).
2. Remove the program:

   | Installed with | Remove |
   | --- | --- |
   | Install script | `rm ~/.local/bin/wissetty`, or the file in the directory you chose |
   | Homebrew | `brew uninstall wissetty` |
   | npm | `npm uninstall -g @wissetty/cli` |
   | Windows download | In PowerShell, `Remove-Item -Recurse "$env:LOCALAPPDATA\Programs\wissetty"`. Then remove the directory from the `Path` variable of your user in the Windows settings |
   | Source | `cargo uninstall forge_main` |

3. Settings, credentials and conversations stay in the data directory. `wissetty config path` shows the configuration file in it, usually `~/.wissetty/.wissetty.toml`. Delete the directory only if you no longer need anything in it. If the path is in `~/.forge` or `~/forge`, ForgeCode uses the same directory.

[Security and privacy](security-and-privacy.md#credentials-conversations-and-logs-on-disk) lists what the directory contains.
