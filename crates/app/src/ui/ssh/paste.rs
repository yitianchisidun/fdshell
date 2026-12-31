//! One reviewed paste belongs to one live terminal. The send channel owns
//! one packet, so keyboard events cannot interleave with its delimiters.
use super::*;
use zeroize::Zeroizing;
const MAX: usize = 64 * 1024;
const BUSY: &str = "终端忙或连接已断开，未发送。";
const INVALID: &str = "含控制字符或超过 64 KiB，请修改后再插入。";

fn valid(text: &str) -> bool {
    text.len() <= MAX
        && text
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t'))
}

pub(super) fn review(t: &mut Terminal, text: &str) {
    t.view.paste = Some(Zeroizing::new(if valid(text) {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        String::new()
    }));
    t.view.paste_error = (!valid(text)).then_some(INVALID);
    t.hints.reset();
}

fn prepare(text: &str, bracketed: bool) -> Option<Vec<u8>> {
    if !valid(text) || text.contains('\r') {
        return None;
    }
    let line = text.strip_suffix('\n').unwrap_or(text);
    if line.trim().is_empty() {
        return None;
    }
    if !line.contains(['\t', '\n']) && line.len() <= 4096 {
        return Some(line.as_bytes().to_vec());
    }
    bracketed.then(|| [b"\x1b[200~".as_slice(), text.as_bytes(), b"\x1b[201~"].concat())
}

pub(super) fn show(ui: &Ui, t: &mut Terminal, id: egui::Id, live: bool, enabled: bool) {
    let Some(mut text) = t.view.paste.take() else {
        return;
    };
    if !live {
        return;
    }
    let ctx = ui.ctx();
    let mut error = t.view.paste_error.take();
    let mut cancel = false;
    let mut insert = false;
    let mut editor_id = None;
    let mode = || {
        t.screen
            .try_lock()
            .is_ok_and(|p| p.screen().bracketed_paste())
    };
    let dialog = crate::ui::theme::dialog(ctx, id.with("paste")).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 60.).clamp(200., 510.));
        crate::ui::theme::dialog_heading(ui, l("检查粘贴内容"));
        ui.label(&t.paste_target);
        let rows = ((ctx.content_rect().height() - 270.) / 22.).clamp(2., 9.) as usize;
        let edit = crate::ui::form_lines(
            ui,
            egui::TextEdit::multiline(&mut *text)
                .font(egui::TextStyle::Monospace)
                .char_limit(MAX + 1),
            rows,
        );
        if edit.changed() {
            error = None;
        }
        editor_id = Some(edit.id);
        let line = text.strip_suffix('\n').unwrap_or(&text);
        let needs_mode = line.len() > 4096 || line.contains(['\n', '\t']);
        let ready = !needs_mode || mode();
        let mut info = format!(
            "{} {} · {} B",
            text.split('\n').count(),
            l("行"),
            text.len()
        );
        if text.contains('\t') {
            info.push_str(" · Tab");
        }
        if text.ends_with('\n') {
            info.push_str(" · LF");
        }
        ui.label(info);
        if let Some(e) = error.or_else(|| (!valid(&text)).then_some(INVALID)) {
            ui.colored_label(ui.visuals().error_fg_color, l(e));
        } else if !ready {
            ui.label(l(if t.local {
                "本地终端未启用括号粘贴。可改为短单行或复制内容。"
            } else {
                "远端未启用括号粘贴。可改为短单行或复制内容。"
            }));
        } else if needs_mode {
            ui.label(l(if t.local {
                "将按本地终端粘贴模式插入，请核对内容与目标。"
            } else {
                "将按远端粘贴模式插入，请核对内容与目标。"
            }));
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if secondary(ui, l("复制")) {
                ctx.copy_text(text.to_string());
            }
            cancel = secondary(ui, l("取消"));
            insert = ui
                .add_enabled_ui(
                    enabled && ready && valid(&text) && !text.trim().is_empty(),
                    |ui| {
                        primary(
                            ui,
                            if !needs_mode && text.ends_with('\n') {
                                l("去掉末尾换行并插入")
                            } else {
                                l("插入")
                            },
                        )
                    },
                )
                .inner;
        });
    });
    let erase = || {
        if let Some(id) = editor_id {
            ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id));
        }
    };
    if insert && let Some(packet) = prepare(&text, mode()) {
        if t.send_paste(packet) {
            erase();
            t.view.resume();
            t.view.return_live = true;
            t.focus = true;
            return;
        }
        error = Some(BUSY);
    }
    if cancel || crate::ui::theme::cancel_edit(&dialog) {
        erase();
        t.focus = true;
    } else {
        t.view.paste = Some(text);
        t.view.paste_error = error;
    }
}

#[test]
fn reviewed_paste_never_appends_enter_or_injects_delimiters() {
    assert_eq!(
        prepare("echo 你好\n", false),
        Some("echo 你好".as_bytes().to_vec())
    );
    assert_eq!(prepare("a\nb", false), None);
    assert_eq!(
        prepare("a\nb", true),
        Some(b"\x1b[200~a\nb\x1b[201~".to_vec())
    );
    for text in ["\n", "a\tb", "\u{1b}[201~", "a\rb", "\0"] {
        assert_eq!(prepare(text, false), None);
    }
    assert_eq!(prepare("a\x1b[201~b", true), None);
    assert_eq!(prepare(&"x".repeat(MAX + 1), true), None);
    assert_eq!(
        prepare(&"x".repeat(MAX), true).map(|b| b.len()),
        Some(MAX + 12)
    );
}
