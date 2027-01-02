use std::path::{Path, PathBuf};

use anyhow::Result;
use url::Url;

use crate::{
    AnyProvider, AuthCredential, ChatCompletionMessage, Context, Conversation, ConversationId,
    MessageEntry, MigrationResult, Model, ModelId, Provider, ProviderId, ProviderTemplate,
    ResultStream, Skill, Snapshot,
};

/// Repository for managing file snapshots
///
/// This repository provides operations for creating and restoring file
/// snapshots, enabling undo functionality for file modifications.
#[async_trait::async_trait]
pub trait SnapshotRepository: Send + Sync {
    /// Inserts a new snapshot for the given file path
    ///
    /// # Arguments
    /// * `file_path` - Path to the file to snapshot
    ///
    /// # Errors
    /// Returns an error if the snapshot creation fails
    async fn insert_snapshot(&self, file_path: &Path) -> Result<Snapshot>;

    /// Restores the most recent snapshot for the given file path
    ///
    /// # Arguments
    /// * `file_path` - Path to the file to restore
    ///
    /// # Errors
    /// Returns an error if no snapshot exists or restoration fails
    async fn undo_snapshot(&self, file_path: &Path) -> Result<()>;
}

/// Repository for managing conversation persistence
///
/// This repository provides CRUD operations for conversations, including
/// creating, retrieving, and listing conversations.
#[async_trait::async_trait]
pub trait ConversationRepository: Send + Sync {
    /// Creates or updates a conversation
    ///
    /// # Arguments
    /// * `conversation` - The conversation to persist
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn upsert_conversation(&self, conversation: Conversation) -> Result<()>;

    /// Saves a conversation after a compaction together with the messages that
    /// its summary replaced. Either both are saved or none.
    ///
    /// # Arguments
    /// * `conversation` - The compacted conversation
    /// * `replaced` - The messages that are no longer part of its context
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn save_compacted_conversation(
        &self,
        conversation: Conversation,
        replaced: Vec<MessageEntry>,
    ) -> Result<()>;

    /// Retrieves the messages that compactions replaced, oldest first
    ///
    /// # Arguments
    /// * `conversation_id` - The ID of the conversation
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn get_replaced_messages(
        &self,
        conversation_id: &ConversationId,
    ) -> Result<Vec<MessageEntry>>;

    /// Retrieves a conversation by its ID
    ///
    /// # Arguments
    /// * `conversation_id` - The ID of the conversation to retrieve
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn get_conversation(
        &self,
        conversation_id: &ConversationId,
    ) -> Result<Option<Conversation>>;

    /// Retrieves all conversations with an optional limit
    ///
    /// # Arguments
    /// * `limit` - Optional maximum number of conversations to retrieve
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn get_all_conversations(
        &self,
        limit: Option<usize>,
    ) -> Result<Option<Vec<Conversation>>>;

    /// Retrieves the newest conversations of all workspaces whose
    /// directory is known and still exists. Records that cannot be read are
    /// left out
    ///
    /// # Arguments
    /// * `limit` - Maximum number of conversations to retrieve
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn get_conversations_of_all_workspaces(
        &self,
        limit: usize,
    ) -> Result<Vec<(PathBuf, Conversation)>>;

    /// Retrieves the most recent conversation
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn get_last_conversation(&self) -> Result<Option<Conversation>>;

    /// Permanently deletes a conversation
    ///
    /// # Arguments
    /// * `conversation_id` - The ID of the conversation to delete
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn delete_conversation(&self, conversation_id: &ConversationId) -> Result<()>;
}

#[async_trait::async_trait]
pub trait ChatRepository: Send + Sync {
    async fn chat(
        &self,
        model_id: &ModelId,
        context: Context,
        provider: Provider<Url>,
    ) -> ResultStream<ChatCompletionMessage, anyhow::Error>;
    /// Returns the provider's models, possibly from an earlier answer that is
    /// then refreshed in the background.
    async fn models(&self, provider: Provider<Url>) -> anyhow::Result<Vec<Model>>;
    /// Returns the models the provider serves now. An earlier answer is used
    /// only when the provider is slow to respond. Repositories that remember
    /// model lists must override this.
    async fn latest_models(&self, provider: Provider<Url>) -> anyhow::Result<Vec<Model>> {
        self.models(provider).await
    }
}

#[async_trait::async_trait]
pub trait ProviderRepository: Send + Sync {
    async fn get_all_providers(&self) -> anyhow::Result<Vec<AnyProvider>>;
    async fn get_provider(&self, id: ProviderId) -> anyhow::Result<ProviderTemplate>;
    async fn upsert_credential(&self, credential: AuthCredential) -> anyhow::Result<()>;
    async fn get_credential(&self, id: &ProviderId) -> anyhow::Result<Option<AuthCredential>>;
    async fn remove_credential(&self, id: &ProviderId) -> anyhow::Result<()>;
    /// Checks that the saved credentials can be used. A missing file is fine.
    ///
    /// # Errors
    ///
    /// Fails when the file exists but cannot be read or parsed.
    async fn check_credentials(&self) -> anyhow::Result<()>;
    async fn migrate_env_credentials(&self) -> anyhow::Result<Option<MigrationResult>>;
}

/// Repository for managing skills
///
/// This repository provides operations for loading and managing skills from
/// markdown files.
#[async_trait::async_trait]
pub trait SkillRepository: Send + Sync {
    /// Loads all available skills from the skills directory
    ///
    /// # Errors
    /// Returns an error if skill loading fails
    async fn load_skills(&self) -> Result<Vec<Skill>>;

    /// Loads the skills of one directory, also when Git ignores it
    ///
    /// A missing directory has no skills.
    ///
    /// # Arguments
    /// * `directory` - The directory with a subdirectory for each skill
    ///
    /// # Errors
    /// Returns an error if the directory cannot be listed
    async fn load_skills_of_directory(&self, directory: &Path) -> Result<Vec<Skill>>;

    /// Makes the additional files of a skill available on the disk
    ///
    /// A skill that is not built in is returned unchanged. A built-in skill is
    /// returned with its files in `resources`, or without them when they
    /// cannot be written.
    ///
    /// # Arguments
    /// * `skill` - A skill returned by this repository
    ///
    /// # Errors
    /// Returns an error if the skill cannot be prepared at all
    async fn prepare_skill(&self, skill: Skill) -> Result<Skill>;
}

/// Repository for validating file syntax
///
/// This repository provides operations for validating the syntax of source
/// code files on the local machine.
#[async_trait::async_trait]
pub trait ValidationRepository: Send + Sync {
    /// Validates the syntax of a single file
    ///
    /// # Arguments
    /// * `path` - Path to the file (used for determining language and in error
    ///   messages)
    /// * `content` - Content of the file to validate
    ///
    /// # Returns
    /// * `Ok(vec![])` - File is valid or file type is not supported
    /// * `Ok(errors)` - Validation failed with list of syntax errors
    /// * `Err(_)` - Validation could not be performed
    async fn validate_file(
        &self,
        path: impl AsRef<std::path::Path> + Send,
        content: &str,
    ) -> Result<Vec<crate::SyntaxError>>;
}
