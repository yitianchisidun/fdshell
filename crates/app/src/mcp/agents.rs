//! An Agent is a user-created pairing, independent of the client's config syntax.
//! Only the full verified public key can select its name. Never look up a grant by name.
use super::{Hub, PairedClient, consent::fingerprint, transport};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

pub(crate) type Identity = [u8; 32];
const MAX_AGENTS: usize = 64;
const MAX_RETIRED: usize = 4096;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Agent {
    pub name: String,
    pub client: PairedClient,
    pub key: Identity,
    sealed: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Directory {
    pub entries: Vec<Agent>,
    // Retain only the public key. Existing installations may have older, unregistered pairings.
    retired: BTreeSet<Identity>,
}
pub(crate) enum Change {
    Create(PairedClient, String),
    Rename(Identity, String),
    Remove(Identity),
}
impl PairedClient {
    pub(crate) const ALL: [Self; 6] = [
        Self::Codex,
        Self::WorkBuddy,
        Self::Claude,
        Self::Cursor,
        Self::VsCode,
        Self::Json,
    ];
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::WorkBuddy => "WorkBuddy",
            Self::Claude => "Claude Code",
            Self::Cursor => "Cursor",
            Self::VsCode => "VS Code",
            Self::Json => "通用 JSON",
        }
    }
    pub(super) fn config(self, sealed: Option<&str>) -> Option<String> {
        let base = Hub::config_for(&std::env::current_exe().ok()?, self == Self::Codex)?;
        if self == Self::Codex {
            let mut config = base;
            if let Some(secret) = sealed {
                config.push_str(&format!(
                    "\nenv = {{ {} = {} }}",
                    transport::PAIR_ENV,
                    serde_json::to_string(secret).ok()?
                ));
            }
            return Some(config);
        }
        let mut value: serde_json::Value = serde_json::from_str(&base).ok()?;
        let mut entry = value["mcpServers"]["fdshell"].take();
        if let Some(secret) = sealed {
            entry["env"] = serde_json::json!({(transport::PAIR_ENV):secret});
        }
        let servers = if self == Self::VsCode {
            entry["type"] = "stdio".into();
            "servers"
        } else {
            "mcpServers"
        };
        // WorkBuddy reports the server key as clientInfo.name. Aliases must never change this.
        let service = if self == Self::WorkBuddy {
            "fdshell-workbuddy"
        } else {
            "fdshell"
        };
        serde_json::to_string_pretty(&serde_json::json!({(servers):{(service):entry}})).ok()
    }
    pub(crate) fn ordinary(self) -> Option<String> {
        self.config(None)
    }
}
impl Agent {
    pub(crate) fn label(&self) -> String {
        fingerprint(&self.key)
    }
    pub(crate) fn config(&self) -> Option<String> {
        self.client.config(Some(&self.sealed))
    }
}
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s == s.trim()
        && s.chars().count() <= 24
        && s.chars()
            .all(|c| c.is_alphanumeric() || " -_.·()（）".contains(c))
}
impl Directory {
    pub(crate) fn accepts(&self, key: &Identity) -> bool {
        !self.retired.contains(key)
    }
    pub(crate) fn find(&self, key: &Identity) -> Option<&Agent> {
        self.entries.iter().find(|item| item.key == *key)
    }
    pub(crate) fn valid(&self) -> bool {
        let mut codes: BTreeSet<_> = self.retired.iter().map(|k| fingerprint(k)).collect();
        let mut names = BTreeSet::new();
        self.entries.len() <= MAX_AGENTS
            && self.retired.len() <= MAX_RETIRED
            && self.entries.iter().all(|a| {
                codes.insert(a.label())
                    && valid_name(&a.name)
                    && names.insert(a.name.to_lowercase())
                    && (1..=4096).contains(&a.sealed.len())
                    && a.sealed
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
    }
    pub(crate) fn check(&self, name: &str, editing: Option<Identity>) -> Result<(), &'static str> {
        if !valid_name(name.trim()) {
            return Err("名称限 1–24 个字，可用文字、数字、空格和常用分隔符。");
        }
        let folded = name.trim().to_lowercase();
        if self
            .entries
            .iter()
            .any(|a| Some(a.key) != editing && a.name.to_lowercase() == folded)
        {
            return Err("Agent 名称已存在");
        }
        if editing.is_none() && self.entries.len() >= MAX_AGENTS {
            return Err("已达到 Agent 数量上限");
        }
        Ok(())
    }
    pub(crate) fn update(&mut self, change: Change) -> Result<Option<Identity>, &'static str> {
        match change {
            Change::Create(client, name) => {
                self.check(&name, None)?;
                let (key, sealed) = (0..4)
                    .filter_map(|_| transport::new_pair())
                    .find(|(key, _)| {
                        let code = fingerprint(key);
                        !self.entries.iter().any(|a| a.label() == code)
                            && !self.retired.iter().any(|k| fingerprint(k) == code)
                    })
                    .ok_or("无法生成配对配置")?;
                self.entries.push(Agent {
                    client,
                    name: name.trim().into(),
                    key,
                    sealed,
                });
                Ok(Some(key))
            }
            Change::Rename(key, name) => {
                self.check(&name, Some(key))?;
                let agent = self
                    .entries
                    .iter_mut()
                    .find(|a| a.key == key)
                    .ok_or("Agent 不存在")?;
                agent.name = name.trim().into();
                Ok(Some(key))
            }
            Change::Remove(key) => {
                if self.find(&key).is_none() {
                    return Err("Agent 不存在");
                }
                if self.retired.len() >= MAX_RETIRED {
                    return Err("无法保存 Agent，请检查本机存储。");
                }
                self.entries.retain(|a| a.key != key);
                self.retired.insert(key);
                Ok(None)
            }
        }
    }
}

impl Hub {
    pub(crate) fn install_agents(&mut self, directory: Arc<Directory>) {
        // Publish the deny list before stopping existing peers, including unpolled sessions.
        self.access.pairings().install(directory.clone());
        for slot in &mut self.slots {
            let stop = slot.peer.lock().is_ok_and(|p| {
                if p.consent
                    .identity()
                    .or_else(|| p.proof.as_ref().map(|(k, _)| *k))
                    .is_some_and(|k| !directory.accepts(&k))
                {
                    p.consent.disconnect();
                    true
                } else {
                    false
                }
            });
            if stop {
                slot.stop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        mcp::consent::{Scope, Session},
        storage::Vault,
    };
    type Check = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn name_and_config_survive_restart_without_saving_grants() -> Check {
        let root = std::env::temp_dir().join(format!(
            "fdshell-agents-{:016x}",
            getrandom::u64().map_err(|_| "rng")?
        ));
        std::fs::create_dir(&root)?;
        let (vault, _) = Vault::test_store(root.clone())?;
        let mut data = vault.agents()?;
        let first = data
            .update(Change::Create(PairedClient::Codex, "开发助手".into()))?
            .ok_or("id")?;
        let agent = data.find(&first).ok_or("missing")?;
        let label = agent.label();
        let config = agent.config().ok_or("config")?;
        assert!(agent.config().is_some_and(|c| c == config));
        assert!(
            data.update(Change::Create(PairedClient::Json, " 开发助手 ".into()))
                .is_err()
        );
        assert!(data.check("spoof\nname", None).is_err());
        assert!(data.check("abc\u{202e}exe", None).is_err());
        assert!(data.check(&"a".repeat(25), None).is_err());
        data.update(Change::Rename(first, "项目开发".into()))?;
        let second = data
            .update(Change::Create(PairedClient::Codex, "运维助手".into()))?
            .ok_or("id")?;
        assert_ne!(label, data.find(&second).ok_or("second")?.label());
        assert!(
            data.update(Change::Rename(second, "项目开发".into()))
                .is_err()
        );
        vault.save_agents(&data)?;
        drop(vault);
        let file = root.join("agents.fds");
        let bytes = std::fs::read(&file)?;
        let raw = String::from_utf8_lossy(&bytes);
        assert!(!raw.contains("项目开发") && !raw.contains(&data.entries[0].sealed));
        let (vault, _) = Vault::test_store(root.clone())?;
        let mut loaded = vault.agents()?;
        let named = loaded.find(&first).ok_or("old")?;
        assert_eq!(named.label(), label);
        assert_eq!(named.name, "项目开发");
        assert!(named.config().is_some_and(|c| c == config));
        loaded.update(Change::Remove(first))?;
        let replacement = loaded
            .update(Change::Create(PairedClient::Codex, "项目开发".into()))?
            .ok_or("id")?;
        assert_ne!(loaded.find(&replacement).ok_or("new")?.label(), label);
        vault.save_agents(&loaded)?;
        let current = vault.agents()?;
        assert!(
            !current.accepts(&first) && current.accepts(&second) && current.accepts(&replacement)
        );
        assert!(
            !current
                .entries
                .iter()
                .any(|a| a.sealed == data.entries[0].sealed)
        );
        std::fs::write(&file, b"invalid")?;
        assert!(vault.agents().is_err());
        drop(vault);
        std::fs::remove_dir_all(&root)?;
        Ok(())
    }

    #[test]
    fn templates_keep_custom_labels_out_of_client_config() -> Check {
        for client in PairedClient::ALL {
            let mut data = Directory::default();
            data.update(Change::Create(client, "本机专用名称".into()))?;
            let a = &data.entries[0];
            let config = a.config().ok_or("paired")?;
            assert!(!config.contains(&a.name) && config.contains(&a.sealed));
            let ordinary = client.ordinary().ok_or("plain")?;
            assert!(!ordinary.contains(transport::PAIR_ENV));
            for text in [config, ordinary] {
                if client == PairedClient::Codex {
                    assert!(text.starts_with("[mcp_servers.fdshell]"));
                } else {
                    let doc: serde_json::Value = serde_json::from_str(&text)?;
                    let entry = &doc[if client == PairedClient::VsCode {
                        "servers"
                    } else {
                        "mcpServers"
                    }][if client == PairedClient::WorkBuddy {
                        "fdshell-workbuddy"
                    } else {
                        "fdshell"
                    }];
                    assert_eq!(entry["args"][0], "--mcp");
                    if client == PairedClient::VsCode {
                        assert_eq!(entry["type"], "stdio");
                    }
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn aliases_are_local_and_removal_revokes_only_their_pair() -> Check {
        let mut hub = Hub::default();
        let mut data = Directory::default();
        let mut p = crate::Profile::new("redis");
        p.id = 22;
        p.mcp_access = true;
        let ctx = eframe::egui::Context::default();
        let one = data
            .update(Change::Create(PairedClient::Codex, "开发".into()))?
            .ok_or("one")?;
        let two = data
            .update(Change::Create(PairedClient::Codex, "运维".into()))?
            .ok_or("two")?;
        hub.install_agents(Arc::new(data.clone()));
        let pairs = hub.access.pairings().clone();
        pairs.reset(Some(1));
        let mut permits = vec![];
        for (i, key) in [one, two].into_iter().enumerate() {
            let slot = &mut hub.slots[i];
            slot.attach_fixture("Codex", i as u64 + 1);
            let session = {
                let mut peer = slot.peer.lock().map_err(|_| "lock")?;
                let name = peer.client.clone();
                peer.consent.bind(key, &name, &pairs);
                peer.consent.clone()
            };
            let (grant, ()) = tokio::join!(biased; session.authorize(&p,1,Scope::Get,&ctx),async{
                assert!(session.pending().is_some_and(|q|session.remember_read(&q,15)));
            });
            permits.push(grant?.0);
        }
        assert_eq!(pairs.list().len(), 2);
        data.update(Change::Rename(one, "研发".into()))?;
        hub.install_agents(Arc::new(data.clone()));
        let mut restored = Session::default();
        restored.bind(one, "Codex #3", &pairs);
        assert_eq!(restored.agent_name().as_deref(), Some("研发"));
        let read = restored.authorize(&p, 1, Scope::Get, &ctx).await?.0;
        assert!(read.valid());
        data.update(Change::Remove(one))?;
        hub.install_agents(Arc::new(data));
        assert!(hub.slots[0].session().is_none() && hub.slots[1].session().is_some());
        assert!(!permits[0].valid() && !read.valid() && permits[1].valid());
        assert!(!pairs.accepts(&one) && pairs.accepts(&two));
        assert_eq!(pairs.list().len(), 1);
        hub.revoke();
        assert!(!pairs.accepts(&one));
        Ok(())
    }
}
