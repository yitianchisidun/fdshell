//! Translate network events without leaking server strings, topics or secrets in errors.
use super::*;
use rumqttc::{self as v4, Outgoing, Transport, v5};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use v5::mqttbytes::{QoS as Q5, v5 as packet};

pub(super) enum Link {
    V4(v4::AsyncClient, Box<v4::EventLoop>),
    V5(v5::AsyncClient, Box<v5::EventLoop>),
    Closed,
}

// rustls handshake failures can be wrapped in io::Error and (for WSS)
// WebSocket errors. A reset/EOF alone is not proof of certificate failure.
fn transport_error(mut error: &(dyn std::error::Error + 'static)) -> &'static str {
    loop {
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::TimedOut {
                return CONNECT_TIMEOUT;
            }
            if let Some(cause) = io.get_ref() {
                error = cause;
                continue;
            }
        }
        if error.is::<rustls::Error>() {
            return crate::adapter::TLS_FAILED;
        }
        if error
            .downcast_ref::<v4::TlsError>()
            .is_some_and(|e| !matches!(e, v4::TlsError::Io(_)))
        {
            return crate::adapter::TLS_FAILED;
        }
        let Some(cause) = error.source() else {
            return LOST;
        };
        error = cause;
    }
}

fn error4(e: v4::ConnectionError) -> &'static str {
    use v4::{ConnectReturnCode as Code, ConnectionError as Error};
    match e {
        Error::ConnectionRefused(Code::RefusedProtocolVersion) => VERSION,
        Error::ConnectionRefused(Code::ServiceUnavailable) => UNAVAILABLE,
        Error::ConnectionRefused(
            Code::BadClientId | Code::BadUserNamePassword | Code::NotAuthorized,
        ) => AUTH,
        Error::NetworkTimeout => CONNECT_TIMEOUT,
        _ => transport_error(&e),
    }
}

fn error5(e: v5::ConnectionError) -> &'static str {
    use packet::ConnectReturnCode as Code;
    use v5::ConnectionError as Error;
    match e {
        Error::ConnectionRefused(
            Code::UnsupportedProtocolVersion | Code::RefusedProtocolVersion,
        ) => VERSION,
        Error::ConnectionRefused(
            Code::ServerUnavailable
            | Code::ServiceUnavailable
            | Code::ServerBusy
            | Code::QuotaExceeded
            | Code::ConnectionRateExceeded,
        ) => UNAVAILABLE,
        Error::ConnectionRefused(
            Code::BadClientId
            | Code::ClientIdentifierNotValid
            | Code::BadUserNamePassword
            | Code::NotAuthorized
            | Code::BadAuthenticationMethod
            | Code::Banned,
        ) => AUTH,
        Error::ConnectionRefused(_) => DENIED,
        Error::Timeout(_) => CONNECT_TIMEOUT,
        _ => transport_error(&e),
    }
}
fn identity(pem: &str) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let certs = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| TLS)?;
    let key = PrivateKeyDer::from_pem_slice(pem.as_bytes()).map_err(|_| TLS)?;
    Ok((certs, key))
}
pub(crate) fn check_identity(pem: &str) -> Result<()> {
    let (certs, key) = identity(pem)?;
    #[allow(deprecated)]
    let cert =
        rustls::sign::CertifiedKey::from_der(certs, key, &rustls::crypto::ring::default_provider())
            .map_err(|_| TLS)?;
    cert.keys_match().map_err(|_| TLS)
}
fn transport(tls: bool, ws: bool, ca: &str, pem: Option<&str>) -> Result<Transport> {
    if !tls {
        return Ok(if ws { Transport::Ws } else { Transport::Tcp });
    }
    let mut roots = rustls::RootCertStore::empty();
    if ca.is_empty() {
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    } else {
        for cert in CertificateDer::pem_slice_iter(ca.as_bytes()) {
            roots.add(cert.map_err(|_| TLS)?).map_err(|_| TLS)?;
        }
    }
    if roots.is_empty() {
        return Err(TLS);
    }
    // Windows GNU builds use ring for TLS 1.2/1.3, without the optional AWS-LC toolchain.
    #[allow(deprecated)]
    let config = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .map_err(|_| TLS)?
    .with_root_certificates(roots);
    let config = if let Some(pem) = pem {
        let (chain, key) = identity(pem)?;
        config.with_client_auth_cert(chain, key).map_err(|_| TLS)?
    } else {
        config.with_no_client_auth()
    };
    let tls = v4::TlsConfiguration::Rustls(config.into());
    Ok(if ws {
        Transport::Wss(tls)
    } else {
        Transport::Tls(tls)
    })
}
fn q4(q: u8) -> v4::QoS {
    match q {
        0 => v4::QoS::AtMostOnce,
        1 => v4::QoS::AtLeastOnce,
        _ => v4::QoS::ExactlyOnce,
    }
}
fn q5(q: u8) -> Q5 {
    match q {
        0 => Q5::AtMostOnce,
        1 => Q5::AtLeastOnce,
        _ => Q5::ExactlyOnce,
    }
}
impl Link {
    pub(super) fn new(
        p: &Profile,
        secret: &str,
        temporary: bool,
        will: Option<&Message>,
    ) -> Result<Self> {
        let s = p.mqtt.as_deref().ok_or(INVALID)?;
        if p.driver != "mqtt"
            || !p.valid()
            || secret.len() > 65535
            || (!secret.is_empty() && p.user.is_empty())
            || will.is_some_and(|m| temporary || p.protect || !m.valid() || m.body.len() > 65535)
        {
            return Err(INVALID);
        }
        let id = if temporary || s.client.is_empty() {
            format!("fd{:020}", getrandom::u64().map_err(|_| INVALID)?)
        } else {
            s.client.clone()
        };
        let keep = Duration::from_secs(s.keep.into());
        let address = if s.ws {
            format!(
                "{}://{}{}",
                if p.tls { "wss" } else { "ws" },
                p.target(),
                s.path
            )
        } else {
            p.host.clone()
        };
        let transport = transport(
            p.tls,
            s.ws,
            &s.ca,
            p.identity()?.as_ref().map(|id| id.as_str()),
        )?;
        let limit = MAX + 131072;
        Ok(if s.v5 {
            let mut opts = v5::MqttOptions::new(id, address, p.port);
            opts.set_transport(transport)
                .set_connection_timeout(TIMEOUT.as_secs())
                .set_keep_alive(keep)
                .set_clean_start(temporary || s.clean)
                .set_session_expiry_interval(Some(if temporary { 0 } else { s.expiry }))
                .set_max_packet_size(Some(limit as u32))
                .set_receive_maximum(Some(32))
                .set_outgoing_inflight_upper_limit(16);
            if !p.user.is_empty() {
                opts.set_credentials(&p.user, secret);
            }
            if let Some(m) = will {
                opts.set_last_will(packet::LastWill::new(
                    &m.topic,
                    m.body.clone(),
                    q5(m.qos),
                    m.retain,
                    None,
                ));
            }
            let (client, events) = v5::AsyncClient::new(opts, 4);
            Self::V5(client, Box::new(events))
        } else {
            let mut opts = v4::MqttOptions::new(id, address, p.port);
            opts.set_transport(transport)
                .set_keep_alive(keep)
                .set_clean_session(temporary || s.clean)
                .set_max_packet_size(limit, limit);
            if !p.user.is_empty() {
                opts.set_credentials(&p.user, secret);
            }
            if let Some(m) = will {
                opts.set_last_will(v4::LastWill::new(
                    &m.topic,
                    m.body.clone(),
                    q4(m.qos),
                    m.retain,
                ));
            }
            let (client, mut events) = v4::AsyncClient::new(opts, 4);
            let mut network = events.network_options();
            network.set_connection_timeout(TIMEOUT.as_secs());
            events.set_network_options(network);
            Self::V4(client, Box::new(events))
        })
    }
    pub(super) fn disconnect(&self) {
        match self {
            Self::Closed => (),
            Self::V4(c, _) => {
                let _ = c.try_disconnect();
            }
            Self::V5(c, _) => {
                let _ = c.try_disconnect();
            }
        }
    }
    pub(super) fn send(&self, a: &Action) -> Result<()> {
        match self {
            Self::Closed => Err(LOST),
            Self::V4(c, _) => match a {
                Action::Subscribe(f, q) => c.try_subscribe(f, q4(*q)),
                Action::Unsubscribe(f) => c.try_unsubscribe(f),
                Action::Publish(m) => c.try_publish(&m.topic, q4(m.qos), m.retain, m.body.clone()),
            }
            .map_err(|_| INVALID),
            Self::V5(c, _) => match a {
                Action::Subscribe(f, q) => c.try_subscribe(f, q5(*q)),
                Action::Unsubscribe(f) => c.try_unsubscribe(f),
                Action::Publish(m) => c.try_publish_with_properties(
                    &m.topic,
                    q5(m.qos),
                    m.retain,
                    m.body.clone(),
                    packet::PublishProperties {
                        message_expiry_interval: m.expiry,
                        response_topic: (!m.response.is_empty()).then(|| m.response.clone()),
                        correlation_data: (!m.correlation.is_empty())
                            .then(|| m.correlation.clone().into()),
                        content_type: (!m.content_type.is_empty()).then(|| m.content_type.clone()),
                        user_properties: m.properties.clone(),
                        ..Default::default()
                    },
                ),
            }
            .map_err(|_| INVALID),
        }
    }
    pub(super) async fn next(&mut self) -> Result<Packet> {
        let result = self.poll().await;
        if result.is_err() {
            // Polling rumqttc again after failure can reconnect and replay
            // pending packets. Even teardown must not poll that generation.
            *self = Self::Closed;
        }
        result
    }
    async fn poll(&mut self) -> Result<Packet> {
        match self {
            Self::Closed => Err(LOST),
            Self::V4(_, events) => match events.poll().await.map_err(error4)? {
                v4::Event::Outgoing(o) => Ok(outgoing(o)),
                v4::Event::Incoming(p) => incoming4(p),
            },
            Self::V5(_, events) => match events.poll().await.map_err(error5)? {
                v5::Event::Outgoing(o) => Ok(outgoing(o)),
                v5::Event::Incoming(p) => incoming5(p),
            },
        }
    }
}
fn outgoing(o: Outgoing) -> Packet {
    match o {
        Outgoing::Disconnect => Packet::Disconnected,
        Outgoing::Publish(n) | Outgoing::Subscribe(n) | Outgoing::Unsubscribe(n) => Packet::Sent(n),
        _ => Packet::Other,
    }
}
fn incoming4(p: v4::Incoming) -> Result<Packet> {
    use v4::Packet::*;
    Ok(match p {
        ConnAck(_) => Packet::Connected,
        Publish(m) => Packet::Message(Message {
            topic: m.topic,
            body: m.payload.to_vec(),
            qos: m.qos as u8,
            retain: m.retain,
            ..Default::default()
        }),
        SubAck(a) => Packet::Ack(
            a.pkid,
            match a.return_codes.as_slice() {
                [v4::SubscribeReasonCode::Success(q)] => Ok(Receipt::Subscribed(*q as u8)),
                _ => Err(DENIED),
            },
        ),
        UnsubAck(a) => Packet::Ack(a.pkid, Ok(Receipt::Removed)),
        PubAck(a) => Packet::Ack(a.pkid, Ok(Receipt::Confirmed)),
        PubComp(a) => Packet::Ack(a.pkid, Ok(Receipt::Confirmed)),
        Disconnect => return Err(LOST),
        _ => Packet::Other,
    })
}
fn incoming5(p: v5::Incoming) -> Result<Packet> {
    use packet::Packet::*;
    Ok(match p {
        ConnAck(_) => Packet::Connected,
        Publish(m) => {
            let props = m.properties.unwrap_or_default();
            Packet::Message(Message {
                topic: String::from_utf8(m.topic.to_vec()).map_err(|_| INVALID)?,
                body: m.payload.to_vec(),
                qos: m.qos as u8,
                retain: m.retain,
                expiry: props.message_expiry_interval,
                response: props.response_topic.unwrap_or_default(),
                correlation: props.correlation_data.unwrap_or_default().to_vec(),
                content_type: props.content_type.unwrap_or_default(),
                properties: props.user_properties,
            })
        }
        SubAck(a) => Packet::Ack(
            a.pkid,
            match a.return_codes.as_slice() {
                [packet::SubscribeReasonCode::Success(q)] => Ok(Receipt::Subscribed(*q as u8)),
                _ => Err(DENIED),
            },
        ),
        UnsubAck(a) => Packet::Ack(
            a.pkid,
            match a.reasons.as_slice() {
                [
                    packet::UnsubAckReason::Success | packet::UnsubAckReason::NoSubscriptionExisted,
                ] => Ok(Receipt::Removed),
                _ => Err(DENIED),
            },
        ),
        PubAck(a) => Packet::Ack(
            a.pkid,
            match a.reason {
                packet::PubAckReason::Success | packet::PubAckReason::NoMatchingSubscribers => {
                    Ok(Receipt::Confirmed)
                }
                _ => Err(DENIED),
            },
        ),
        PubRec(a)
            if !matches!(
                a.reason,
                packet::PubRecReason::Success | packet::PubRecReason::NoMatchingSubscribers
            ) =>
        {
            Packet::Ack(a.pkid, Err(DENIED))
        }
        PubComp(a) => Packet::Ack(
            a.pkid,
            if a.reason == packet::PubCompReason::Success {
                Ok(Receipt::Confirmed)
            } else {
                Err(DENIED)
            },
        ),
        Disconnect(_) => return Err(LOST),
        _ => Packet::Other,
    })
}
