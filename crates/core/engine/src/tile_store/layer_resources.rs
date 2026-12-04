//! The store of the files that dynamic layer types load and decode
//! ([`LayerResource`]), on the render thread.
//!
//! A tile that reaches the render thread asks the store for the resources
//! its buckets name (`hold`). The store keeps one resource per layer type,
//! plugin-defined `kind`, and URL, which it holds weakly: the tiles (or
//! layers) own them, and a resource no holder keeps is gone. It fetches each
//! URL once through the map's [`FileSource`], however many layer types share
//! it, and decodes it once per `(layer_type, kind, url)` on [`TileWorkers`]
//! (`Job::Resource`), which runs on worker threads natively and on Web Workers
//! in the browser. Raw bytes drop as soon as decoding finishes or fails.
//!
//! A load that fails leaves the resource failed while tiles hold it. A tile
//! that asks for it afterwards, after the failure, loads it again if the
//! failure is one that a retry may fix. A load whose waiters all dropped is
//! cancelled (`sweep`).

use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Weak};

use mln_style::collections::{VecMap, VecSet};
use mln_style::error::Error;
use mln_style::hash::HashMap;

use crate::layer::dynamic::DynamicLayerType;
use crate::layer::layer_resource::{
    DrawResourceRef, HeldResources, LayerResource, LayoutResource, LayoutResourceKey, ResourceState, reads_local_files,
};
use crate::layer::layer_type::ErasedLayerType;
use crate::render::events::RendererEvent;
use crate::storage::response::Reason;
use crate::storage::{FileSource, Request, Resource, Response};
use crate::tile_store::inbox::{InboxSender, TileEvent};
use crate::worker::job::{Job, JobId, JobResult, Run};
use crate::worker::tile_workers::{Jobs, Lane};
use crate::{Registry, log_target};

/// The answer to a load: the file's bytes, or why it failed.
pub(crate) type LoadResult = Result<Arc<Vec<u8>>, LoadFailure>;

/// Why a load failed, and whether loading again may work.
#[derive(Debug)]
pub(crate) struct LoadFailure {
    error: Error,
    retry: bool,
}

/// What a store needs to load files.
pub(crate) struct LoadCx<'a> {
    pub(crate) file_source: Option<&'a Arc<dyn FileSource>>,
    pub(crate) inbox: &'a InboxSender,
}

/// Keeps a waiting tile's layout resources alive while they (and any sibling
/// glyph or image dependencies) load or decode.
#[derive(Default)]
pub(crate) struct LayerResourceWait {
    pub(crate) held: VecMap<LayoutResourceKey, Arc<LayerResource>>,
    /// The revision at which this wait began, so a retryable failure older
    /// than `since` retries once while a fresh failure settles the wait.
    since: Option<u64>,
}

impl LayerResourceWait {
    /// Marks this wait so its next `resolve()` restarts any transiently failed
    /// resource in place (for a new still-image request).
    pub(crate) fn retry(&mut self) {
        self.since = None;
    }
}

/// Settled layout resources for one tile's layout resume.
pub(crate) struct ResolvedLayerResources {
    pub(crate) resources: VecMap<LayoutResourceKey, Option<Arc<LayoutResource>>>,
    pub(crate) failed: VecSet<LayoutResourceKey>,
}

#[derive(Default)]
pub(crate) struct LayerResourceStore {
    /// Every live allowed resource, by its layer type's address, format
    /// `kind`, and URL. Refused tile-data local URLs never enter this cache.
    resources: HashMap<(usize, u32, String), Weak<LayerResource>>,
    /// The loads in flight, by resolved URL.
    loads: HashMap<String, Load>,
    /// Active decode pipelines, keyed by `Arc::as_ptr(&resource).addr()`.
    decodes: HashMap<usize, DecodeState>,
    /// Resource addresses ready to submit as `Job::Resource` on `TileWorkers`.
    queued_decodes: VecDeque<usize>,
    /// In-flight `Job::Resource` jobs, mapping `job_id` to resource address.
    in_flight_jobs: HashMap<u64, usize>,
    /// Layout resources (`(layer_type, kind, url)`) that failed while a tile
    /// was waiting for them, weakly tied to the failed resource so `sweep()`
    /// prunes entries once no tile holds them anymore.
    failed_layouts: HashMap<(String, u32, String), Weak<LayerResource>>,
    /// Previously failed layout resources that have loaded since the last
    /// [`take_recovered`](Self::take_recovered).
    recovered: VecSet<(String, u32, String)>,
    /// Active still-image request epoch (`None` in continuous mode), so cached
    /// permanent failures are re-reported once per new still request.
    active_still: Option<u64>,
    next_still_epoch: u64,
    requests: u64,
    next_job_id: u64,
    /// The ids of loaded resources ([`ResourceState::Loaded`]).
    loaded: u64,
    /// Counts the changes of resources' states.
    revision: u64,
    events: Vec<RendererEvent>,
}

struct Load {
    id: u64,
    /// Dropping it cancels the load.
    _request: Request,
    /// The resources waiting for this URL.
    waiters: Vec<Weak<LayerResource>>,
}

struct DecodeState {
    resource: Weak<LayerResource>,
    bytes: Arc<Vec<u8>>,
    in_flight: Option<(u64, Lane)>,
}

impl LayerResourceStore {
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Updates whether the store is serving a still-image request. Each new
    /// still request advances the epoch so cached permanent failures are
    /// reported again once for that request.
    pub(crate) fn set_still_mode(&mut self, still: bool, new_request: bool) {
        if !still {
            self.active_still = None;
        } else if new_request || self.active_still.is_none() {
            self.next_still_epoch += 1;
            self.active_still = Some(self.next_still_epoch);
        }
    }

    pub(crate) fn take_events(&mut self) -> Vec<RendererEvent> {
        std::mem::take(&mut self.events)
    }

    /// Layout resources (`(layer_type, kind, url)`) that loaded after a prior
    /// failure.
    pub(crate) fn take_recovered(&mut self) -> VecSet<(String, u32, String)> {
        std::mem::take(&mut self.recovered)
    }

    /// Resolves `wants`, the layout resources a waiting tile needs, once every
    /// one has loaded or failed; returns `None` while any is still loading or
    /// decoding. `wait` keeps them alive meanwhile.
    pub(crate) fn resolve(
        &mut self,
        wants: &VecSet<LayoutResourceKey>,
        wait: &mut LayerResourceWait,
        registry: &Registry,
        cx: &LoadCx<'_>,
    ) -> Option<ResolvedLayerResources> {
        if wants.is_empty() {
            wait.held.clear();
            return Some(ResolvedLayerResources { resources: VecMap::new(), failed: VecSet::new() });
        }
        let since = *wait.since.get_or_insert(self.revision + 1);
        let mut resolved = ResolvedLayerResources { resources: VecMap::new(), failed: VecSet::new() };
        let mut held = VecMap::new();
        for key in wants {
            let Some(layer_type) = registry.layer_type(&key.layer_type).and_then(ErasedLayerType::dynamic) else {
                resolved.resources.insert(key.clone(), None);
                resolved.failed.insert(key.clone());
                continue;
            };
            let refused = key.refused;
            let resource = if refused && let Some(existing) = wait.held.get(key) {
                if let ResourceState::Failed { retry: false, error } = existing.state() {
                    self.report_if_still_unreported(existing, &error);
                }
                Arc::clone(existing)
            } else {
                let entry = DrawResourceRef { kind: key.kind, url: key.url.clone(), from_tile_data: refused };
                self.resource(layer_type, &entry, since, cx)
            };
            match resource.state() {
                ResourceState::Loading => {}
                ResourceState::Loaded { layout, .. } => {
                    resolved.resources.insert(key.clone(), Some(layout));
                }
                ResourceState::Failed { .. } => {
                    resolved.resources.insert(key.clone(), None);
                    if !refused {
                        resolved.failed.insert(key.clone());
                        self.failed_layouts
                            .insert((key.layer_type.clone(), key.kind, key.url.clone()), Arc::downgrade(&resource));
                    }
                }
            }
            held.insert(key.clone(), resource);
        }
        // Keep `wait.held` populated even when resolved so layout resources
        // stay alive while the tile still waits on sibling glyph/image deps.
        wait.held = held;
        if resolved.resources.len() < wants.len() {
            return None;
        }
        Some(resolved)
    }

    /// The resources of `refs`, which a bucket of `layer_type` names, at the
    /// same indexes. Loads those not loaded yet.
    pub(crate) fn hold(
        &mut self,
        layer_type: &'static DynamicLayerType,
        refs: &[DrawResourceRef],
        cx: &LoadCx<'_>,
    ) -> HeldResources {
        let now = self.revision + 1;
        HeldResources(refs.iter().map(|entry| self.resource(layer_type, entry, now, cx)).collect())
    }

    /// Restarts any resource in `held` that failed transiently (`retry: true`)
    /// and re-reports cached permanent failures for the active still request.
    pub(crate) fn retry_held(&mut self, held: &HeldResources, cx: &LoadCx<'_>) {
        for resource in &held.0 {
            match resource.state() {
                ResourceState::Failed { retry: true, .. } => self.load_primary(resource, cx),
                ResourceState::Failed { retry: false, error } => {
                    self.report_if_still_unreported(resource, &error);
                }
                ResourceState::Loading | ResourceState::Loaded { .. } => {}
            }
        }
    }

    /// Re-reports cached permanent failures among `resources` for the active
    /// still request.
    pub(crate) fn report_permanent_failures<'a>(
        &mut self,
        resources: impl IntoIterator<Item = &'a Arc<LayerResource>>,
    ) {
        for resource in resources {
            if let ResourceState::Failed { retry: false, error } = resource.state() {
                self.report_if_still_unreported(resource, &error);
            }
        }
    }

    /// The resource of `entry` for `layer_type`, which loads again if it
    /// failed before revision `since` and a retry may work.
    fn resource(
        &mut self,
        layer_type: &'static DynamicLayerType,
        entry: &DrawResourceRef,
        since: u64,
        cx: &LoadCx<'_>,
    ) -> Arc<LayerResource> {
        if entry.from_tile_data && reads_local_files(&entry.url) {
            let resource = Arc::new(LayerResource::new(layer_type, entry.kind, entry.url.clone()));
            self.fail(&resource, &Error::failed("a URL from tile data can't name a local file"), false);
            return resource;
        }
        let key = (std::ptr::from_ref(layer_type).addr(), entry.kind, entry.url.clone());
        if let Some(resource) = self.resources.get(&key).and_then(Weak::upgrade) {
            match resource.state() {
                ResourceState::Failed { retry: true, .. } if resource.revision() < since => {
                    self.load_primary(&resource, cx);
                }
                ResourceState::Failed { retry: false, error } => {
                    self.report_if_still_unreported(&resource, &error);
                }
                ResourceState::Loading | ResourceState::Loaded { .. } | ResourceState::Failed { .. } => {}
            }
            return resource;
        }
        let resource = Arc::new(LayerResource::new(layer_type, entry.kind, entry.url.clone()));
        self.resources.insert(key, Arc::downgrade(&resource));
        self.load_primary(&resource, cx);
        resource
    }

    /// Loads `resource`'s file, unless a load of its URL is in flight already,
    /// which it then waits for.
    fn load_primary(&mut self, resource: &Arc<LayerResource>, cx: &LoadCx<'_>) {
        let addr = Arc::as_ptr(resource).addr();
        self.remove_decode(addr);
        self.set_state(resource, ResourceState::Loading);
        let url = resource.url().to_owned();
        if !self.start_fetch(&url, Arc::downgrade(resource), cx) {
            self.fail(resource, &Error::failed("the map has no file source"), false);
        }
    }

    /// Starts (or joins) a `FileSource` fetch for `url` with `waiter`.
    /// Returns `false` when the map has no file source.
    fn start_fetch(&mut self, url: &str, waiter: Weak<LayerResource>, cx: &LoadCx<'_>) -> bool {
        if let Some(load) = self.loads.get_mut(url) {
            load.waiters.push(waiter);
            return true;
        }
        let Some(file_source) = cx.file_source else {
            return false;
        };
        self.requests += 1;
        let id = self.requests;
        let inbox = cx.inbox.clone();
        let callback_url = url.to_owned();
        // Only the first answer applies. A revalidation's not-modified isn't
        // an answer.
        let mut answered = false;
        let (request, responder) = Request::new(move |response: Response| {
            if response.not_modified || std::mem::replace(&mut answered, true) {
                return;
            }
            inbox.send(TileEvent::LayerResource { url: callback_url.clone(), id, result: load_result(response) });
        });
        self.loads.insert(url.to_owned(), Load { id, _request: request, waiters: vec![waiter] });
        file_source.load(&Resource::plugin(url), responder);
        true
    }

    /// Takes in the answer to load `id` of `url`. Queues ready resources for
    /// worker decoding (submitted in `drive`). Returns `true` if any resource
    /// settled (failed) directly here.
    pub(crate) fn take_response(&mut self, url: &str, id: u64, result: LoadResult) -> bool {
        if self.loads.get(url).is_none_or(|load| load.id != id) {
            return false;
        }
        let Some(load) = self.loads.remove(url) else { return false };
        let mut settled = false;
        match result {
            Ok(bytes) => {
                for waiter in load.waiters {
                    let Some(resource) = waiter.upgrade() else { continue };
                    let addr = Arc::as_ptr(&resource).addr();
                    self.remove_decode(addr);
                    self.decodes.insert(
                        addr,
                        DecodeState { resource: Arc::downgrade(&resource), bytes: Arc::clone(&bytes), in_flight: None },
                    );
                    self.queued_decodes.push_back(addr);
                }
            }
            Err(failure) => {
                for waiter in load.waiters {
                    let Some(resource) = waiter.upgrade() else { continue };
                    let addr = Arc::as_ptr(&resource).addr();
                    self.remove_decode(addr);
                    self.fail(&resource, &failure.error, failure.retry);
                    settled = true;
                }
            }
        }
        settled
    }

    /// Submits queued `Job::Resource` decodes onto `jobs` while lanes have room.
    pub(crate) fn drive(&mut self, jobs: &mut Jobs, inbox: &InboxSender) {
        while let Some(&addr) = self.queued_decodes.front() {
            let Some(state) = self.decodes.get(&addr) else {
                self.queued_decodes.pop_front();
                continue;
            };
            if state.in_flight.is_some() {
                self.queued_decodes.pop_front();
                continue;
            }
            let Some(resource) = state.resource.upgrade() else {
                self.queued_decodes.pop_front();
                self.decodes.remove(&addr);
                continue;
            };
            let Some(lane) = jobs.lane() else {
                break;
            };
            self.queued_decodes.pop_front();
            self.next_job_id += 1;
            let job_id = self.next_job_id;
            let bytes = {
                let Some(state) = self.decodes.get_mut(&addr) else { continue };
                state.in_flight = Some((job_id, lane));
                Arc::clone(&state.bytes)
            };
            self.in_flight_jobs.insert(job_id, addr);
            let run = Run {
                id: JobId::Resource(job_id),
                job: Job::Resource {
                    layer_type: resource.layer_type(),
                    kind: resource.kind(),
                    url: resource.url().to_owned(),
                    bytes,
                },
                superseded: Arc::new(AtomicBool::new(false)),
            };
            jobs.submit(lane, run, inbox);
        }
    }

    /// Applies the worker's reply to `JobId::Resource(job_id)`. Returns `true`
    /// if the resource settled (loaded or failed), so the tile store should
    /// request a redraw.
    pub(crate) fn take_decoded(&mut self, job_id: u64, result: JobResult) -> bool {
        let Some(addr) = self.in_flight_jobs.remove(&job_id) else {
            return false;
        };
        let Some(state) = self.decodes.get_mut(&addr) else {
            return false;
        };
        if state.in_flight.is_none_or(|(id, _)| id != job_id) {
            return false;
        }
        state.in_flight = None;
        let Some(resource) = state.resource.upgrade() else {
            self.decodes.remove(&addr);
            return false;
        };

        self.decodes.remove(&addr);
        match result {
            JobResult::Resource(mut decoded) => {
                let key = (
                    resource.layer_type().style_type().info().name.to_owned(),
                    resource.kind(),
                    resource.url().to_owned(),
                );
                if self.failed_layouts.remove(&key).is_some_and(|weak| weak.strong_count() > 0) {
                    self.recovered.insert(key);
                }
                self.loaded += 1;
                let id = self.loaded;
                let layout = Arc::new(LayoutResource { id, bytes: std::mem::take(&mut decoded.layout) });
                self.set_state(&resource, ResourceState::Loaded { id, value: Arc::new(decoded), layout });
                true
            }
            JobResult::Failed(error) => {
                self.fail(&resource, &error, false);
                true
            }
            JobResult::Laid(_)
            | JobResult::NeedsDeps(_)
            | JobResult::NeedsData
            | JobResult::Raster(_)
            | JobResult::Dem(_) => {
                self.fail(&resource, &Error::failed("a resource decode job answered as a tile job"), false);
                true
            }
        }
    }

    /// Re-queues any in-flight resource decodes that were running on `lane`.
    pub(crate) fn lane_lost(&mut self, lane: Lane) {
        let lost: Vec<(u64, usize)> = self
            .in_flight_jobs
            .iter()
            .filter_map(|(&job_id, &addr)| {
                let state = self.decodes.get(&addr)?;
                (state.in_flight == Some((job_id, lane))).then_some((job_id, addr))
            })
            .collect();
        for (job_id, addr) in lost {
            self.in_flight_jobs.remove(&job_id);
            if let Some(state) = self.decodes.get_mut(&addr) {
                state.in_flight = None;
                if state.resource.strong_count() > 0 {
                    self.queued_decodes.push_back(addr);
                }
            }
        }
    }

    /// Re-queues every in-flight resource decode (called when `TileWorkers`
    /// are replaced).
    pub(crate) fn workers_replaced(&mut self) {
        let jobs = std::mem::take(&mut self.in_flight_jobs);
        for (_, addr) in jobs {
            if let Some(state) = self.decodes.get_mut(&addr) {
                state.in_flight = None;
                if state.resource.strong_count() > 0 {
                    self.queued_decodes.push_back(addr);
                }
            }
        }
    }

    fn remove_decode(&mut self, addr: usize) {
        if let Some(state) = self.decodes.remove(&addr)
            && let Some((job_id, _)) = state.in_flight
        {
            self.in_flight_jobs.remove(&job_id);
        }
    }

    /// Cancels the loads that no resource waits for anymore, and forgets
    /// the resources no tile holds.
    pub(crate) fn sweep(&mut self) {
        self.loads.retain(|_, load| {
            load.waiters.retain(|waiter| waiter.strong_count() > 0);
            !load.waiters.is_empty()
        });
        let dead_decodes: Vec<usize> = self
            .decodes
            .iter()
            .filter_map(|(&addr, state)| (state.resource.strong_count() == 0).then_some(addr))
            .collect();
        for addr in dead_decodes {
            self.remove_decode(addr);
        }
        self.queued_decodes.retain(|addr| self.decodes.contains_key(addr));
        self.resources.retain(|_, resource| resource.strong_count() > 0);
        self.failed_layouts.retain(|_, resource| resource.strong_count() > 0);
    }

    fn report_if_still_unreported(&mut self, resource: &LayerResource, error: &Error) {
        if let Some(epoch) = self.active_still
            && resource.reported_still() < epoch
        {
            resource.set_reported_still(epoch);
            self.events.push(RendererEvent::ResourceError(error.clone()));
        }
    }

    fn fail(&mut self, resource: &LayerResource, error: &Error, retry: bool) {
        tracing::error!(
            target: log_target::STYLE,
            layer_type = resource.layer_type().style_type().info().name,
            url = resource.url(),
            error = %error,
            "Failed to load a layer resource"
        );
        if let Some(epoch) = self.active_still {
            resource.set_reported_still(epoch);
        }
        self.events.push(RendererEvent::ResourceError(error.clone()));
        self.set_state(resource, ResourceState::Failed { retry, error: error.clone() });
    }

    fn set_state(&mut self, resource: &LayerResource, state: ResourceState) {
        self.revision += 1;
        resource.set_state(state, self.revision);
    }
}

fn load_result(response: Response) -> LoadResult {
    match response.error {
        Some(error) => {
            let retry = matches!(error.reason, Reason::Connection | Reason::Server | Reason::RateLimit);
            Err(LoadFailure { error: Error::failed(error.message), retry })
        }
        None if response.no_content => {
            Err(LoadFailure { error: Error::failed("the response has no content"), retry: false })
        }
        None => Ok(response.data.unwrap_or_default()),
    }
}

#[cfg(test)]
#[path = "layer_resources_test.rs"]
mod tests;
