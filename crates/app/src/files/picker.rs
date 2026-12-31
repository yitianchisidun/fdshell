//! A system dialog only returns local paths. It never receives a connection,
//! credential or remote path. The owning transfer can discard a late reply.
use super::Result;
use crate::egui;
use std::path::PathBuf;
use tokio::sync::{Semaphore, oneshot};

pub(crate) const FAILED: &str = "无法选择文件，请重试或拖入文件。";
pub(crate) const OPEN: &str = "请先关闭已打开的文件选择窗口。";
pub(crate) type Selection = oneshot::Receiver<Option<Vec<PathBuf>>>;

#[derive(Clone, Copy)]
pub(crate) enum Pick {
    Files,
    DockerFile,
    Wallpaper,
    SaveAs,
    BuildDir,
    Folder,
    Destination,
    Sql,
    Rows,
    Messages,
    ClientPem,
    DmKeystore,
    SshIdentity,
    Export(&'static str),
}
impl Pick {
    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "上传文件",
            Self::DockerFile => "选择文件",
            Self::Wallpaper => "选择壁纸",
            Self::SaveAs => "导出到新文件",
            Self::BuildDir => "构建目录",
            Self::Folder => "上传文件夹",
            Self::Destination => "选择下载目录",
            Self::Sql => "打开 SQL 文件",
            Self::Rows => "导入表数据",
            Self::Messages => "导入消息",
            Self::ClientPem => "选择客户端证书和私钥",
            Self::DmKeystore => "达梦密钥库",
            Self::SshIdentity => "SSH 私钥文件",
            Self::Export(_) => "导出到新文件",
        }
    }

    #[cfg(windows)]
    pub fn open(self, ctx: egui::Context) -> Result<Selection> {
        // A blocking COM dialog must not hold the UI thread or prevent the
        // async runtime from shutting down. The permit outlives a closed tab.
        static SLOT: Semaphore = Semaphore::const_new(1);
        let title = crate::locale::localize(self.label()).to_owned();
        let permit = SLOT.try_acquire().map_err(|_| OPEN)?;
        let (tx, rx) = oneshot::channel();
        std::thread::Builder::new()
            .name("file-picker".into())
            .spawn(move || {
                let dialog = rfd::FileDialog::new().set_title(title);
                let paths = match self {
                    Self::Wallpaper => dialog
                        .add_filter("PNG, JPEG, BMP", &["png", "jpg", "jpeg", "bmp"])
                        .pick_file()
                        .map(|p| vec![p]),
                    Self::DmKeystore => dialog
                        .add_filter("DM", &["keystore"])
                        .pick_file()
                        .map(|path| vec![path]),
                    Self::ClientPem => dialog
                        .add_filter("PEM", &["pem", "crt", "key", "cer"])
                        .pick_files(),
                    Self::Messages => dialog
                        .add_filter("MQTT", &["jsonl"])
                        .pick_file()
                        .map(|p| vec![p]),
                    Self::Rows => dialog
                        .add_filter("表数据", &["jsonl", "sql"])
                        .pick_file()
                        .map(|p| vec![p]),
                    Self::Sql => dialog
                        .add_filter("SQL", &["sql"])
                        .pick_file()
                        .map(|p| vec![p]),
                    Self::Export(ext) => dialog
                        .add_filter(ext, &[ext])
                        .set_file_name(format!("result.{ext}"))
                        .save_file()
                        .map(|p| vec![p]),
                    Self::Files => dialog.pick_files(),
                    Self::DockerFile | Self::SshIdentity => dialog.pick_file().map(|p| vec![p]),
                    Self::SaveAs => dialog.save_file().map(|p| vec![p]),
                    Self::BuildDir => dialog.pick_folder().map(|p| vec![p]),
                    Self::Folder => dialog.pick_folders(),
                    Self::Destination => dialog.pick_folder().map(|path| vec![path]),
                };
                drop(permit);
                if tx.send(paths).is_ok() {
                    ctx.request_repaint();
                }
            })
            .map_err(|_| FAILED)?;
        Ok(rx)
    }

    #[cfg(not(windows))]
    pub fn open(self, _: egui::Context) -> Result<Selection> {
        Err(FAILED)
    }
}
