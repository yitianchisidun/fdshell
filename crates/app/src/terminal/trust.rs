//! A first-use review is local to one failed terminal. It cannot grant trust
//! to background SFTP, agent commands, or another saved connection.
use super::*;
use tokio::sync::oneshot;

pub(super) struct Review {
    profile: Profile,
    key: String,
}

pub(super) struct Pending {
    rx: oneshot::Receiver<Review>,
    review: Option<Box<Review>>,
}

impl Pending {
    pub(super) fn new() -> (oneshot::Sender<Review>, Self) {
        let (tx, rx) = oneshot::channel();
        (tx, Self { rx, review: None })
    }
}

pub(super) async fn inspect(
    profile: Profile,
    tx: oneshot::Sender<Review>,
    approved: Option<&str>,
) -> Result<(), &'static str> {
    if profile.ssh_pin.is_some() {
        return Err(adapter::HOST_CHANGED);
    }
    match adapter::inspect_host(&profile).await {
        Ok(key) if approved.is_some_and(|expected| expected != key) => {
            return Err(adapter::HOST_CHANGED);
        }
        Ok(key) if approved.is_none() => {
            let _ = tx.send(Review { profile, key });
        }
        Err(adapter::HOST_CHANGED) => return Err(adapter::HOST_CHANGED),
        // A failed approval is never retried or silently substituted.
        _ => {}
    }
    Err(UNTRUSTED)
}

impl Terminal {
    pub(crate) fn fingerprint(&mut self, p: &Profile) -> Option<&str> {
        if self.status() != Status::Failed(UNTRUSTED) {
            return None;
        }
        if self.trust.review.is_none() {
            self.trust.review = self.trust.rx.try_recv().ok().map(Box::new);
        }
        let review = self.trust.review.as_ref()?;
        let bound = &review.profile;
        (p.id == bound.id
            && p.host == bound.host
            && p.user == bound.user
            && p.port == bound.port
            && p.driver == "ssh")
            .then_some(review.key.as_str())
    }

    pub(crate) fn trust_and_connect(
        &mut self,
        rt: &tokio::runtime::Runtime,
        ctx: &egui::Context,
        p: &Profile,
        key: &str,
    ) {
        if self.fingerprint(p) != Some(key) {
            return;
        }
        if let Some(review) = self.trust.review.take() {
            *self = Self::start(
                rt,
                ctx.clone(),
                review.profile,
                Zeroizing::default(),
                None,
                Some(review.key),
            );
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
pub(crate) mod lab;
