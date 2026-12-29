//! Per-pipe scheduling. No detached tasks: dropping a session drops every
//! pending future, including its authorization receiver and audit guard.
use serde_json::Value;
use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    pin::Pin,
    task::Poll,
};

const ACTIVE: usize = 6;
const WAITING: usize = 16;
const LISTENERS: usize = 3;

#[derive(Default, PartialEq)]
enum Lane {
    // Session, handshake and discovery never wait for a remote operation.
    #[default]
    Local,
    // Do not reorder ordinary operations (in particular writes) on one target.
    Operation,
    // Waiting for a message must not prevent publishing on the same target.
    Listen,
}

#[derive(Default)]
pub(super) struct Frame {
    id: Option<Value>,
    tool: bool,
    lane: Lane,
    target: Option<u64>,
    pub(super) cancel: Option<Value>,
    pub(super) used: bool,
}

fn valid_id(id: &Value) -> bool {
    id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 128)
}

impl Frame {
    pub(super) fn parse(line: &[u8]) -> Self {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return Self::default();
        };
        if v["jsonrpc"] != "2.0" || !v["method"].is_string() {
            return Self::default();
        }
        let params = &v["params"];
        if v["method"] == "notifications/cancelled"
            && v.get("id").is_none()
            && params.get("reason").is_none_or(Value::is_string)
            && valid_id(&params["requestId"])
        {
            return Self {
                cancel: Some(params["requestId"].clone()),
                ..Self::default()
            };
        }
        let id = valid_id(&v["id"]).then(|| v["id"].clone());
        let tool = v["method"] == "tools/call" && id.is_some();
        let name = params["name"].as_str().unwrap_or_default();
        let used = tool && name != "fdshell_status"
            || (v["method"] == "resources/read"
                && params["uri"] == "fdshell://session/summary"
                && id.is_some());
        // Only a scheduling key. Every request still resolves the full handle,
        // session, revision, target, arguments and permission in operation.rs.
        let target = params["arguments"]["connectionId"]
            .as_str()
            .and_then(|handle| handle.rsplit('.').next()?.parse().ok());
        let lane = match name {
            _ if !tool => Lane::Local,
            "fdshell_status" | "fdshell_connections" => Lane::Local,
            "fdshell_mqtt_subscribe"
            | "fdshell_mqtt_shared"
            | "fdshell_kafka_read"
            | "fdshell_rocketmq_read" => Lane::Listen,
            _ => Lane::Operation,
        };
        Self {
            id,
            tool,
            lane,
            target,
            cancel: None,
            used,
        }
    }
    #[cfg(test)]
    pub(super) fn cancellation(frame: &[u8]) -> Option<Value> {
        Self::parse(frame).cancel
    }
    #[cfg(test)]
    pub(super) fn tool_id(frame: &[u8]) -> Option<Value> {
        let f = Self::parse(frame);
        if f.tool { f.id } else { None }
    }
    fn matches_cancel(&self, id: &Value) -> bool {
        self.tool && self.id.as_ref() == Some(id)
    }
}

struct Active<F> {
    frame: Frame,
    task: Pin<Box<F>>,
}
pub(super) struct Dispatch<F> {
    active: Vec<Active<F>>,
    waiting: VecDeque<(Frame, Vec<u8>)>,
}
impl<F> Default for Dispatch<F> {
    fn default() -> Self {
        Self {
            active: Vec::new(),
            waiting: VecDeque::new(),
        }
    }
}

impl<F: Future<Output = Option<Vec<u8>>>> Dispatch<F> {
    pub(super) fn duplicate(&self, frame: &Frame) -> bool {
        frame.id.is_some()
            && (self.active.iter().any(|a| a.frame.id == frame.id)
                || self.waiting.iter().any(|(queued, _)| queued.id == frame.id))
    }

    pub(super) fn cancel(&mut self, id: &Value) {
        self.active.retain(|a| !a.frame.matches_cancel(id));
        self.waiting.retain(|(f, _)| !f.matches_cancel(id));
    }

    fn available(&self, frame: &Frame) -> bool {
        if self.active.len() >= ACTIVE {
            return false;
        }
        if frame.lane == Lane::Local {
            return true;
        }
        // Keep one slot available for local status even under saturation.
        if self
            .active
            .iter()
            .filter(|a| a.frame.lane != Lane::Local)
            .count()
            >= ACTIVE - 1
        {
            return false;
        }
        if frame.lane == Lane::Listen {
            return self
                .active
                .iter()
                .filter(|a| a.frame.lane == Lane::Listen)
                .count()
                < LISTENERS;
        }
        !self
            .active
            .iter()
            .any(|a| a.frame.lane == Lane::Operation && a.frame.target == frame.target)
    }

    pub(super) fn accepts(&self, frame: &Frame) -> bool {
        self.waiting.len() < WAITING || self.available(frame)
    }

    pub(super) fn push(
        &mut self,
        frame: Frame,
        bytes: Vec<u8>,
        handler: &mut impl FnMut(Vec<u8>) -> F,
    ) {
        if self.available(&frame) {
            self.active.push(Active {
                frame,
                task: Box::pin(handler(bytes)),
            });
        } else {
            self.waiting.push_back((frame, bytes));
        }
    }

    pub(super) fn start(&mut self, handler: &mut impl FnMut(Vec<u8>) -> F) {
        while let Some(i) = self
            .waiting
            .iter()
            .position(|(frame, _)| self.available(frame))
        {
            let Some((frame, bytes)) = self.waiting.remove(i) else {
                break;
            };
            self.active.push(Active {
                frame,
                task: Box::pin(handler(bytes)),
            });
        }
    }

    // Poll in arrival order so initialize/initialized and the synchronous
    // validation stage of each call run in wire order. A slow await yields to
    // other frames; each completed envelope carries its own original id.
    pub(super) async fn completed(&mut self) -> Option<Vec<u8>> {
        poll_fn(|ctx| {
            for i in 0..self.active.len() {
                if let Poll::Ready(reply) = self.active[i].task.as_mut().poll(ctx) {
                    self.active.remove(i);
                    return Poll::Ready(reply);
                }
            }
            Poll::Pending
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn frame(id: u32, name: &str, target: u32) -> Frame {
        Frame::parse(
            &serde_json::to_vec(&json!({
                "jsonrpc":"2.0","id":id,"method":"tools/call","params":{
                    "name":name,"arguments":{"connectionId":format!("7.1.{target}")}
                }
            }))
            .unwrap_or_default(),
        )
    }

    #[test]
    fn bounded_slots_keep_room_for_status_and_cancel_waiters_by_id() {
        let mut jobs = Dispatch::default();
        let mut received = vec![];
        let mut handler = |bytes: Vec<u8>| {
            received.push(bytes);
            std::future::pending()
        };
        for i in 0..3 {
            jobs.push(
                frame(i, "fdshell_mqtt_subscribe", 1),
                vec![i as u8],
                &mut handler,
            );
        }
        jobs.push(frame(3, "fdshell_mqtt_publish", 1), vec![3], &mut handler);
        jobs.push(frame(4, "fdshell_sql_inspect", 2), vec![4], &mut handler);
        assert_eq!(jobs.active.len(), ACTIVE - 1);
        for i in 0..WAITING {
            let call = frame(i as u32 + 5, "fdshell_mqtt_publish", 1);
            assert!(jobs.accepts(&call));
            jobs.push(call, vec![i as u8 + 5], &mut handler);
        }
        let excess = frame(600, "fdshell_mqtt_publish", 1);
        assert!(!jobs.accepts(&excess));
        assert!(jobs.duplicate(&frame(5, "fdshell_sql_inspect", 2)));
        assert!(jobs.duplicate(&frame(3, "fdshell_status", 0)));
        let status = frame(601, "fdshell_status", 0);
        assert!(jobs.accepts(&status));
        jobs.push(status, vec![42], &mut handler);
        assert_eq!(jobs.active.len(), ACTIVE);
        jobs.cancel(&json!("3"));
        assert_eq!(jobs.active.len(), ACTIVE);
        jobs.cancel(&json!(5));
        jobs.cancel(&json!(3));
        jobs.start(&mut handler);
        assert_eq!(jobs.waiting.len(), WAITING - 2);
        assert_eq!(
            received.into_iter().flatten().collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 42, 6]
        );
    }
}
