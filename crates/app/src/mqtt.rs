//! Typed MQTT operations, common to desktop, temporary probes and the gateway.
use crate::Profile;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::mpsc;
#[cfg(test)]
mod tests;
mod wire;
use wire::Link;
pub(crate) use wire::check_identity;
pub const MAX: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(9);
pub const LOST: &str = "MQTT 连接中断，请检查网络与协议。";
pub const DENIED: &str = "服务器拒绝了操作。";
pub const INVALID: &str = "请检查 MQTT 参数。";
pub const PENDING: &str = "未收到确认，请先核实结果。";
pub const TLS: &str = "请检查服务器证书和主机名。";
pub const AUTH: &str = "连接被拒绝，请检查客户端 ID 和凭据。";
pub(crate) const CONNECT_TIMEOUT: &str = "连接超时，请检查网络与防火墙。";
pub(crate) const UNAVAILABLE: &str = "MQTT 服务暂不可用或连接受限，请稍后再试。";
pub(crate) const VERSION: &str = "服务器不支持所选 MQTT 版本，请检查协议设置。";
pub type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub ca: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<crate::storage::ProtectedPassword>,
    #[serde(default)]
    pub presets: String,
    pub client: String,
    pub v5: bool,
    pub ws: bool,
    pub path: String,
    pub keep: u16,
    pub clean: bool,
    pub expiry: u32,
    pub reconnect: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            ca: String::new(),
            identity: None,
            presets: String::new(),
            client: String::new(),
            v5: true,
            ws: false,
            path: "/mqtt".into(),
            keep: 60,
            clean: true,
            expiry: 0,
            reconnect: true,
        }
    }
}
impl Settings {
    pub fn valid(&self) -> bool {
        self.keep >= 5
            && self.ca.len() <= 16384
            && (self.ca.is_empty()
                || (self.ca.trim().starts_with("-----BEGIN CERTIFICATE-----")
                    && !self.ca.contains("PRIVATE KEY")))
            && self.presets.len() <= 16384
            && self.presets.lines().count() <= 256
            && self.presets.lines().all(|s| s.is_empty() || topic(s, true))
            && self.client.len() <= 256
            && !self.client.chars().any(char::is_control)
            && (self.clean || !self.client.is_empty())
            && self.path.starts_with('/')
            && self.path.len() <= 512
            && self
                .path
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"#?\\@".contains(&b))
    }
}
pub fn topic(s: &str, filter: bool) -> bool {
    if s.is_empty() || s.len() > 65535 || s.chars().any(char::is_control) {
        return false;
    }
    if !filter {
        return rumqttc::valid_topic(s);
    }
    let f = if let Some(rest) = s.strip_prefix("$share/") {
        let Some((group, f)) = rest.split_once('/') else {
            return false;
        };
        if group.is_empty() || group.contains(['+', '#']) {
            return false;
        }
        f
    } else {
        s
    };
    !f.is_empty()
        && rumqttc::valid_filter(f)
        && f.split('/').all(|part| part == "+" || !part.contains('+'))
}
pub(crate) fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let digits = text.split_whitespace().collect::<String>();
    if !digits.is_ascii() || !digits.len().is_multiple_of(2) {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).ok())
        .collect()
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub topic: String,
    pub body: Vec<u8>,
    pub qos: u8,
    pub retain: bool,
    pub expiry: Option<u32>,
    pub response: String,
    pub correlation: Vec<u8>,
    pub content_type: String,
    pub properties: Vec<(String, String)>,
}
impl Message {
    pub fn valid(&self) -> bool {
        topic(&self.topic, false)
            && self.qos <= 2
            && self.body.len() <= MAX
            && (self.response.is_empty() || topic(&self.response, false))
            && self.correlation.len() <= 65535
            && self.content_type.len() < 1024
            && !self.content_type.contains('\0')
            && self.properties.len() <= 64
            && self
                .properties
                .iter()
                .all(|(k, v)| k.len() + v.len() < 1024 && !k.contains('\0') && !v.contains('\0'))
    }
    pub fn size(&self) -> usize {
        self.body.len()
            + self.topic.len()
            + self.response.len()
            + self.correlation.len()
            + self.content_type.len()
            + self
                .properties
                .iter()
                .map(|(k, v)| k.len() + v.len() + 48)
                .sum::<usize>()
    }
}
#[derive(Clone)]
pub enum Action {
    Subscribe(String, u8),
    Unsubscribe(String),
    Publish(Message),
}
impl Action {
    pub fn valid(&self, protected: bool) -> bool {
        match self {
            Self::Subscribe(s, q) => {
                *q <= 2 && topic(s, true) && !(protected && s.starts_with("$share/"))
            }
            Self::Unsubscribe(s) => topic(s, true),
            Self::Publish(m) => !protected && m.valid(),
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Receipt {
    Subscribed(u8),
    Removed,
    Sent,
    Confirmed,
}
pub enum Event {
    Ready,
    Message(Message),
    Done(Result<Receipt>),
    Error(&'static str),
}
enum Packet {
    Connected,
    Message(Message),
    Sent(u16),
    Ack(u16, Result<Receipt>),
    Disconnected,
    Other,
}
impl Link {
    async fn open(
        p: &Profile,
        secret: &str,
        temporary: bool,
        will: Option<&Message>,
    ) -> Result<Self> {
        let mut link = Self::new(p, secret, temporary, will)?;
        match tokio::time::timeout(TIMEOUT, link.next()).await {
            Ok(Ok(Packet::Connected)) => Ok(link),
            Err(_) => Err(CONNECT_TIMEOUT),
            Ok(Err(LOST) | Ok(_)) => Err(crate::queue::NETWORK),
            Ok(Err(e)) => Err(e),
        }
    }
    async fn close(&mut self) {
        self.disconnect();
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while !matches!(self.next().await, Err(_) | Ok(Packet::Disconnected)) {}
        })
        .await;
    }
}
pub async fn probe(p: &Profile, secret: &str) -> Result<()> {
    let mut link = Link::open(p, secret, true, None).await?;
    link.close().await;
    Ok(())
}
// Validate delivery independently of the broker, including the system topic rule.
pub(crate) fn accepts(filter: &str, name: &str) -> bool {
    if name.starts_with('$') && !filter.starts_with('$') {
        return false;
    }
    let mut levels = name.split('/');
    for part in filter.split('/') {
        if part == "#" {
            return true;
        }
        if !levels
            .next()
            .is_some_and(|level| part == "+" || part == level)
        {
            return false;
        }
    }
    levels.next().is_none()
}

/// One clean session per approved request. The future owns the socket, including on cancellation.
pub async fn once(
    p: &Profile,
    secret: &str,
    action: Action,
    confirm_topic: Option<&str>,
) -> Result<Option<Message>> {
    let filter = match &action {
        Action::Subscribe(f, _) => {
            if let Some(shared) = f.strip_prefix("$share/") {
                shared.split_once('/').ok_or(INVALID)?.1
            } else {
                f
            }
        }
        Action::Publish(m) => {
            let has_properties = m.expiry.is_some()
                || !m.content_type.is_empty()
                || !m.response.is_empty()
                || !m.correlation.is_empty()
                || !m.properties.is_empty();
            if confirm_topic != m.retain.then_some(m.topic.as_str())
                || (m.body.is_empty() && (!m.retain || m.qos == 0 || has_properties))
                || (!m.body.is_empty() && m.body.iter().all(u8::is_ascii_whitespace))
                || (has_properties && !p.mqtt.as_ref().is_some_and(|s| s.v5))
            {
                return Err(INVALID);
            }
            ""
        }
        Action::Unsubscribe(_) => return Err(INVALID),
    };
    if !p.mcp_endpoint() || p.driver != "mqtt" || !action.valid(p.mcp_protected()) {
        return Err(INVALID);
    }
    let mut link = Link::open(p, secret, true, None).await?;
    link.send(&action)?;
    // A quiet sample is valid only after the broker accepted SUBSCRIBE.
    // MQTT also permits a PUBLISH before SUBACK: hold it until confirmation.
    let mut subscribed = false;
    let result = tokio::time::timeout(Duration::from_secs(4), async {
        let mut early = None;
        let mut id = None;
        loop {
            // A transport error after send cannot establish whether a
            // publication was applied. Keep explicit broker ACKs separate.
            match link.next().await.map_err(|_| LOST)? {
                Packet::Sent(0) if matches!(&action, Action::Publish(m) if m.qos == 0) => {
                    return Ok(None);
                }
                Packet::Sent(n) => id = Some(n),
                Packet::Ack(n, result) if Some(n) == id => match (&action, result?) {
                    (Action::Subscribe(..), Receipt::Subscribed(_)) => {
                        subscribed = true;
                        if early.is_some() {
                            return Ok(early);
                        }
                    }
                    (Action::Publish(_), Receipt::Confirmed) => return Ok(None),
                    _ => return Err(INVALID),
                },
                Packet::Message(m) if !filter.is_empty() && accepts(filter, &m.topic) => {
                    if subscribed {
                        return Ok(Some(m));
                    }
                    early.get_or_insert(m);
                }
                _ => (),
            }
        }
    })
    .await
    .unwrap_or(if subscribed { Ok(None) } else { Err(PENDING) });
    link.close().await;
    result
}
pub struct Session {
    pub actions: mpsc::Sender<Action>,
    pub events: mpsc::Receiver<Event>,
    pub(crate) opening: crate::task::Opening,
}
pub fn start(
    runtime: &tokio::runtime::Runtime,
    p: Profile,
    password: zeroize::Zeroizing<String>,
    will: Option<Message>,
    wake: impl Fn() + Send + Sync + 'static,
) -> Session {
    let (actions, rx) = mpsc::channel(1);
    let (tx, events) = mpsc::channel(8);
    let opening = crate::task::Opening::start();
    let clock = opening.clone();
    runtime.spawn(async move {
        let opening = Link::open(&p, &password, false, will.as_ref());
        let connected = tokio::select! {
            _=tx.closed()=>return,
            result=opening=>result,
        };
        clock.finish(connected.is_ok());
        drop(password);
        let output = Output { tx, wake };
        let result = match connected {
            Ok(mut link) => {
                let result = run(&mut link, p.protect, rx, &output).await;
                link.close().await;
                result
            }
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            let _ = output.tx.send(Event::Error(e)).await;
            (output.wake)();
        }
    });
    Session {
        actions,
        events,
        opening,
    }
}

struct Output<F> {
    tx: mpsc::Sender<Event>,
    wake: F,
}
impl<F: Fn()> Output<F> {
    async fn notify(&self, event: Event) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(3), self.tx.send(event))
            .await
            .map_err(|_| "消息积压，已断开。")?
            .map_err(|_| LOST)?;
        (self.wake)();
        Ok(())
    }
}

// Serialize requests so a late ACK cannot be assigned to another UI action.
// A lost acknowledgement ends this generation. Never requeue a publish.
async fn run(
    link: &mut Link,
    protected: bool,
    mut rx: mpsc::Receiver<Action>,
    out: &Output<impl Fn()>,
) -> Result<()> {
    out.notify(Event::Ready).await?;
    let mut pending = None;
    let mut id = None;
    loop {
        tokio::select! {
            biased;
            _ = out.tx.closed() => return Ok(()),
            _ = tokio::time::sleep_until(pending.unwrap_or_else(tokio::time::Instant::now)), if pending.is_some() => return Err(PENDING),
            Some(action) = rx.recv(), if pending.is_none() => {
                if !action.valid(protected){
                    out.notify(Event::Done(Err(INVALID))).await?;
                    continue;
                }
                link.send(&action)?;
                pending=Some(tokio::time::Instant::now()+TIMEOUT);
            }
            event = link.next() => match event? {
                Packet::Message(m) => out.notify(Event::Message(m)).await?,
                Packet::Sent(0) if pending.is_some() => {
                    pending=None;
                    out.notify(Event::Done(Ok(Receipt::Sent))).await?;
                }
                Packet::Sent(n) if pending.is_some() => id=Some(n),
                Packet::Ack(n,result) if Some(n)==id => {
                    id=None;
                    pending=None;
                    out.notify(Event::Done(result)).await?;
                }
                _=>()
            }
        }
    }
}
