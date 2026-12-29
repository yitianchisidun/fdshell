//! A one-shot, unauthenticated JVM for a focused Test Connection control.
//! No profile, login, socket or previous result crosses between tests.
use super::{Result, Session};
use tokio::{
    sync::oneshot,
    time::{Duration, timeout},
};

pub(crate) struct Warm(oneshot::Sender<oneshot::Sender<Result<Session>>>);
impl Warm {
    pub(crate) fn start(rt: &tokio::runtime::Runtime) -> Self {
        let (tx, rx) = oneshot::channel::<oneshot::Sender<Result<Session>>>();
        rt.spawn(async move {
            let mut rx=rx;
            let work = Session::prepare();
            tokio::pin!(work);
            tokio::select! {
                pending = &mut work => {
                    // A driver error while hovering is not a failed connection attempt.
                    if let Ok(session) = pending && let Ok(Ok(reply))=timeout(Duration::from_secs(8),rx).await {
                        let _ = reply.send(Ok(session));
                    }
                }
                request = &mut rx => if let Ok(mut reply)=request {
                    tokio::select! {
                        result = &mut work => { let _ = reply.send(result); },
                        _ = reply.closed() => {}
                    }
                },
            }
        });
        Self(tx)
    }

    pub(super) async fn take(self) -> Result<Session> {
        let (tx, rx) = oneshot::channel();
        if self.0.send(tx).is_ok()
            && let Ok(result) = rx.await
        {
            return result;
        }
        Session::prepare().await
    }
}

#[test]
#[ignore = "requires synthetic DM loopback"]
fn warm_probe_uses_fresh_login() -> Result<()> {
    let rt = tokio::runtime::Runtime::new().map_err(|_| "runtime")?;
    rt.block_on(async {
        let mut p = crate::catalog::loopback_profile("dm")?;
        let pass = p.password()?;
        p.set_password("")?;
        p.database.clear();
        for _ in 0..5 {
            for preload in [false, true] {
                let warm = preload.then(|| Warm::start(&rt));
                if preload {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                }
                let before = std::time::Instant::now();
                assert!(
                    crate::adapter::test_connection(&p, &pass, None, warm)
                        .await?
                        .is_none()
                );
                eprintln!("DM preload={preload} elapsed={:?}", before.elapsed());
            }
        }
        Ok(())
    })
}
