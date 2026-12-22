//! File suggestions use names only. A reference is ordinary draft text, not an upload.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use rumbo_client::wire::Item;
use tokio::sync::oneshot;

use crate::menu::Menu;

const LIMIT: usize = 20_000;

/// Keep one scan in flight and reuse its results while typing a reference.
pub(crate) struct Picker {
    root: PathBuf,
    scan: Option<oneshot::Receiver<Files>>,
    files: Option<Files>,
}

impl Picker {
    pub fn new(root: &str) -> Self {
        Self {
            root: root.into(),
            scan: None,
            files: None,
        }
    }

    pub fn loading(&self) -> bool {
        self.scan.is_some()
    }

    pub async fn ready(&mut self) {
        let Some(scan) = &mut self.scan else {
            return std::future::pending().await;
        };
        self.files = Some(scan.await.unwrap_or_else(|_| Files::incomplete()));
        self.scan = None;
    }

    pub fn clear(&mut self) {
        self.files = None;
    }

    pub fn suggest(&mut self, typed: &str, at: usize) -> (Option<Menu>, String) {
        if let Some(files) = &self.files {
            return files.suggest(typed, at);
        }

        if self.scan.is_none() {
            let root = self.root.clone();
            let (send, receive) = oneshot::channel();
            self.scan = Some(receive);
            let _ = std::thread::Builder::new().spawn(move || {
                let _ = send.send(Files::list(&root));
            });
        }

        (None, "Looking for project files…".to_owned())
    }
}

#[derive(Default)]
struct Files {
    names: Vec<String>,
    incomplete: bool,
}

impl Files {
    fn incomplete() -> Self {
        Self {
            incomplete: true,
            ..Self::default()
        }
    }

    fn list(root: &Path) -> Self {
        let mut files = Self::default();
        let mut dirs = VecDeque::from([root.to_owned()]);
        let mut visited = 0;

        while let Some(dir) = dirs.pop_front() {
            let Ok(entries) = dir.read_dir() else {
                files.incomplete = true;
                continue;
            };

            for entry in entries.flatten() {
                if visited == LIMIT {
                    files.incomplete = true;
                    dirs.clear();
                    break;
                }
                visited += 1;

                let name = entry.file_name();
                let (Some(name), Ok(kind)) = (name.to_str(), entry.file_type()) else {
                    continue;
                };
                if name.starts_with('.') || name.chars().any(char::is_control) {
                    continue;
                }

                let path = entry.path();
                if kind.is_dir() {
                    if !matches!(
                        name,
                        "node_modules" | "target" | "dist" | "build" | "__pycache__"
                    ) {
                        dirs.push_back(path);
                    }
                } else if kind.is_file()
                    && let Ok(relative) = path.strip_prefix(root)
                {
                    files.names.push(relative.to_string_lossy().into_owned());
                }
            }
        }

        files.names.sort();
        files
    }

    fn suggest(&self, typed: &str, at: usize) -> (Option<Menu>, String) {
        let items = self.names.iter().map(|name| Item {
            value: name.clone(),
            ..Item::default()
        });
        let menu = Menu::files(items, typed, at);
        let hint = match (&menu, self.incomplete) {
            (None, true) => "No match in partial list · type the path manually",
            (None, false) => "No matching files · type the path manually",
            (Some(_), true) => "Partial list · tab insert · esc close",
            (Some(_), false) => "Files · tab insert · esc close",
        };
        (menu, hint.to_owned())
    }
}

pub(crate) fn reference(text: &str) -> Option<(usize, &str)> {
    if text.trim_start().starts_with('/') {
        return None;
    }
    let last = text.rsplit(char::is_whitespace).next()?;
    let typed = last.strip_prefix('@')?;
    Some((text.len() - typed.len(), typed))
}
