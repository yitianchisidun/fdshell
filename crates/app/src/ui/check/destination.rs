//! A draft may be reassigned only by an explicit choice for one exact endpoint.
//! No plaintext lives in this state. Reverting a change restores the original binding.
use super::{Profile, egui, l};

#[derive(Default)]
pub(in crate::ui) struct Destination {
    auxiliary: Option<Box<Profile>>,
    typed_at: Option<String>,
    approved: Option<String>,
}

impl Destination {
    // Preserve an encrypted copy only while editing the port. A different
    // host, trust store or account still requires reselecting client identity.
    pub(in crate::ui) fn stage_auxiliary(&mut self, old: &Profile, p: &Profile) {
        if self.auxiliary.is_none()
            && old.port != p.port
            && old.tls
            && (old.has_dm_store_pass()
                || old.mqtt.as_ref().is_some_and(|m| m.identity.is_some()) && old.identity_valid())
        {
            self.auxiliary = Some(Box::new(old.clone()));
        }
        if let Some(source) = &self.auxiliary {
            let mut current = p.clone();
            current.port = source.port;
            if !p.tls || current.credential_target() != source.credential_target() {
                self.auxiliary = None;
            }
        }
    }

    pub(in crate::ui) fn store_hint(&self) -> bool {
        self.auxiliary.is_some()
    }

    pub(in crate::ui) fn restore_auxiliary(
        &mut self,
        ui: &mut egui::Ui,
        p: &mut Profile,
        notice: &mut String,
    ) -> bool {
        let Some(old) = self.auxiliary.as_ref() else {
            return false;
        };
        if p.has_dm_store_pass()
            || p.mqtt.as_ref().is_some_and(|m| m.identity.is_some()) && p.identity_valid()
        {
            self.auxiliary = None;
            return false;
        }
        let label = if p.driver == "dm" {
            "在新端口沿用密钥库密码"
        } else {
            "在新端口沿用客户端证书"
        };
        if p.port != old.port && !super::super::secondary(ui, l(label)) {
            if p.driver == "mqtt" && super::super::secondary(ui, l("移除客户端证书")) {
                self.auxiliary = None;
                return false;
            }
            return true;
        }
        let result = if p.driver == "dm" {
            old.dm_store_pass()
                .and_then(|pass| p.set_dm_store_pass(&pass))
        } else {
            old.identity()
                .and_then(|pem| p.set_identity(&pem.ok_or(crate::mqtt::INVALID)?))
        };
        if let Err(e) = result {
            *notice = e.into();
            return true;
        }
        self.auxiliary = None;
        false
    }
    pub(in crate::ui) fn edited(&mut self, p: &Profile, saved: Option<&Profile>, empty: bool) {
        if empty {
            self.typed_at = None;
            self.approved = None;
        } else if self.typed_at.is_none() {
            self.typed_at = Some(saved.unwrap_or(p).credential_target());
        }
    }

    // Called after every field, including controls on secondary pages which
    // can change the transport or select a different default port.
    pub(in crate::ui) fn pending(
        &mut self,
        p: &mut Profile,
        saved: Option<&Profile>,
        remember: bool,
    ) -> bool {
        if let Some(target) = &self.approved {
            if *target == p.credential_target() {
                return false;
            }
            self.approved = None;
        }
        if let Some(old) = saved
            && !p.has_password()
        {
            p.restore_credential(old);
        }
        if let Some(origin) = &self.typed_at {
            return *origin != p.credential_target();
        }
        remember && saved.is_some_and(|old| old.credential_target() != p.credential_target())
    }

    pub(in crate::ui) fn authorize(
        &mut self,
        p: &mut Profile,
        saved: Option<&Profile>,
        yes: bool,
    ) -> Result<(), &'static str> {
        if yes {
            if self.typed_at.is_none()
                && let Some(old) = saved
            {
                p.set_password(&old.password()?)?;
            }
            self.approved = Some(p.credential_target());
        } else {
            if let Some(old) = saved {
                p.restore_credential(old);
            }
            self.approved = None;
        }
        Ok(())
    }

    pub(in crate::ui) fn show(
        &mut self,
        ui: &mut egui::Ui,
        p: &mut Profile,
        saved: Option<&Profile>,
        remember: bool,
        notice: &mut String,
    ) {
        let pending = self.pending(p, saved, remember);
        if !pending && self.approved.is_none() {
            return;
        }
        let mut yes = !pending;
        let label = if p.driver == "docker" {
            "向新目标使用此客户端证书"
        } else if self.typed_at.is_some() {
            "向新目标发送当前密码"
        } else {
            "向新目标发送已保存的密码"
        };
        if super::super::theme::checkbox(ui, &mut yes, l(label)).changed()
            && let Err(e) = self.authorize(p, saved, yes)
        {
            *notice = e.into();
        }
    }
}

#[test]
fn passwords_follow_only_confirmed_endpoints() -> Result<(), &'static str> {
    for name in [
        "redis", "ssh", "postgres", "mysql", "dm", "mqtt", "kafka", "rocketmq", "rabbitmq",
        "docker",
    ] {
        let mut old = Profile::new(name);
        old.id = 1;
        old.host = "server.example".into();
        old.set_password("test-only")?;
        let mut p = old.clone();
        let mut dst = Destination::default();
        let stored = Some(&old);
        p.port = 0; // temporary empty port while replacing the old one
        assert!(dst.pending(&mut p, stored, true));
        assert!(p.password().is_err());
        p.port = old.port + 1;
        assert!(dst.pending(&mut p, stored, true));
        dst.authorize(&mut p, stored, true)?;
        assert!(!dst.pending(&mut p, stored, true));
        assert_eq!(p.password()?.as_str(), "test-only");
        dst.authorize(&mut p, stored, false)?;
        assert!(dst.pending(&mut p, stored, true));
        dst.authorize(&mut p, stored, true)?;
        p.port += 1;
        assert!(dst.pending(&mut p, stored, true));
        assert!(p.password().is_err());
        p.port = old.port;
        assert!(!dst.pending(&mut p, stored, true));
        assert_eq!(p.password()?.as_str(), "test-only");
        dst.edited(&p, stored, false);
        p.port += 1;
        assert!(dst.pending(&mut p, stored, false));
        dst.authorize(&mut p, stored, true)?;
        assert!(!dst.pending(&mut p, stored, true));
        p.host = "other.example".into();
        assert!(dst.pending(&mut p, stored, true));
        dst.edited(&p, None, true);
        assert!(!dst.pending(&mut p, stored, false));
        assert_eq!(old.password()?.as_str(), "test-only");
    }
    Ok(())
}

#[test]
fn editing_redis_port_keeps_the_mask_and_the_real_draft() -> crate::ui::ops_lab::TestResult {
    use crate::{
        Desktop,
        ui::{ops_lab::scene, test_frame::Capture},
    };
    use egui::{Event, Key, Modifiers};
    use std::path::PathBuf;
    let root = std::env::var_os("FDSHELL_TAB_MENU_DIR").map(PathBuf::from);
    let ctx = scene();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    let mut p = Profile::new("redis");
    p.host = "localhost".into();
    p.user = "default".into();
    p.name = "Redis".into();
    p.id = 1;
    p.set_password("dummy-secret")?;
    app.book.profiles.push(p.clone());
    app.draft = Some(p);
    app.shell.remember = true;
    let mut pos = egui::Pos2::ZERO;
    for i in 0..25 {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(552., 690.),
            )),
            time: Some(i as f64 * 0.24),
            focused: true,
            ..Default::default()
        };
        if matches!(i, 2 | 8 | 13 | 18) {
            input.events.push(Event::PointerMoved(pos));
        }
        if matches!(i, 3 | 4 | 9 | 10 | 14 | 15 | 19 | 20) {
            input.events.push(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: matches!(i, 3 | 9 | 14 | 19),
                modifiers: Default::default(),
            });
        }
        if matches!(i, 5 | 16 | 21) {
            input.events.push(Event::Key {
                key: Key::A,
                physical_key: None,
                modifiers: Modifiers::COMMAND,
                pressed: true,
                repeat: false,
            });
            input.events.push(Event::Text(
                match i {
                    5 => "6380",
                    16 => "draft-edited",
                    _ => "6381",
                }
                .into(),
            ));
        }
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(504.);
                app.form(ui);
            });
        });
        if let (Some(root), Some(cap)) = (&root, &mut cap) {
            let path = root.join(format!("redis-port-{i}.png"));
            cap.push(
                &ctx,
                &out,
                matches!(i, 7 | 11 | 23).then_some(path.as_path()),
            )?;
        }
        let find = |label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        let draft = app.draft.as_ref().ok_or("draft")?;
        assert!(find("dummy-secret").is_none() && find("draft-edited").is_none());
        match i {
            1 => pos = find("6379").ok_or("port")?,
            7 => {
                assert_eq!(draft.port, 6380);
                assert!(!draft.has_password());
                assert!(find("••••••••").is_some());
                pos = find(l("向新目标发送已保存的密码")).ok_or("approval")?;
            }
            12 => {
                assert_eq!(draft.password()?.as_str(), "dummy-secret");
                pos = find("••••••••").ok_or("mask")?;
            }
            17 => {
                assert_eq!(app.draft_secret.as_str(), "draft-edited");
                pos = find("6380").ok_or("second port")?;
            }
            23 => {
                assert_eq!(draft.port, 6381);
                assert_eq!(app.draft_secret.as_str(), "draft-edited");
                assert!(find(l("向新目标发送当前密码")).is_some());
                assert!(!draft.has_password());
            }
            _ => {}
        }
    }
    app.cancel_profile();
    assert_eq!(app.book.profiles[0].password()?.as_str(), "dummy-secret");
    assert!(app.draft_secret.is_empty());
    Ok(())
}
