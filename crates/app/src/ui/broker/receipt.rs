//! Keep acknowledgements local to this tab. A receipt references the bounded
//! history only, never a second payload or an unacknowledged write.
use super::*;

pub(super) struct Published {
    seq: u64,
    label: &'static str,
    stamp: String,
    until: Instant,
}
impl History {
    pub(super) fn published(&mut self, label: &'static str) {
        let Some(row) = self.rows.back_mut().filter(|r| r.out && r.seq == self.seq) else {
            return;
        };
        row.live_send = true;
        self.last_send = Some(Published {
            seq: row.seq,
            label,
            stamp: row.stamp(),
            until: Instant::now() + Duration::from_secs(8),
        });
        if self.paused.is_some() {
            self.revision += 1;
        }
    }

    fn locate_publish(&mut self, seq: u64) {
        let Some(row) = self.record(seq).filter(|r| r.live_send) else {
            return;
        };
        let clear_topic = !self.scope.matches(&row.msg.topic);
        let clear_text = !self.matches_text(row);
        let mode = row.detail_mode();
        // Only the explicit locate action may lift a conflicting filter.
        // Leave the publish draft, subscription and freeze boundary untouched.
        if clear_topic {
            self.before_isolation = None;
            self.scope = Topic::All;
        }
        if clear_text {
            self.search.clear();
        }
        if self.direction == Some(false) {
            self.direction = None;
        }
        self.find = None;
        self.select(seq, mode);
        self.locate = Some(seq);
    }

    pub(super) fn receipt(&mut self, ui: &mut Ui) -> bool {
        let Some(last) = &self.last_send else {
            return false;
        };
        let now = Instant::now();
        if now >= last.until {
            self.last_send = None;
            return false;
        }
        let seq = last.seq;
        let Some(row) = self.record(seq) else {
            self.last_send = None;
            return false;
        };
        ui.ctx()
            .request_repaint_after(last.until.saturating_duration_since(now));
        let filtered = !self.visible(row);
        ui.colored_label(success(ui), format!("{} · {}", l(last.label), last.stamp))
            .on_hover_text(&row.msg.topic);
        if filtered || self.position.detached() || self.selected.is_some() || self.find.is_some() {
            let label = if filtered {
                "清除筛选并查看"
            } else {
                "查看发送记录"
            };
            if secondary(ui, l(label)) {
                self.locate_publish(seq);
                self.last_send = None;
                ui.ctx().request_repaint();
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn msg(topic: &str) -> Message {
        Message {
            topic: topic.into(),
            body: b"payload".to_vec(),
            ..Default::default()
        }
    }
    #[test]
    fn frozen_view_excludes_incoming_and_imports_but_never_swallows_an_ack()
    -> Result<(), &'static str> {
        let mut w = Workspace::with_publish_template();
        w.history.paused = Some(0);
        w.history.push(msg("data"), false);
        w.history.push(msg("offline"), true);
        assert_eq!(w.history.revision, 0);
        w.pending = Some(Action::Publish(msg("command")));
        w.complete(Ok(Receipt::Sent));
        let receipt = w
            .history
            .last_send
            .as_ref()
            .ok_or("missing publish receipt")?;
        assert_eq!(receipt.label, "已发出 · QoS 0");
        assert_eq!(w.history.revision, 1);
        assert_eq!(w.history.counts(), [0, 1]);
        w.history.push(msg("other"), false);
        assert_eq!(w.history.revision, 1);
        assert_eq!(w.history.counts(), [0, 1]);
        w.history.clear_visible();
        assert_eq!(w.history.rows.len(), 3);
        w.history.paused = None;
        assert_eq!(w.history.counts(), [2, 1]);
        assert!(!w.history.rows.iter().any(|r| r.live_send));
        Ok(())
    }
    #[test]
    fn explicit_reveal_only_lifts_conflicts_and_never_redirects_the_publish_draft()
    -> Result<(), &'static str> {
        let mut w = Workspace::with_publish_template();
        w.focus_topic(Topic::Exact("other".into()));
        w.draft.topic = "pending".into();
        w.history.direction = Some(false);
        w.history.search = "payload".into();
        w.history.paused = Some(0);
        w.pending = Some(Action::Publish(msg("command")));
        w.complete(Ok(Receipt::Confirmed));
        w.history.push(msg("delivery"), false);
        assert!(w.history.rows.iter().all(|r| !w.history.visible(r)));
        let receipt = w
            .history
            .last_send
            .as_ref()
            .ok_or("missing publish receipt")?;
        assert_eq!(receipt.label, "服务器已确认");
        w.history.locate_publish(receipt.seq);
        assert_eq!(
            w.history.current().ok_or("missing located send")?.msg.topic,
            "command"
        );
        assert_eq!(w.history.search, "payload");
        assert_eq!(w.history.paused, Some(0));
        assert_eq!(w.history.counts(), [0, 1]);
        assert_eq!(w.draft.topic, "pending");
        w.history.paused = None;
        assert_eq!(w.history.counts(), [1, 1]);
        assert_eq!(w.history.seq, 2);
        Ok(())
    }
    #[test]
    fn no_phantom_send_on_failure_or_wrong_receipt() {
        for result in [Err(mqtt::PENDING), Ok(Receipt::Subscribed(0))] {
            let mut w = Workspace::with_publish_template();
            w.pending = Some(Action::Publish(msg("command")));
            w.complete(result);
            assert!(!w.error.is_empty());
            assert!(w.history.last_send.is_none() && w.history.rows.is_empty());
        }
    }
}
