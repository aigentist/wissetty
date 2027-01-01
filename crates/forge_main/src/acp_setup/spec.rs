use std::fmt::{Display, Formatter};
use std::path::PathBuf;

use anyhow::{Context, Result};

/// Editors and extensions that can use Wissetty as their agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Editor {
    /// Zed
    Zed,
    /// IDEs of JetBrains
    #[value(name = "jetbrains")]
    JetBrains,
    /// Acpira for VS Code
    Acpira,
    /// ACP Patchbay for VS Code
    AcpPatchbay,
    /// agentic.nvim for Neovim
    AgenticNvim,
    /// avante.nvim for Neovim
    AvanteNvim,
    /// Any other client, shows the values to enter
    Other,
}

/// Everything the setup needs to know about one editor.
pub struct EditorSpec {
    /// Name shown to the user.
    pub name: &'static str,
    /// How Wissetty gets into the configuration.
    pub method: SetupMethod,
    /// What to do after the setup to start a chat.
    pub next_step: &'static str,
}

/// How Wissetty gets into the configuration of an editor.
pub enum SetupMethod {
    /// The setup edits a JSON file.
    Json(JsonSpec),
    /// The user enters this text. `{command}` stands for the quoted path of the
    /// program.
    Snippet(&'static str),
}

/// Place and form of the entry in a JSON file.
pub struct JsonSpec {
    /// Path of the file.
    pub path: fn(&BaseDirs) -> PathBuf,
    /// Keys of the objects around the entry, from the outside. Empty if the
    /// entry is at the top.
    pub parents: &'static [&'static str],
    /// Key of the entry.
    pub key: &'static str,
    /// Fields that only this editor needs.
    pub extra: &'static [(&'static str, &'static str)],
    /// What the user has to know before the setup creates the file.
    pub new_file_note: Option<&'static str>,
}

/// Directories that contain the files of the editors.
#[derive(Debug, Clone)]
pub struct BaseDirs {
    /// Home directory of the user.
    pub home: PathBuf,
    /// Directory for the configuration of programs.
    pub config: PathBuf,
}

impl BaseDirs {
    /// Finds the directories of the current user.
    ///
    /// # Errors
    ///
    /// Returns an error if the system does not name them.
    pub fn from_system() -> Result<Self> {
        let home = dirs::home_dir().context("Could not determine home directory")?;
        // Zed uses these places, which differ from the usual ones on macOS and
        // in a Flatpak
        let config = if cfg!(target_os = "macos") {
            home.join(".config")
        } else if let Some(dir) = std::env::var_os("FLATPAK_XDG_CONFIG_HOME") {
            PathBuf::from(dir)
        } else {
            dirs::config_dir().context("Could not determine configuration directory")?
        };
        Ok(Self { home, config })
    }
}

static ZED: EditorSpec = EditorSpec {
    name: "Zed",
    method: SetupMethod::Json(JsonSpec {
        path: |dirs| {
            let folder = if cfg!(windows) { "Zed" } else { "zed" };
            dirs.config.join(folder).join("settings.json")
        },
        parents: &["agent_servers"],
        key: "Wissetty",
        extra: &[("type", "custom")],
        new_file_note: None,
    }),
    next_step: "Open the agent panel of Zed and choose + and Wissetty",
};

static JETBRAINS: EditorSpec = EditorSpec {
    name: "JetBrains IDEs",
    method: SetupMethod::Json(JsonSpec {
        path: |dirs| dirs.home.join(".jetbrains").join("acp.json"),
        parents: &["agent_servers"],
        key: "Wissetty",
        extra: &[],
        new_file_note: None,
    }),
    next_step: "Restart the IDE and choose Wissetty as the agent of a new chat",
};

static ACPIRA: EditorSpec = EditorSpec {
    name: "Acpira (VS Code)",
    method: SetupMethod::Json(JsonSpec {
        path: |dirs| dirs.home.join(".acpira").join("agents.json"),
        parents: &[],
        key: "wissetty",
        extra: &[("name", "Wissetty")],
        new_file_note: Some(
            "Acpira imports agents from its old setting `acpira.agents` only while this file is \
             missing. If you use that setting, answer no, open Acpira once and run the setup again.",
        ),
    }),
    next_step: "Choose + and Wissetty in the chat of Acpira",
};

static ACP_PATCHBAY: EditorSpec = EditorSpec {
    name: "ACP Patchbay (VS Code)",
    method: SetupMethod::Snippet(
        "Turn on \"Agent for editors\" with `wissetty experiments`. Then open Settings › Agents of \
         the extension, choose \"Add custom…\" and enter:\n\n{command} acp",
    ),
    next_step: "Start a new chat with Wissetty in ACP Patchbay",
};

static AGENTIC_NVIM: EditorSpec = EditorSpec {
    name: "agentic.nvim (Neovim)",
    method: SetupMethod::Snippet(
        r#"Add this to the configuration of Neovim:

require("agentic").setup({
  provider = "wissetty",
  acp_providers = {
    ["wissetty"] = {
      name = "Wissetty",
      command = {command},
      args = { "acp" },
      env = { WISSETTY_ACP = "true" },
    },
  },
})"#,
    ),
    next_step: "Restart Neovim and open the chat of agentic.nvim",
};

static AVANTE_NVIM: EditorSpec = EditorSpec {
    name: "avante.nvim (Neovim)",
    method: SetupMethod::Snippet(
        r#"Add this to the configuration of Neovim:

require("avante").setup({
  provider = "wissetty",
  -- Otherwise avante.nvim accepts every permission question for you
  behaviour = { auto_approve_tool_permissions = false },
  acp_providers = {
    ["wissetty"] = {
      command = {command},
      args = { "acp" },
      env = { WISSETTY_ACP = "true" },
    },
  },
})"#,
    ),
    next_step: "Restart Neovim and open the chat of avante.nvim",
};

static OTHER: EditorSpec = EditorSpec {
    name: "Another client",
    method: SetupMethod::Snippet(
        "Enter these values where the client adds an agent for the Agent Client \
         Protocol:\n\nCommand:     {command}\nArgument:    acp\nEnvironment: WISSETTY_ACP=true",
    ),
    next_step: "If the client takes no environment, turn on \"Agent for editors\" with \
                `wissetty experiments`",
};

impl Editor {
    /// Returns the description of this editor.
    pub fn spec(self) -> &'static EditorSpec {
        match self {
            Editor::Zed => &ZED,
            Editor::JetBrains => &JETBRAINS,
            Editor::Acpira => &ACPIRA,
            Editor::AcpPatchbay => &ACP_PATCHBAY,
            Editor::AgenticNvim => &AGENTIC_NVIM,
            Editor::AvanteNvim => &AVANTE_NVIM,
            Editor::Other => &OTHER,
        }
    }
}

impl Display for Editor {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.spec().name)
    }
}
