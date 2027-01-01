mod agent_registry;
mod app_config;
mod attachment;
mod command;
mod command_hook;
mod conversation;
mod discovery;
mod error;
mod forge_services;
mod image_scale;
mod instructions;
mod mcp;
mod own_files;
mod policy;

mod provider_auth;
mod provider_service;
mod range;
mod template;
mod tool_services;
mod trust;
mod utils;
mod visual_file;
mod worktree;

pub use app_config::*;
pub use command::*;
pub use discovery::*;
pub use error::*;
pub use forge_services::*;
pub use instructions::*;
pub use policy::*;
pub use provider_auth::*;

/// Converts a type from its external representation into its domain model
/// representation.
pub trait IntoDomain {
    type Domain;

    fn into_domain(self) -> Self::Domain;
}

/// Converts a domain model type into its external representation.
pub trait FromDomain<T> {
    /// Converts from a domain type to the external type
    ///
    /// # Errors
    ///
    /// Returns an error if the conversion fails
    fn from_domain(value: T) -> anyhow::Result<Self>
    where
        Self: Sized;
}
