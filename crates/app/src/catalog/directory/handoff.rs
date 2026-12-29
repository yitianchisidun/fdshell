//! Move an idle DM connection between schemas. There is no global pool:
//! ownership stays with one directory page or one editor. Other engines
//! establish a fresh database connection and keep their statement caches scoped.
use super::{Link, Page, Result};
use crate::{
    Profile,
    catalog::{Browser, dm},
};
use std::time::Duration;
use tokio::sync::{Semaphore, oneshot};

struct Candidate {
    session: dm::Session,
    target: Profile,
    login: Option<Box<Profile>>,
}

enum Source {
    Editor(Box<Candidate>),
    Directory(oneshot::Sender<oneshot::Sender<Box<Candidate>>>),
}
pub(crate) struct Handoff(Source);

impl Page {
    // Retain at most one JVM briefly, only while picking a schema. Dropping
    // or replacing the page closes the channel and releases the child.
    pub(crate) fn offer(&mut self, target: &Profile, link: Link) {
        static SLOT: Semaphore = Semaphore::const_new(1);
        let Link::Dm(session) = link else { return };
        if self.rows.is_empty() {
            return;
        }
        let Ok(permit) = SLOT.try_acquire() else {
            return;
        };
        let candidate = Box::new(Candidate {
            session,
            target: target.clone(),
            login: self.login.clone(),
        });
        let (tx, rx) = oneshot::channel::<oneshot::Sender<Box<Candidate>>>();
        self.handoff = Some(Handoff(Source::Directory(tx)));
        tokio::spawn(async move {
            let _permit = permit;
            if let Ok(Ok(reply)) = tokio::time::timeout(Duration::from_secs(8), rx).await {
                let _ = reply.send(candidate);
            }
        });
    }
}
impl Handoff {
    pub(crate) fn editor(target: &Profile, previous: &mut Browser) -> Option<Self> {
        if target.driver != "dm"
            || !previous.active()
            || !previous.available()
            || previous.has_changes()
            || previous.reply.is_some()
            || !matches!(previous.link, Some(Link::Dm(_)))
        {
            return None;
        }
        let mut expected = previous.target.clone();
        expected.database.clone_from(&target.database);
        if !expected.same_target(target) {
            return None;
        }
        let Some(Link::Dm(session)) = previous.link.take() else {
            return None;
        };
        Some(Self(Source::Editor(Box::new(Candidate {
            session,
            target: expected,
            login: previous.login.clone(),
        }))))
    }

    pub(crate) async fn resume(self, p: &Profile, secret: &str) -> Result<Option<Link>> {
        let mut candidate = match self.0 {
            Source::Editor(client) => client,
            Source::Directory(pick) => {
                let (tx, rx) = oneshot::channel();
                if pick.send(tx).is_err() {
                    return Ok(None);
                }
                let Ok(client) = rx.await else {
                    return Ok(None);
                };
                client
            }
        };
        candidate.target.database.clone_from(&p.database);
        if !candidate.target.same_target(p)
            || candidate
                .login
                .as_deref()
                .unwrap_or(&candidate.target)
                .password()?
                .as_str()
                != secret
        {
            return Ok(None);
        }
        if p.tls {
            let p = p.clone();
            tokio::task::spawn_blocking(move || p.verify_dm_keystore())
                .await
                .map_err(|_| super::super::FAIL)??;
        }
        let mut link = Link::Dm(candidate.session);
        if !super::super::alive(&mut link).await {
            return Ok(None);
        }
        // On a rejected schema or failed metadata request discard the moved
        // connection. Never replay the operation on a different connection.
        let Link::Dm(session) = &mut link else {
            return Err(super::super::FAIL);
        };
        tokio::time::timeout(Duration::from_secs(20), session.select_schema(&p.database))
            .await
            .map_err(|_| super::super::TIMEOUT)??;
        Ok(Some(link))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        adapter,
        catalog::{directory::Cursor, loopback_profile},
    };
    use std::time::Instant;

    async fn directory(p: &Profile, secret: &str) -> Result<Page> {
        let adapter::Report::Databases(page) =
            adapter::list_databases(p, secret, Cursor::default()).await?
        else {
            return Err("not a directory");
        };
        Ok(page)
    }
    #[tokio::test]
    #[ignore = "isolated DM8 on 127.0.0.1:25236"]
    async fn dm_handoff_uses_one_child_and_drops_on_mismatch_or_expiry() -> Result<()> {
        let mut p = loopback_profile("dm")?;
        let pass = p.password()?;
        p.set_password("")?;
        p.database.clear();
        let mut page = directory(&p, &pass).await?;
        let mut target = p.clone();
        target.database = "SYSDBA".into();
        let mut link = page
            .handoff
            .take()
            .ok_or("offer")?
            .resume(&target, &pass)
            .await?
            .ok_or("resume")?;
        let Link::Dm(c) = &mut link else {
            return Err("wrong engine");
        };
        assert_eq!(c.current_schema().await?, target.database);
        let id = c.process_id();
        let mut b = Browser::for_editor(link, &target, Instant::now()).await?;
        b.retain_login(&pass)?;
        target.database = "CTISYS".into();
        for i in 0..6 {
            let mut changed = target.clone();
            match i {
                0 => changed.id += 1,
                1 => changed.host = "localhost".into(),
                2 => changed.port += 1,
                3 => changed.user.push('2'),
                4 => changed.tls = true,
                _ => changed.protect = !changed.protect,
            }
            assert!(Handoff::editor(&changed, &mut b).is_none());
        }
        let transfer = Handoff::editor(&target, &mut b).ok_or("handoff")?;
        assert!(transfer.resume(&target, "different").await?.is_none());
        assert!(b.link.is_none());
        let mut expired = directory(&p, &pass).await?;
        let transfer = expired.handoff.take().ok_or("second offer")?;
        tokio::time::sleep(Duration::from_millis(8200)).await;
        assert!(transfer.resume(&target, &pass).await?.is_none());
        let mut reopened = adapter::open_catalog(&target, &pass, true).await?;
        if let Some(Link::Dm(c)) = &mut reopened.link {
            assert_ne!(id, c.process_id());
        }
        target.database = "FD_NONEXISTENT_76".into();
        let before = Handoff::editor(&target, &mut reopened).ok_or("switch")?;
        assert!(before.resume(&target, &pass).await.is_err());
        assert!(reopened.link.is_none());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "isolated DM8 on 127.0.0.1:25236"]
    async fn dm_compare_short_and_fresh_switches() -> Result<()> {
        let mut p = loopback_profile("dm")?;
        let pass = p.password()?;
        p.set_password("")?;
        let mut b = adapter::open_catalog(&p, &pass, true).await?;
        for reuse in [false, true, true, false] {
            let start = Instant::now();
            for name in ["CTISYS", "SYSDBA", "CTISYS", "SYSDBA"] {
                p.database = name.into();
                let link = if reuse {
                    Handoff::editor(&p, &mut b)
                } else {
                    None
                };
                assert_eq!(link.is_some(), reuse);
                b = adapter::open_using(&p, &pass, true, link).await?;
                let Some(Link::Dm(c)) = &mut b.link else {
                    return Err("session");
                };
                assert_eq!(c.current_schema().await?, name);
                assert!(!b.target().has_password());
            }
            eprintln!("four switches reuse={reuse} elapsed={:?}", start.elapsed());
        }
        Ok(())
    }
}
