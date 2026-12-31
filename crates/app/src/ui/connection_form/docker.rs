use super::*;
use crate::model::DockerTransport;

pub(super) fn transport(
    ui: &mut Ui,
    p: &mut Profile,
    profiles: &[Profile],
) -> Result<(), &'static str> {
    use DockerTransport::{Mtls, Pipe, Ssh};
    let previous = if p.docker_ssh() {
        2
    } else {
        usize::from(p.tls)
    };
    let mut mode = previous;
    theme::segments(ui, &mut mode, &[localize("本机管道"), "TCP · mTLS", "SSH"]);
    if previous != mode {
        p.reset_docker_transport([Pipe, Mtls, Ssh][mode]);
    }
    if p.docker_pipe() {
        ui.caption(p.docker_endpoint());
    }
    if !p.docker_ssh() {
        return Ok(());
    }
    ui.add_space(6.);
    let mut candidates = profiles
        .iter()
        .filter(|item| item.driver == "ssh")
        .peekable();
    let empty = candidates.peek().is_none();
    if !empty {
        let label = if p.host.is_empty() {
            localize("请选择已保存的 SSH 连接。").to_owned()
        } else {
            p.docker_endpoint()
        };
        let mut selected = None;
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::CONTROL;
            theme::combo("docker-ssh-source")
                .width(ui.available_width())
                .truncate()
                .selected_text(&label)
                .show_ui(ui, |ui| {
                    for source in candidates {
                        let text = format!("{} · {}@{}", source.name, source.user, source.target());
                        if theme::compact_option(ui, false, &text, None, true)
                            .on_hover_text(format!("{text}  ·  #{}", source.id))
                            .clicked()
                        {
                            selected = Some(source);
                        }
                    }
                })
                .response
                .on_hover_text(label);
        });
        if let Some(source) = selected
            && let Err(error) = p.use_docker_ssh(source)
        {
            // A failed rebind must not leave Test or Save targeting the prior host.
            p.reset_docker_transport(Ssh);
            return Err(error);
        }
    } else if p.host.is_empty() {
        ui.label(localize("请先创建 SSH 连接"));
        return Ok(());
    } else {
        ui.label(p.docker_endpoint());
    }
    if !p.host.is_empty() {
        use crate::model::SshAuth;
        let auth = match &p.ssh_settings().auth {
            SshAuth::Agent => "ssh-agent",
            SshAuth::IdentityFile(_) => localize("私钥文件"),
            SshAuth::Auto if p.has_password() => localize("密码"),
            SshAuth::Auto => localize("默认 SSH 密钥"),
        };
        ui.caption(format!("{} · {auth}", localize("认证方式")));
        if let Some(key) = p.ssh_pin.as_ref().and_then(|pin| pin.key()) {
            ui.caption(localize("已绑定主机指纹"));
            check::identity::fingerprint(ui, &key);
        }
    }
    ui.caption(localize(
        "SSH 配置和已保存的密码将单独保存到 Docker 连接，后续修改不会同步。",
    ));
    ui.caption(localize(
        "远端需安装 Docker CLI，且该账号可访问 Docker 套接字。",
    ));
    Ok(())
}

#[test]
fn docker_ssh_edit_does_not_cross_credentials_or_remember_previous_grants()
-> crate::ui::ops_lab::TestResult {
    use crate::ui::ops_lab::{click, frame, scene};
    let ctx = scene();
    theme::reduce_motion(&ctx, true);
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    for host in ["one", "two", "broken"] {
        let mut ssh = Profile::new("ssh");
        ssh.host = host.into();
        ssh.name = "lab".into();
        ssh.user = "dev".into();
        ssh.set_password(host)?;
        app.book.put(ssh).ok_or("save source")?;
    }
    // An obsolete binding must not silently reuse the previous host's login.
    let last = app.book.profiles.last_mut().ok_or("source")?;
    last.port = 2222;
    let mut old = Profile::new("docker");
    old.name = "saved".into();
    old.host = "remote".into();
    old.protect = false;
    old.mcp_access = true;
    old.set_password("certificate")?;
    app.book.put(old).ok_or("save engine")?;
    app.draft = app.book.profiles.last().cloned();
    let press = |app: &mut Desktop, label| {
        click(&ctx, label, |ui| {
            ui.set_width(504.);
            app.form(ui);
        })
    };
    press(&mut app, localize("本机管道"))?;
    let p = app.draft.as_ref().ok_or("pipe")?;
    assert!(p.docker_pipe() && !p.has_password() && p.protect && !p.mcp_access);
    press(&mut app, "SSH")?;
    press(&mut app, localize("请选择已保存的 SSH 连接。"))?;
    press(&mut app, "lab · dev@one:22")?;
    let p = app.draft.as_mut().ok_or("first")?;
    assert_eq!(p.password()?.as_str(), "one");
    p.protect = false;
    p.mcp_access = true;
    press(&mut app, "ssh://dev@one:22")?;
    press(&mut app, "lab · dev@two:22")?;
    let p = app.draft.as_ref().ok_or("second")?;
    assert!(p.protect && !p.mcp_access);
    assert_eq!(p.password()?.as_str(), "two");
    app.book.put(p.clone()).ok_or("save ssh engine")?;
    press(&mut app, "TCP · mTLS")?;
    frame(&ctx, vec![], |ui| app.form(ui));
    let p = app.draft.as_ref().ok_or("mTLS")?;
    assert!(p.tls && !p.docker_ssh() && !p.has_password() && p.password()?.is_empty());
    assert!(p.user.is_empty() && p.host.is_empty() && app.draft_secret.is_empty());
    press(&mut app, "SSH")?;
    press(&mut app, localize("请选择已保存的 SSH 连接。"))?;
    press(&mut app, "lab · dev@one:22")?;
    press(&mut app, "ssh://dev@one:22")?;
    press(&mut app, "lab · dev@broken:2222")?;
    let p = app.draft.as_ref().ok_or("failed rebind")?;
    assert!(p.host.is_empty() && !p.has_password() && !app.notice.is_empty());
    Ok(())
}

#[test]
fn docker_ssh_form_requires_an_explicit_source_and_discards_the_old_secret()
-> crate::ui::ops_lab::TestResult {
    use crate::ui::ops_lab::{click, scene};
    for (width, appearance) in [(312., egui::Theme::Dark), (504., egui::Theme::Light)] {
        let ctx = scene();
        ctx.set_theme(appearance);
        theme::reduce_motion(&ctx, true);
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut ssh = Profile::new("ssh");
        ssh.host = "remote.test".into();
        ssh.user = "lab".into();
        ssh.name = "source".into();
        ssh.set_password("fixture")?;
        app.book.put(ssh).ok_or("save SSH")?;
        app.draft = Some(Profile::new("docker"));
        app.draft_secret.push_str("old-pem");
        let press = |app: &mut Desktop, label| {
            click(&ctx, label, |ui| {
                ui.set_width(width);
                app.form(ui);
            })
        };
        press(&mut app, "SSH")?;
        assert!(app.draft_secret.is_empty());
        assert!(
            app.draft
                .as_ref()
                .is_some_and(|p| p.docker_ssh() && p.host.is_empty())
        );
        press(&mut app, localize("请选择已保存的 SSH 连接。"))?;
        press(&mut app, "source · lab@remote.test:22")?;
        assert!(app.shell.remember);
        assert_eq!(
            app.draft.as_ref().ok_or("draft")?.password()?.as_str(),
            "fixture"
        );
        press(&mut app, localize("本机管道"))?;
        let draft = app.draft.as_ref().ok_or("draft")?;
        assert!(draft.docker_pipe() && !draft.has_password() && !app.shell.remember);
        app.cancel_profile();
        assert_eq!(app.book.profiles[0].password()?.as_str(), "fixture");
    }
    Ok(())
}
