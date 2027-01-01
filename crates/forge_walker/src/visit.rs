use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result};
use ignore::WalkState;
use tokio::task::spawn_blocking;

use crate::walker::walk_builder;

/// Visits a file, or all files of a directory except hidden and ignored ones,
/// on several threads. Returns what the visitors return, in no fixed order.
/// When the returned future is dropped, the visit stops, also within a file.
///
/// # Arguments
/// * `path` - The file or directory
/// * `new_visitor` - Creates the visitor of each thread. A visitor gets the
///   path of a file and its content. The file is opened at the first read, so
///   an error of opening it is returned there.
///
/// # Errors
/// Returns an error if a visitor panics.
pub async fn visit_files<T, V, F>(path: PathBuf, new_visitor: F) -> Result<Vec<T>>
where
    T: Send + 'static,
    V: FnMut(&Path, &mut dyn Read) -> Option<T> + Send + 'static,
    F: Fn() -> V + Send + 'static,
{
    let stop = StopOnDrop::default();
    let is_stopped = stop.0.clone();
    spawn_blocking(move || visit_files_blocking(&path, &is_stopped, new_visitor))
        .await
        .context("Failed to visit the files")
}

fn visit_files_blocking<T, V, F>(path: &Path, is_stopped: &AtomicBool, new_visitor: F) -> Vec<T>
where
    T: Send,
    V: FnMut(&Path, &mut dyn Read) -> Option<T> + Send,
    F: Fn() -> V,
{
    let results = Mutex::new(Vec::new());

    walk_builder(path).build_parallel().run(|| {
        let mut visit = new_visitor();
        let results = &results;

        Box::new(move |entry| {
            if is_stopped.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            // Links are followed only when they are named themselves. Reading
            // a named pipe would block.
            let is_file = if entry.depth() == 0 {
                entry.path().is_file()
            } else {
                entry.file_type().is_some_and(|kind| kind.is_file())
            };
            if is_file {
                let mut content = Content { path: entry.path(), file: None, is_stopped };
                if let Some(result) = visit(entry.path(), &mut content) {
                    results
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(result);
                }
            }
            WalkState::Continue
        })
    });

    results.into_inner().unwrap_or_else(PoisonError::into_inner)
}

/// Tells the threads to stop when the future that waits for them is dropped
#[derive(Default)]
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Content of a file that can be read until the visit is stopped
struct Content<'a> {
    path: &'a Path,
    file: Option<File>,
    is_stopped: &'a AtomicBool,
}

impl Read for Content<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.is_stopped.load(Ordering::Relaxed) {
            // Not `ErrorKind::Interrupted`, after which readers try again
            return Err(io::Error::other("The visit was stopped"));
        }
        let file = match &mut self.file {
            Some(file) => file,
            None => self.file.insert(File::open(self.path)?),
        };
        file.read(buffer)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use pretty_assertions::assert_eq;
    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::Walker;

    fn fixture_files(files: &[&str]) -> Result<TempDir> {
        let dir = tempdir()?;
        for file in files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().context("No parent directory")?)?;
            std::fs::write(path, file)?;
        }
        Ok(dir)
    }

    async fn visited(path: PathBuf) -> Result<Vec<(PathBuf, String)>> {
        let mut files = visit_files(path, || {
            |path: &Path, content: &mut dyn Read| {
                let text = io::read_to_string(content).ok()?;
                Some((path.to_path_buf(), text))
            }
        })
        .await?;
        files.sort();
        Ok(files)
    }

    #[tokio::test]
    async fn test_visits_the_files_of_the_walker() {
        let fixture =
            fixture_files(&["a.txt", "b/c.txt", ".hidden", ".git/config", "b/ignored"]).unwrap();
        std::fs::write(fixture.path().join(".gitignore"), "ignored").unwrap();

        let actual = visited(fixture.path().to_path_buf()).await.unwrap();

        let mut expected = Walker::max_all()
            .hidden(true)
            .cwd(fixture.path().to_path_buf())
            .get()
            .await
            .unwrap()
            .into_iter()
            .filter(|file| !file.is_dir())
            .map(|file| {
                (
                    fixture.path().join(&file.path),
                    file.path.replace('\\', "/"),
                )
            })
            .collect::<Vec<_>>();
        expected.sort();
        assert_eq!(expected.len(), 2);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_visits_a_named_file_that_is_hidden() {
        let fixture = fixture_files(&[".hidden"]).unwrap();
        let path = fixture.path().join(".hidden");

        let actual = visited(path.clone()).await.unwrap();

        let expected = vec![(path, ".hidden".to_string())];
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_follows_only_a_named_link() {
        let fixture = fixture_files(&["dir/a.txt"]).unwrap();
        let file = fixture.path().join("dir/a.txt");
        let link = fixture.path().join("dir/link");
        std::os::unix::fs::symlink(&file, &link).unwrap();

        let actual = (
            visited(link.clone()).await.unwrap(),
            visited(fixture.path().to_path_buf()).await.unwrap(),
        );

        let text = "dir/a.txt".to_string();
        let expected = (vec![(link, text.clone())], vec![(file, text)]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_dropped_visit_stops_within_a_file() {
        let fixture = fixture_files(&["a.txt"]).unwrap();
        let (started, has_started) = mpsc::channel();
        let (ended, has_ended) = mpsc::channel();
        let wait = Duration::from_secs(10);

        let visit = tokio::spawn(visit_files(fixture.path().to_path_buf(), move || {
            let (started, ended) = (started.clone(), ended.clone());
            move |_: &Path, content: &mut dyn Read| {
                // Reads again after the end, as if the file had no end
                while content.read(&mut [0; 1]).is_ok() {
                    started.send(()).ok()?;
                    std::thread::sleep(Duration::from_millis(1));
                }
                ended.send(()).ok()
            }
        }));
        let has_started = spawn_blocking(move || {
            has_started.recv_timeout(wait).unwrap();
            has_started
        })
        .await
        .unwrap();
        visit.abort();
        let actual = spawn_blocking(move || has_ended.recv_timeout(wait))
            .await
            .unwrap();
        drop(has_started);

        let expected = Ok(());
        assert_eq!(actual, expected);
    }
}
