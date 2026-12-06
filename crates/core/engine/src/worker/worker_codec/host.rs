// What one worker instance runs, behind bytes (mod.rs).
//
// A `TileWorkerHost` decodes the map side's frames. It runs each job as its
// frame arrives, one job per frame, and sends the reply back once the job
// answers: a layout before `handle` returns, an image decode when the
// platform's decoder answers, which in the browser is later. It keeps the
// tile data of the jobs in a cache of its own, which a later job can name
// instead of carrying the data. A job whose body it can't decode gets a
// `Failed` reply with the header's id, and a frame whose header it can't
// read an empty reply, which the map side takes as the instance lost.

use std::sync::Arc;

use mln_style::error::Error;
use parking_lot::Mutex;

use super::envelope::{self, Encoded};
use super::worker_side::WorkerCodec;
use crate::worker::job::{
    DEFAULT_DATA_CACHE_BYTES, DataCache, DiscoveryMemo, JobResult, JobTimes, Reply, Run, run_job,
};
use crate::{Registry, log_target};

/// Where a host's replies go, encoded: back to the map side of its
/// instance. Their payloads (pixels, vertices, indices) can be transferred
/// there rather than copied.
pub(crate) type Replies = Arc<dyn Fn(Encoded) + Send + Sync>;

/// What one worker instance runs.
pub struct TileWorkerHost {
    jobs: Mutex<Jobs>,
    /// Shared with the replies of image decodes, which encode with it when
    /// the decoder answers.
    codec: Arc<Mutex<WorkerCodec>>,
    replies: Replies,
}

/// The jobs' side of an instance.
struct Jobs {
    cache: DataCache,
    memo: DiscoveryMemo,
}

impl TileWorkerHost {
    /// A host that resolves the registrations its jobs name against
    /// `registry` and sends its replies to `replies`. `registry` must be
    /// filled by the same calls as the map side's. Its data cache keeps
    /// 32 MiB.
    pub fn new(registry: Arc<Registry>, replies: impl Fn(Encoded) + Send + Sync + 'static) -> Self {
        Self::with_cache_bytes(registry, DEFAULT_DATA_CACHE_BYTES, replies)
    }

    /// Like [`new`](Self::new), with a cache budget in estimated bytes.
    /// A tile larger than the budget stays until another tile takes its place.
    pub fn with_cache_bytes(
        registry: Arc<Registry>,
        data_cache_bytes: usize,
        replies: impl Fn(Encoded) + Send + Sync + 'static,
    ) -> Self {
        TileWorkerHost {
            jobs: Mutex::new(Jobs {
                cache: DataCache::new(data_cache_bytes),
                // The labelled tiles of a view that resume here, about.
                memo: DiscoveryMemo::new(16),
            }),
            codec: Arc::new(Mutex::new(WorkerCodec::new(registry))),
            replies: Arc::new(replies),
        }
    }

    /// Runs the job in a frame from the map side, with the payloads it came
    /// with, and sends its reply.
    pub fn handle(&self, request: Encoded) {
        let Encoded { bytes, payloads } = request;
        let Some((id, body)) = envelope::read_job_id(&bytes) else {
            return self.lost("a tile worker request without a job id");
        };
        let decoded = self.codec.lock().decode_job(body, payloads);
        let send = {
            let codec = Arc::clone(&self.codec);
            let replies = Arc::clone(&self.replies);
            move |reply: Reply, times| replies(codec.lock().encode_reply(&reply, &times))
        };
        match decoded {
            Ok(job) => {
                let mut jobs = self.jobs.lock();
                let Jobs { cache, memo } = &mut *jobs;
                run_job(Run { id, job, superseded: Arc::default() }, Some(cache), Some(memo), send);
            }
            Err(error) => {
                let result = JobResult::Failed(Error::failed(format!("a tile worker request: {error}")));
                send(Reply { id, result }, JobTimes::default());
            }
        }
    }

    /// Tells the map side that this instance can't go on: a frame it can't
    /// read leaves it out of step with the map side's tables.
    fn lost(&self, error: &str) {
        tracing::error!(target: log_target::GENERAL, error = %error, "Not a tile worker request");
        (self.replies)(Encoded::default());
    }
}
