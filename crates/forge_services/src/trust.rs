use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use forge_app::domain::{McpTrustResponse, McpTrustStore, escape_invisible};
use forge_app::{FileInfoInfra, FileReaderInfra, FileWriterInfra, UserInfra};
use tokio::sync::Mutex;

/// Asks the user whether a file of the project may be used, and remembers the
/// answer for exactly this content of the file.
pub struct TrustGate<I> {
    infra: Arc<I>,
    /// Files whose trust prompt was closed without an answer. They are not
    /// used, and the question is not repeated until the next start. The lock is
    /// held during the prompt, so it appears only once.
    unanswered: Mutex<HashSet<(PathBuf, String)>>,
}

impl<I> TrustGate<I> {
    /// Creates a gate that has not asked anything yet.
    pub fn new(infra: Arc<I>) -> Self {
        Self { infra, unanswered: Default::default() }
    }
}

impl<I: FileInfoInfra + FileReaderInfra + FileWriterInfra + UserInfra> TrustGate<I> {
    /// Returns the saved answer for a file, or asks the user if there is none.
    /// Without an answer, for example when there is no terminal, the result is
    /// `None` and nothing is saved.
    ///
    /// # Arguments
    ///
    /// * `store_path` - File in which the answers are saved
    /// * `path` - The file in question
    /// * `hash` - Cryptographic hash of its content
    /// * `question` - The question
    /// * `details` - Creates the text shown with the question. Its argument is
    ///   whether an earlier version of the file was accepted.
    ///
    /// # Errors
    ///
    /// Fails when the store cannot be read or written, or when the question or
    /// its text cannot be shown.
    pub async fn check(
        &self,
        store_path: &Path,
        path: &Path,
        hash: String,
        question: &str,
        details: impl FnOnce(bool) -> anyhow::Result<String> + Send,
    ) -> anyhow::Result<Option<McpTrustResponse>> {
        let mut unanswered = self.unanswered.lock().await;
        let mut store = self.read_store(store_path).await?;

        // Skip the prompt if there is an answer for exactly this content
        if store.is_trusted(path, &hash) {
            return Ok(Some(McpTrustResponse::Accept));
        }
        if store.is_rejected(path, &hash) {
            return Ok(Some(McpTrustResponse::Reject));
        }

        let key = (path.to_path_buf(), hash.clone());
        if unanswered.contains(&key) {
            return Ok(None);
        }

        let details = details(store.has_accepted_version(path))?;
        let answer = self
            .infra
            .select_one_with_details(
                question,
                &details,
                vec![McpTrustResponse::Accept, McpTrustResponse::Reject],
            )
            .await?;
        match answer {
            Some(McpTrustResponse::Accept) => store.remember(path.to_path_buf(), hash),
            Some(McpTrustResponse::Reject) => store.reject(path.to_path_buf(), hash),
            None => {
                tracing::warn!(path = %path.display(), "File ignored: the trust question was not answered");
                unanswered.insert(key);
                return Ok(None);
            }
        }
        let content = serde_json::to_string_pretty(&store)?;
        self.infra.write(store_path, Bytes::from(content)).await?;
        Ok(answer)
    }

    /// Reads the saved answers. The store is empty if the file is absent or
    /// has another format.
    async fn read_store(&self, path: &Path) -> anyhow::Result<McpTrustStore> {
        if !self.infra.is_file(path).await.unwrap_or(false) {
            return Ok(McpTrustStore::default());
        }
        let content = self.infra.read_utf8(path).await?;
        Ok(serde_json::from_str(&content).unwrap_or_default())
    }
}

/// Builds the text shown with a trust question.
///
/// # Arguments
///
/// * `path` - Path of the file
/// * `advice` - When the user should accept the file
/// * `content` - Everything in the file that the answer covers
/// * `changed` - Whether an earlier version of the file was accepted
pub fn trust_details(path: &Path, advice: &str, content: &str, changed: bool) -> String {
    let notice = if changed {
        "This file has changed since you accepted it."
    } else {
        "This file is new."
    };
    format!(
        "{notice}\n{advice}\n{}\n\n{}",
        escape_invisible(&path.display().to_string().replace('\n', "\\n")),
        escape_invisible(content)
    )
}
