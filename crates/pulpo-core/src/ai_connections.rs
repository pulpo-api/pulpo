//! The AIs a person has, each with a name and its own key ("Claude · Company A",
//! "Gemini · Company B", "Ollama · personal"), and which one each collection uses.
//!
//! The list is the person's, not the collection's: it lives in their config folder. Which
//! connection a collection uses is personal too, so it goes to `.pulpo/ai.json` (never to
//! git). A collection without one makes the chat ask: it never borrows another
//! collection's AI, so one company's data does not reach another company's AI.

use crate::chat::Provider;
use crate::local::{ensure_local_dir, LOCAL_DIR};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const CONNECTIONS_FILE: &str = "ai-connections.json";
const WORKSPACE_FILE: &str = "ai.json";

/// One of the person's AIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConnection {
    pub id: String,
    /// What the person calls it, e.g. "Claude · Company A".
    pub name: String,
    /// Which preset of the app it started from (`ollama`, `anthropic`, `custom`…).
    #[serde(default)]
    pub preset: String,
    pub provider: Provider,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ConnectionsFile {
    version: u32,
    connections: Vec<AiConnection>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct WorkspaceFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    connection: Option<String>,
}

fn io_error(path: &Path, err: std::io::Error) -> String {
    format!("{}: {err}", path.display())
}

/// A new connection id.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// The person's connections, kept in `config_dir`.
pub fn load(config_dir: &Path) -> Vec<AiConnection> {
    fs::read_to_string(config_dir.join(CONNECTIONS_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<ConnectionsFile>(&text).ok())
        .map(|f| f.connections)
        .unwrap_or_default()
}

/// Saves the connections. Ids must be unique and names not empty.
pub fn save(config_dir: &Path, connections: &[AiConnection]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for c in connections {
        if c.id.trim().is_empty() || !seen.insert(c.id.as_str()) {
            return Err(format!("connection id `{}` is empty or repeated", c.id));
        }
        if c.name.trim().is_empty() {
            return Err("every AI connection needs a name".into());
        }
    }
    fs::create_dir_all(config_dir).map_err(|e| io_error(config_dir, e))?;
    let path = config_dir.join(CONNECTIONS_FILE);
    let file = ConnectionsFile {
        version: 1,
        connections: connections.to_vec(),
    };
    let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
    fs::write(&path, text + "\n").map_err(|e| io_error(&path, e))
}

fn workspace_path(root: &Path) -> PathBuf {
    root.join(LOCAL_DIR).join(WORKSPACE_FILE)
}

/// The connection this collection uses, if the person chose one.
pub fn for_workspace(root: &Path) -> Option<String> {
    fs::read_to_string(workspace_path(root))
        .ok()
        .and_then(|text| serde_json::from_str::<WorkspaceFile>(&text).ok())
        .and_then(|f| f.connection)
        .filter(|id| !id.trim().is_empty())
}

/// Sets (or clears, with `None`) the connection of this collection, in `.pulpo/` only.
pub fn set_for_workspace(root: &Path, id: Option<&str>) -> Result<(), String> {
    ensure_local_dir(root).map_err(|e| e.to_string())?;
    let path = workspace_path(root);
    let file = WorkspaceFile {
        connection: id.map(str::to_string).filter(|v| !v.trim().is_empty()),
    };
    let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
    fs::write(&path, text + "\n").map_err(|e| io_error(&path, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ProviderKind;

    fn claude(id: &str, name: &str) -> AiConnection {
        AiConnection {
            id: id.into(),
            name: name.into(),
            preset: "anthropic".into(),
            provider: Provider {
                kind: ProviderKind::Anthropic,
                base_url: "https://api.anthropic.com".into(),
                model: "claude-opus-5-5".into(),
                key_id: Some(id.into()),
            },
        }
    }

    #[test]
    fn two_accounts_of_the_same_provider_keep_two_keys() {
        let a = claude("a1", "Claude · Company A");
        let b = claude("b2", "Claude · Personal");
        assert_ne!(a.provider.key_name(), b.provider.key_name());
        assert_eq!(a.provider.key_name(), "ai-key:conn:a1");
    }

    #[test]
    fn a_provider_without_key_id_keeps_its_old_key_name() {
        let mut p = claude("x", "x").provider;
        p.key_id = None;
        assert_eq!(p.key_name(), "ai-key:anthropic:https://api.anthropic.com");
        // Older settings (no keyId) still read.
        let old: Provider = serde_json::from_str(
            r#"{"kind":"ollama","baseUrl":"http://localhost:11434","model":"qwen"}"#,
        )
        .unwrap();
        assert_eq!(old.key_id, None);
    }

    #[test]
    fn connections_round_trip_and_reject_bad_lists() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_empty());
        let list = vec![claude("a1", "Claude · A"), claude("b2", "Claude · B")];
        save(dir.path(), &list).unwrap();
        assert_eq!(load(dir.path()), list);
        assert!(save(dir.path(), &[claude("a1", "x"), claude("a1", "y")]).is_err());
        assert!(save(dir.path(), &[claude("a1", " ")]).is_err());
        assert!(!dir
            .path()
            .join(CONNECTIONS_FILE)
            .to_string_lossy()
            .contains(".pulpo"));
    }

    #[test]
    fn each_collection_remembers_its_own_ai_outside_git() {
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        assert_eq!(for_workspace(one.path()), None);
        set_for_workspace(one.path(), Some("a1")).unwrap();
        set_for_workspace(two.path(), Some("b2")).unwrap();
        assert_eq!(for_workspace(one.path()).as_deref(), Some("a1"));
        assert_eq!(for_workspace(two.path()).as_deref(), Some("b2"));
        assert!(
            one.path().join(".pulpo/.gitignore").is_file(),
            "never in git"
        );
        set_for_workspace(one.path(), None).unwrap();
        assert_eq!(for_workspace(one.path()), None);
    }
}
