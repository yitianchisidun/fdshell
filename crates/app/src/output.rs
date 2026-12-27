//! Publish completed exports without replacing any existing destination.
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
pub(crate) struct Output(PathBuf);
impl Output {
    pub fn create(dest: &Path) -> io::Result<(Self, File)> {
        if dest.try_exists()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let nonce = getrandom::u64().map_err(|_| io::Error::other("temporary name"))?;
        let path = dest.with_file_name(format!(".fdshell-{nonce:016x}.part"));
        let file = File::create_new(&path)?;
        Ok((Self(path), file))
    }
    pub fn publish(mut self, dest: &Path) -> io::Result<()> {
        #[cfg(windows)]
        {
            let name = |p: &Path| {
                p.to_str()
                    .map(String::from)
                    .ok_or(io::ErrorKind::InvalidInput)
            };
            winsafe::MoveFile(&name(&self.0)?, &name(dest)?)
                .map_err(|_| io::Error::other("export publish"))?;
        }
        #[cfg(not(windows))]
        {
            fs::hard_link(&self.0, dest)?;
            fs::remove_file(&self.0)?;
        }
        self.0.clear();
        Ok(())
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_exports_never_claim_a_name_or_overwrite_a_late_file() -> io::Result<()> {
        let dest = std::env::temp_dir().join(format!(
            "fds-export-{:016x}.sql",
            getrandom::u64().map_err(|_| io::Error::other("random"))?
        ));
        let (out, file) = Output::create(&dest)?;
        let temp = out.0.clone();
        drop(file);
        assert!(!dest.exists());
        fs::write(&dest, b"existing")?;
        assert!(out.publish(&dest).is_err());
        assert_eq!(fs::read(&dest)?, b"existing");
        assert!(!temp.exists());
        fs::remove_file(dest)
    }
}
