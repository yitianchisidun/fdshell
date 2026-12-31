//! Per-profile Windows OpenSSH choices. A key is always a local path.
use super::{Check, Profile, Ui, l};
use crate::files::picker::Pick;
use crate::model::{SSH_KEY_PATH, SshAuth, SshSettings};
use crate::ui::theme::{self, Caption as _};

impl Check {
    pub(in crate::ui) fn ssh_method(&mut self, ui: &mut Ui, p: &mut Profile) -> bool {
        let current = match p.ssh_settings().auth {
            SshAuth::Auto => 0,
            SshAuth::IdentityFile(_) => 1,
            SshAuth::Agent => 2,
        };
        let mut choice = current;
        ui.label(l("认证方式"));
        theme::segments(
            ui,
            &mut choice,
            &[l("密码或默认密钥"), l("私钥文件"), "ssh-agent"],
        );
        ui.add_space(6.);
        if choice == current {
            return false;
        }
        // Ignore a late result from a dialog opened for an earlier choice.
        self.file_picker = None;
        self.destination = Default::default();
        self.preview = None;
        let _ = p.set_password("");
        let settings = p.ssh.get_or_insert_with(|| Box::new(SshSettings::DEFAULT));
        settings.auth = match choice {
            1 => SshAuth::IdentityFile(String::new()),
            2 => SshAuth::Agent,
            _ => SshAuth::Auto,
        };
        true
    }

    pub(in crate::ui) fn ssh_identity(&mut self, ui: &mut Ui, p: &mut Profile) {
        match p.ssh.as_mut().map(|s| &mut s.auth) {
            Some(SshAuth::IdentityFile(path)) => {
                self.poll_file(path, SSH_KEY_PATH);
                ui.horizontal(|ui| ui.label(l("SSH 私钥文件")));
                self.file_field(ui, path, Pick::SshIdentity, "id_ed25519");
            }
            Some(SshAuth::Agent) => {
                ui.label("Windows OpenSSH");
                ui.caption(l("请先用 ssh-add 加载密钥。"));
            }
            _ => {}
        }
    }

    pub(in crate::ui) fn ssh_timing(&mut self, ui: &mut Ui, p: &mut Profile, old: &Profile) {
        if let Some(settings) = p.ssh.as_mut()
            && let SshAuth::IdentityFile(path) = &mut settings.auth
        {
            if old.host != p.host || old.port != p.port || old.user != p.user {
                self.file_picker = None;
                path.clear();
            }
            ui.caption(l("仅保存路径。加密私钥请改用 ssh-agent。"));
        }
        ui.add_space(9.);
        let mut timeout = p.ssh_settings().connect_timeout;
        let mut keepalive = p.ssh_settings().keepalive;
        ui.columns(2, |c| {
            c[0].label(l("连接超时"));
            let width = c[0].available_width();
            theme::seconds(&mut c[0], &mut timeout, SshSettings::TIMEOUT, width);
            c[1].label(l("保活间隔"));
            let width = c[1].available_width();
            theme::seconds(&mut c[1], &mut keepalive, SshSettings::KEEPALIVE, width);
        });
        ui.caption(l("保活间隔设为 0 可关闭。"));
        if timeout != p.ssh_settings().connect_timeout || keepalive != p.ssh_settings().keepalive {
            let settings = p.ssh.get_or_insert_with(|| Box::new(SshSettings::DEFAULT));
            settings.connect_timeout = timeout;
            settings.keepalive = keepalive;
        }
        if p.ssh.as_deref() == Some(&SshSettings::DEFAULT) {
            p.ssh = None;
        }
    }
}

#[test]
fn changing_method_revokes_password_and_discards_late_key_selection()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::Desktop;
    use crate::ui::ops_lab::{click, frame, scene};
    use tokio::sync::oneshot;
    let ctx = scene();
    theme::reduce_motion(&ctx, true);
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    let mut p = Profile::new("ssh");
    p.host = "localhost".into();
    p.user = "demo".into();
    p.name = "local".into();
    p.set_password("synthetic-login")?;
    let id = app.book.put(p).ok_or("profile")?;
    app.draft = app.profile(id).cloned();
    app.shell.remember = true;
    app.draft_secret.push_str("synthetic-edit");
    let draw = |ui: &mut Ui, app: &mut Desktop| {
        ui.set_width(504.);
        app.form(ui);
    };
    click(&ctx, l("私钥文件"), |ui| draw(ui, &mut app))?;
    let draft = app.draft.as_ref().ok_or("draft")?;
    assert_eq!(draft.validation_error(), Some(SSH_KEY_PATH));
    assert!(!draft.has_password() && !app.shell.remember && app.draft_secret.is_empty());
    let (tx, rx) = oneshot::channel();
    app.check.file_picker = Some(rx);
    tx.send(Some(vec![r"C:\密钥\demo".into()]))
        .map_err(|_| "picker")?;
    frame(&ctx, vec![], |ui| draw(ui, &mut app));
    assert!(app.draft.as_ref().is_some_and(Profile::valid));
    let (tx, rx) = oneshot::channel();
    app.check.file_picker = Some(rx);
    click(&ctx, "ssh-agent", |ui| draw(ui, &mut app))?;
    assert!(tx.send(Some(vec![r"C:\stale".into()])).is_err());
    let draft = app.draft.as_ref().ok_or("draft")?;
    assert!(draft.ssh_settings().auth == SshAuth::Agent && draft.password()?.is_empty());
    app.cancel_profile();
    assert!(app.profile(id).is_some_and(Profile::has_password));
    Ok(())
}
