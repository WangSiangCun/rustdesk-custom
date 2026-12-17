use crate::Error;
use std::future::Future;
use tokio::sync::watch;

pub struct ApprovalCancellation {
    generation: watch::Sender<u64>,
}

impl Default for ApprovalCancellation {
    fn default() -> Self {
        let (generation, _) = watch::channel(0);
        Self { generation }
    }
}

impl ApprovalCancellation {
    pub fn generation(&self) -> u64 {
        *self.generation.borrow()
    }

    pub fn cancel(&self) {
        self.generation
            .send_modify(|value| *value = value.wrapping_add(1));
    }

    async fn changed(&self, generation: u64) {
        let mut receiver = self.generation.subscribe();
        loop {
            if *receiver.borrow_and_update() != generation {
                return;
            }
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }

    pub async fn run<T>(
        &self,
        generation: u64,
        operation: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        tokio::select! {
            biased;
            _ = self.changed(generation) => Err(Error::Expired),
            result = operation => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn cancellation_interrupts_an_in_flight_approval() {
        let cancellation = ApprovalCancellation::default();
        let generation = cancellation.generation();
        let result = cancellation
            .run(generation, async {
                cancellation.cancel();
                std::future::pending::<Result<(), Error>>().await
            })
            .await;
        assert!(matches!(result, Err(Error::Expired)));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stale_approval_is_rejected_and_next_approval_can_complete() {
        let cancellation = ApprovalCancellation::default();
        let stale = cancellation.generation();
        cancellation.cancel();
        assert!(matches!(
            cancellation.run(stale, async { Ok(7) }).await,
            Err(Error::Expired)
        ));
        assert_eq!(
            cancellation
                .run(cancellation.generation(), async { Ok(7) })
                .await
                .unwrap(),
            7
        );
    }
}
