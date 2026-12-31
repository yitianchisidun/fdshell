//! One writer per local data directory. Never load or overwrite a damaged file.
use crate::model::Book;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
};
mod portable;
pub(crate) mod recovery;
pub(crate) mod topics;
pub(crate) use portable::Key;
use std::sync::Arc;
pub(crate) const LOCKED: &str = "输入主密码解锁";
#[cfg(windows)]
mod platform {
    use windows_dpapi::{Scope, decrypt_data, encrypt_data};
    pub fn open(data: &[u8], binding: Option<&[u8]>) -> Option<Vec<u8>> {
        decrypt_data(data, Scope::User, binding).ok()
    }
    pub fn seal(data: &[u8], binding: Option<&[u8]>) -> Option<Vec<u8>> {
        encrypt_data(data, Scope::User, binding).ok()
    }
}
#[cfg(not(windows))]
mod platform {
    pub fn open(_: &[u8], _: Option<&[u8]>) -> Option<Vec<u8>> {
        None
    }
    pub fn seal(_: &[u8], _: Option<&[u8]>) -> Option<Vec<u8>> {
        None
    }
}
use zeroize::Zeroizing;
const LIMIT: usize = 64 * 1024 * 1024;
const AGENTS: &[u8] = b"fdshell/agents/v1";
const HEADER: &[u8] = b"FDS1";
const FAILURE: &str = "无法保存，请检查本机磁盘空间与访问权限。";
const INVALID: &str = "无法解密或识别连接库，已停止写入。请检查 Windows 账户与备份。";
type Outcome<T> = Result<T, &'static str>;

const CREDENTIAL_ERROR: &str = "无法读取已保存的密码，请重新输入。";
const AUTO: &[u8; 4] = b"FDS3";
const VAULT_KEY: &[u8] = b"fdshell/book-key/FDS3";
const MAX_SECRET_BYTES: usize = 4096 * 4;
const BLOB_SIZE: std::ops::RangeInclusive<usize> = 1..=MAX_SECRET_BYTES + 4096;

/// The outer vault can be opened and searched without unsealing any passwords.
/// Both formats authenticate the profile binding. Only ciphertext is serialized.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProtectedPassword {
    binding: String,
    blob: Vec<u8>,
    #[serde(skip)]
    key: Option<Arc<Key>>,
}
impl PartialEq for ProtectedPassword {
    fn eq(&self, other: &Self) -> bool {
        self.binding == other.binding && self.blob == other.blob
    }
}
impl Eq for ProtectedPassword {}

impl ProtectedPassword {
    pub fn seal(binding: String, password: &str) -> Outcome<Self> {
        if password.is_empty() || password.len() > MAX_SECRET_BYTES || password.contains('\0') {
            return Err("密码长度或格式无效。");
        }
        let key = Arc::new(Key::temporary()?);
        let blob = key.seal(password.as_bytes(), binding.as_bytes())?;
        Ok(Self {
            binding,
            blob,
            key: Some(key),
        })
    }

    fn convert(&mut self, key: &Arc<Key>) -> Outcome<()> {
        if self.key.as_ref().is_some_and(|old| Arc::ptr_eq(old, key)) {
            return Ok(());
        }
        let secret = self.open(&self.binding)?;
        self.blob = key.seal(secret.as_bytes(), self.binding.as_bytes())?;
        self.key = Some(key.clone());
        Ok(())
    }

    pub fn bound_to(&self, binding: &str) -> bool {
        self.binding == binding && BLOB_SIZE.contains(&self.blob.len())
    }

    pub fn open(&self, binding: &str) -> Outcome<Zeroizing<String>> {
        if !self.bound_to(binding) {
            return Err(CREDENTIAL_ERROR);
        }
        let bytes = match &self.key {
            Some(key) => key
                .open(&self.blob, binding.as_bytes())
                .map_err(|_| CREDENTIAL_ERROR)?,
            None => Zeroizing::new(
                platform::open(&self.blob, Some(binding.as_bytes())).ok_or(CREDENTIAL_ERROR)?,
            ),
        };
        if bytes.is_empty() || bytes.len() > MAX_SECRET_BYTES || bytes.contains(&0) {
            return Err(CREDENTIAL_ERROR);
        }
        let password = std::str::from_utf8(&bytes).map_err(|_| CREDENTIAL_ERROR)?;
        Ok(Zeroizing::new(password.to_owned()))
    }
}

pub(crate) struct Vault {
    root: PathBuf,
    _lock: File,
    key: Arc<Key>,
    // None is reserved for existing FDS2 libraries, which always require the original password.
    envelope: Option<Vec<u8>>,
}
fn local_key() -> Outcome<(Arc<Key>, Option<Vec<u8>>)> {
    let (key, wrapped) = Key::generate(VAULT_KEY)?;
    let size = u16::try_from(wrapped.len()).map_err(|_| FAILURE)?;
    Ok((
        Arc::new(key),
        Some([AUTO.as_slice(), &size.to_le_bytes(), &wrapped].concat()),
    ))
}
impl Vault {
    pub fn audit_path(&self) -> PathBuf {
        self.root.join("mcp-audit.sqlite3")
    }
    #[cfg(test)]
    pub(crate) fn test_store(root: PathBuf) -> Outcome<(Self, Book)> {
        Self::open(root, None)
    }
    pub fn local(password: Option<&str>) -> Outcome<(Self, Book)> {
        let root = std::env::var_os("LOCALAPPDATA").ok_or(FAILURE)?;
        Self::open(PathBuf::from(root).join("fdshell"), password)
    }
    fn open(root: PathBuf, password: Option<&str>) -> Outcome<(Self, Book)> {
        fs::create_dir_all(&root).map_err(|_| FAILURE)?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("writer.lock"))
            .map_err(|_| FAILURE)?;
        lock.try_lock()
            .map_err(|_| "连接库正在使用，请切回已有的 fdshell 窗口。")?;
        let path = root.join("connections.fds");
        let (book, key, envelope) = match File::open(path) {
            Ok(file) => {
                let mut buf = Vec::new();
                file.take((LIMIT + 1) as u64)
                    .read_to_end(&mut buf)
                    .map_err(|_| INVALID)?;
                if buf.len() > LIMIT || buf.len() <= HEADER.len() {
                    return Err(INVALID);
                }
                let (bytes, key, envelope) = if buf.starts_with(portable::HEADER) {
                    let (key, plain) = Key::decode(&buf, password.ok_or(LOCKED)?)?;
                    (plain, Arc::new(key), None)
                } else if password.is_some() {
                    return Err(INVALID);
                } else if let Some(rest) = buf.strip_prefix(AUTO) {
                    let (len, rest) = rest.split_first_chunk::<2>().ok_or(INVALID)?;
                    let size = usize::from(u16::from_le_bytes(*len));
                    let wrapped = rest.get(..size).ok_or(INVALID)?;
                    let key = Key::restore(wrapped, VAULT_KEY).map_err(|_| INVALID)?;
                    let (header, body) = buf.split_at(6 + size);
                    let plain = key.open(body, header).map_err(|_| INVALID)?;
                    (plain, Arc::new(key), Some(header.to_vec()))
                } else if let Some(legacy) = buf.strip_prefix(HEADER) {
                    let plain = Zeroizing::new(platform::open(legacy, None).ok_or(INVALID)?);
                    let (key, envelope) = local_key()?;
                    (plain, key, envelope)
                } else {
                    return Err(INVALID);
                };
                let mut b: Book = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
                for profile in &mut b.profiles {
                    if !buf.starts_with(HEADER) {
                        if let Some(p) = profile.protected_mut() {
                            p.key = Some(key.clone());
                        }
                        if let Some(id) = profile.identity_mut() {
                            id.key = Some(key.clone());
                        }
                    }
                }
                if !b.valid() {
                    return Err(INVALID);
                }
                (b, key, envelope)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && password.is_none() => {
                let (key, envelope) = local_key()?;
                (Book::default(), key, envelope)
            }
            Err(_) => return Err(INVALID),
        };
        Ok((
            Self {
                root,
                _lock: lock,
                envelope,
                key,
            },
            book,
        ))
    }
    pub fn save(&self, book: &mut Book) -> Outcome<()> {
        if !book.valid() {
            return Err("连接资料无效或已达数量上限。");
        }
        for profile in &mut book.profiles {
            if let Some(id) = profile.identity_mut() {
                id.convert(&self.key)?;
            }
            if let Some(secret) = profile.protected_mut() {
                secret.convert(&self.key)?;
            }
        }
        let bytes = Zeroizing::new(serde_json::to_vec(book).map_err(|_| FAILURE)?);
        if bytes.len() > LIMIT {
            return Err("加密连接库空间不足，请将大型脚本另存为 SQL 文件。");
        }
        let blob = if let Some(header) = &self.envelope {
            let body = self.key.seal(&bytes, header)?;
            [header.as_slice(), &body].concat()
        } else {
            self.key.encode(&bytes)?
        };
        if blob.len() > LIMIT {
            return Err("加密连接库空间不足，请将大型脚本另存为 SQL 文件。");
        }
        self.replace("connections", &blob)
    }
    // Separate from portable connections and audit exports. Local pairings stay on this account.
    pub(crate) fn agents(&self) -> Outcome<crate::mcp::agents::Directory> {
        let file = match File::open(self.root.join("agents.fds")) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
            Err(_) => return Err(INVALID),
        };
        let mut bytes = Vec::new();
        const MAX: u64 = 1024 * 1024;
        file.take(MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        if bytes.len() as u64 > MAX {
            return Err(INVALID);
        }
        let data = Zeroizing::new(platform::open(&bytes, Some(AGENTS)).ok_or(INVALID)?);
        let directory: crate::mcp::agents::Directory =
            serde_json::from_slice(&data).map_err(|_| INVALID)?;
        directory.valid().then_some(directory).ok_or(INVALID)
    }
    pub(crate) fn save_agents(&self, directory: &crate::mcp::agents::Directory) -> Outcome<()> {
        if !directory.valid() {
            return Err(FAILURE);
        }
        let bytes = Zeroizing::new(serde_json::to_vec(directory).map_err(|_| FAILURE)?);
        let blob = platform::seal(&bytes, Some(AGENTS)).ok_or(FAILURE)?;
        if blob.len() > 1024 * 1024 {
            return Err(FAILURE);
        }
        self.replace("agents", &blob)
    }
    fn replace(&self, stem: &str, blob: &[u8]) -> Outcome<()> {
        let tmp = self.root.join(format!(
            "{stem}-{:016x}.new",
            getrandom::u64().map_err(|_| FAILURE)?
        ));
        let dest = self.root.join(format!("{stem}.fds"));
        let mut f = File::create_new(&tmp).map_err(|_| "无法创建临时文件，请检查连接目录。")?;
        let result = (|| {
            f.write_all(blob)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, dest)
        })();
        if result.is_err() {
            fs::remove_file(tmp).map_err(|_| "保存失败，请检查临时文件。")?;
            return Err(FAILURE);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Profile;
    #[test]
    fn credentials_reject_tampering_and_rebinding() -> Result<(), &'static str> {
        let mut sealed = ProtectedPassword::seal("first".into(), "synthetic")?;
        assert!(sealed.open("second").is_err());
        sealed.binding = "second".into();
        assert!(sealed.open("second").is_err());
        sealed.binding = "first".into();
        let mid = sealed.blob.len() / 2;
        sealed.blob[mid] ^= 1;
        assert!(sealed.open("first").is_err());
        assert!(
            ProtectedPassword::seal("first".into(), &"x".repeat(MAX_SECRET_BYTES + 1)).is_err()
        );
        Ok(())
    }

    #[test]
    fn private_atomic_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!(
            "fdshell-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::create_dir(&root)?;
        let (store, mut b) = Vault::open(root.clone(), None)?;
        assert!(Vault::open(root.clone(), None).is_err());
        let mut p = Profile::new("redis");
        p.name = "SYNTHETIC-CANARY".into();
        p.host = "localhost".into();
        p.set_password("synthetic-password")?;
        assert_eq!(b.put(p), Some(1));
        let mut p = Profile::new("mysql");
        p.host = "localhost".into();
        p.user = "demo".into();
        p.database = "sample".into();
        assert_eq!(b.put(p), Some(2));
        let mut doc = crate::query::Document::new(&b.profiles[1], None, "test".into());
        doc.text = "SELECT 'SQL-CANARY'".into();
        doc.commit(&mut b)?;
        let mut mqtt = Profile::new("mqtt");
        mqtt.host = "localhost".into();
        mqtt.set_identity("PEM-CANARY")?;
        let id = b.put(mqtt).ok_or("profile")?;
        b.duplicate(id, " copy").ok_or("duplicate")?;
        let mut dm = Profile::new("dm");
        dm.host = "localhost".into();
        dm.user = "demo".into();
        dm.dm_keystore = r"C:\test\.keystore".into();
        dm.set_dm_store_pass("DM-PASS-CANARY")?;
        dm.set_password("DM-LOGIN-CANARY")?;
        let id = b.put(dm).ok_or("dm")?;
        b.duplicate(id, " copy").ok_or("duplicate dm")?;
        store.save(&mut b)?;
        let stale = root.join("connections.new");
        fs::write(&stale, "interrupted")?;
        b.dark = Some(true);
        store.save(&mut b)?;
        assert_eq!(fs::read_to_string(&stale)?, "interrupted");
        fs::remove_file(stale)?;
        drop(store);
        let path = root.join("connections.fds");
        let mut blob = fs::read(&path)?;
        assert!(blob.starts_with(AUTO));
        assert!(!String::from_utf8_lossy(&blob).contains("SYNTHETIC-CANARY"));
        assert!(!String::from_utf8_lossy(&blob).contains("synthetic-password"));
        assert!(!String::from_utf8_lossy(&blob).contains("DM-PASS-CANARY"));
        assert!(!String::from_utf8_lossy(&blob).contains("DM-LOGIN-CANARY"));
        let (store, loaded) = Vault::open(root.clone(), None)?;
        assert_eq!(loaded.profiles[0].name, "SYNTHETIC-CANARY");
        assert!(!String::from_utf8_lossy(&blob).contains("SQL-CANARY"));
        assert_eq!(loaded.queries[0].text, doc.text);
        for dm in &loaded.profiles[4..6] {
            assert_eq!(dm.dm_store_pass()?.as_str(), "DM-PASS-CANARY");
            assert_eq!(dm.password()?.as_str(), "DM-LOGIN-CANARY");
        }
        let mut rebound = loaded.profiles[5].clone();
        rebound.id = loaded.profiles[4].id;
        assert!(rebound.dm_store_pass().is_err());
        for m in &loaded.profiles[2..4] {
            assert_eq!(m.identity()?.ok_or("identity")?.as_str(), "PEM-CANARY");
            let mut moved = m.clone();
            moved.host = "other".into();
            assert!(!moved.valid() && moved.identity().is_err());
        }
        assert!(loaded.queries[0].matches(&loaded.profiles[1]));
        assert_eq!(
            loaded.profiles[0].password()?.as_str(),
            "synthetic-password"
        );
        drop(store);
        let i = blob.len() / 2;
        blob[i] ^= 1;
        fs::write(&path, &blob)?;
        assert!(Vault::open(root.clone(), None).is_err());
        assert_eq!(fs::read(&path)?, blob);
        fs::remove_file(path)?;
        fs::remove_file(root.join("writer.lock"))?;
        fs::remove_dir(root)?;
        Ok(())
    }
}

#[test]
fn old_formats_remain_readable_and_keep_their_protection() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::model::Profile;
    let root = std::env::temp_dir().join(format!("fds-portable-{}", std::process::id()));
    fs::create_dir(&root)?;
    let path = root.join("connections.fds");
    let mut b = Book::default();
    let mut p = Profile::new("ssh");
    p.host = "localhost".into();
    p.user = "demo".into();
    p.set_password("synthetic-secret")?;
    b.put(p).ok_or("profile")?;
    let secret = b.profiles[0].protected_mut().ok_or("password")?;
    secret.blob =
        platform::seal(b"synthetic-secret", Some(secret.binding.as_bytes())).ok_or("seal")?;
    secret.key = None;
    let legacy = [
        HEADER,
        &platform::seal(&serde_json::to_vec(&b)?, None).ok_or("old")?,
    ]
    .concat();
    fs::write(&path, &legacy)?;
    let (store, mut b) = Vault::open(root.clone(), None)?;
    assert_eq!(fs::read(&path)?, legacy);
    assert_eq!(*b.profiles[0].password()?, "synthetic-secret");
    store.save(&mut b)?;
    drop(store);
    assert!(fs::read(&path)?.starts_with(AUTO));
    let (store, mut b) = Vault::open(root.clone(), None)?;
    assert_eq!(*b.profiles[0].password()?, "synthetic-secret");
    drop(store);
    let pw = "synthetic master testing";
    let key = Arc::new(Key::fresh(pw)?);
    b.profiles[0]
        .protected_mut()
        .ok_or("password")?
        .convert(&key)?;
    fs::write(&path, key.encode(&serde_json::to_vec(&b)?)?)?;
    let (store, mut b) = Vault::open(root.clone(), Some(pw))?;
    let first = fs::read(&path)?;
    assert!(first.starts_with(portable::HEADER));
    assert!(!String::from_utf8_lossy(&first).contains("synthetic"));
    assert_eq!(*b.profiles[0].password()?, "synthetic-secret");
    store.save(&mut b)?;
    let mut blob = fs::read(&path)?;
    assert_ne!(first, blob);
    drop(store);
    assert!(matches!(Vault::open(root.clone(), None), Err(LOCKED)));
    assert!(Vault::open(root.clone(), Some("wrong")).is_err());
    assert_eq!(fs::read(&path)?, blob);
    let (store, book) = Vault::open(root.clone(), Some(pw))?;
    assert!(store.envelope.is_none());
    assert_eq!(*book.profiles[0].password()?, "synthetic-secret");
    drop(store);
    blob[35] ^= 1;
    fs::write(&path, &blob)?;
    assert!(Vault::open(root.clone(), Some(pw)).is_err());
    assert_eq!(fs::read(&path)?, blob);
    fs::remove_file(path)?;
    fs::remove_file(root.join("writer.lock"))?;
    fs::remove_dir(root)?;
    Ok(())
}
