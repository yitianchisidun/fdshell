//! A single result belongs to the UI state that started the operation.
//! Domain-specific timeouts and retries stay with each protocol.
use crate::egui;
use tokio::{runtime::Runtime, sync::oneshot, task::JoinHandle};

type Reply<T> = Result<T, &'static str>;

/// Record the first usable response on the worker, excluding any delay before
/// the next UI frame. Each attempt has its own clock, including reconnections.
#[derive(Clone)]
pub(crate) struct Opening {
    start: std::time::Instant,
    elapsed: std::sync::Arc<std::sync::OnceLock<Option<u128>>>,
}

impl Opening {
    pub(crate) fn start() -> Self {
        Self {
            start: std::time::Instant::now(),
            elapsed: Default::default(),
        }
    }

    pub(crate) fn finish(&self, success: bool) {
        let _ = self
            .elapsed
            .set(success.then(|| self.start.elapsed().as_millis()));
    }

    pub(crate) fn ms(&self) -> Option<u128> {
        self.elapsed.get().copied().flatten()
    }

    pub(crate) fn finished(&self) -> bool {
        self.elapsed.get().is_some()
    }
}

pub(crate) struct Task<T> {
    task: JoinHandle<()>,
    reply: oneshot::Receiver<Reply<T>>,
    interrupted: &'static str,
}

impl<T: Send + 'static> Task<T> {
    pub(crate) fn start(
        rt: &Runtime,
        ctx: &egui::Context,
        interrupted: &'static str,
        work: impl Future<Output = Reply<T>> + Send + 'static,
    ) -> Self {
        let (send, reply) = oneshot::channel();
        let ctx = ctx.clone();
        let task = rt.spawn(async move {
            if send.send(work.await).is_ok() {
                ctx.request_repaint();
            }
        });
        Self {
            task,
            reply,
            interrupted,
        }
    }

    pub(crate) fn poll(&mut self) -> Option<Reply<T>> {
        match self.reply.try_recv() {
            Ok(result) => Some(result),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => Some(Err(self.interrupted)),
        }
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_drops_work_and_channel_loss_is_not_pending() -> std::io::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        let (held, mut released) = oneshot::channel::<()>();
        let mut task = Task::<()>::start(&rt, &ctx, "interrupted", async move {
            let _held = held;
            std::future::pending().await
        });
        assert!(task.poll().is_none());
        drop(task);
        rt.block_on(tokio::task::yield_now());
        assert!(matches!(
            released.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        let mut aborted = Task::<()>::start(&rt, &ctx, "interrupted", std::future::pending());
        aborted.task.abort();
        rt.block_on(tokio::task::yield_now());
        assert_eq!(aborted.poll(), Some(Err("interrupted")));
        Ok(())
    }
}
