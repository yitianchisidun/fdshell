use super::*;
use crate::query::Document;
use std::collections::BTreeMap;
pub(crate) type Copies = BTreeMap<u64, Document>;
const CONTEXT: &[u8] = b"fdshell/sql/recovery/v1";
const LIMIT: usize = 8 << 20;
pub(crate) const FAILED: &str = "无法读写加密恢复草稿，原文件保留。";
impl Vault {
    pub(crate) fn recovery_reader(
        &self,
    ) -> impl FnOnce() -> Outcome<Copies> + Send + 'static + use<> {
        let root = self.root.clone();
        let key = self.key.clone();
        move || read(&root, &key)
    }
}
fn read(root: &std::path::Path, key: &Key) -> Outcome<Copies> {
    let path = root.join("sql-recovery.fds");
    let mut blob = vec![];
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Copies::new()),
        _ => return Err(FAILED),
    };
    f.take(LIMIT as u64 + 1)
        .read_to_end(&mut blob)
        .map_err(|_| FAILED)?;
    if blob.len() > LIMIT {
        return Err(FAILED);
    }
    let bytes = key.open(&blob, CONTEXT).map_err(|_| FAILED)?;
    let set: Copies = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
    if set.len() > 64 {
        return Err(FAILED);
    }
    Ok(set)
}
impl Vault {
    pub(crate) fn write_recovery(&self, docs: &Copies) -> Outcome<()> {
        let dest = self.root.join("sql-recovery.fds");
        if docs.is_empty() {
            return match fs::remove_file(dest) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(FAILED),
            };
        }
        if docs.len() > 64 || docs.values().map(|d| d.text.len()).sum::<usize>() > LIMIT {
            return Err(FAILED);
        }
        let bytes = Zeroizing::new(serde_json::to_vec(docs).map_err(|_| FAILED)?);
        let blob = self.key.seal(&bytes, CONTEXT).map_err(|_| FAILED)?;
        if blob.len() > LIMIT {
            return Err(FAILED);
        }
        let tmp = dest.with_extension(format!(
            "{:016x}.new",
            getrandom::u64().map_err(|_| FAILED)?
        ));
        let mut file = File::create_new(&tmp).map_err(|_| FAILED)?;
        let result = (|| {
            file.write_all(&blob)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, dest)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
            return Err(FAILED);
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
#[test]
fn recovery_is_encrypted_and_target_bound_without_auto_execution()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!(
        "fdshell-recovery-{}",
        getrandom::u64().map_err(|_| "random")?
    ));
    fs::create_dir(&dir)?;
    let (store, mut book) = Vault::test_store(dir.clone())?;
    store.save(&mut book)?;
    let mut p = crate::Profile::new("postgres");
    p.id = 11;
    p.host = "localhost".into();
    p.user = "fixture".into();
    p.database = "billing".into();
    let mut doc = Document::new(&p, None, "demo".into());
    doc.text = "SELECT 'draft-canary-value'".into();
    let copies = Copies::from([(1, doc.clone())]);
    store.write_recovery(&copies)?;
    drop(store);
    let (store, book) = Vault::test_store(dir.clone())?;
    assert!(book.queries.is_empty());
    let restored = store.recovery_reader()()?;
    assert_eq!(restored[&1].text, doc.text);
    assert!(restored[&1].matches(&p));
    p.port += 1;
    assert!(!restored[&1].belongs(&p));
    let file = dir.join("sql-recovery.fds");
    let mut data = fs::read(&file)?;
    assert!(!String::from_utf8_lossy(&data).contains("draft-canary"));
    data[3] ^= 1;
    fs::write(&file, data)?;
    assert!(store.recovery_reader()().is_err());
    store.write_recovery(&Copies::new())?;
    assert!(!file.exists());
    drop(store);
    for file in ["connections.fds", "writer.lock"] {
        fs::remove_file(dir.join(file))?;
    }
    fs::remove_dir(dir)?;
    Ok(())
}
