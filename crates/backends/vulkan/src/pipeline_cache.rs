// What a GPU's pipeline cache held when a `VulkanGpu` on it last saved it,
// which seeds the pipeline cache of the next one: the renderer of each map
// makes the same pipelines. It is kept in memory for the process, and in the
// disk cache (`mln_gfx::disk_cache`) for the next process, which then makes
// its pipelines without compiling their shaders again.
//
// The data is kept for a GPU and driver: its vendor and device IDs, driver
// version and pipeline cache UUID, which the data's own header names too. The
// driver checks that header again when it reads the data, and ignores data of
// another GPU or driver.

mod saver;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use ash::vk;
use mln_gfx::disk_cache::{self, DiskCache};
use mln_gfx::util_hash::HashMap;
use parking_lot::Mutex;

use self::saver::Saver;
use crate::log_target;

/// How long after a renderer's last new pipeline its pipeline cache is
/// saved, so that a process that ends without dropping the renderer, as a
/// mobile app's often does, keeps its pipelines.
const SAVE_DELAY: Duration = Duration::from_secs(1);

const CLEAN: u8 = 0;
const SCHEDULED: u8 = 1;
const DIRTY: u8 = 2;

/// A `VkPipelineCache` owned by a Vulkan `Device`, shared across every
/// `VulkanGpu` on it, saved off the render thread once pipelines settle and
/// flushed synchronously when the device drops.
pub(crate) struct DevicePipelineCache {
    save_id: u64,
    cache: Mutex<Option<vk::PipelineCache>>,
    state: Arc<AtomicU8>,
}

impl DevicePipelineCache {
    pub(crate) fn new() -> DevicePipelineCache {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        DevicePipelineCache {
            save_id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            cache: Mutex::new(None),
            state: Arc::new(AtomicU8::new(CLEAN)),
        }
    }

    /// The device's shared pipeline cache, created on first use from the
    /// process's or disk cache's seed.
    pub(crate) fn get_or_create(
        &self,
        device: &ash::Device,
        properties: &vk::PhysicalDeviceProperties,
    ) -> Result<vk::PipelineCache, vk::Result> {
        let mut slot = self.cache.lock();
        if let Some(cache) = *slot {
            return Ok(cache);
        }
        let seed = seed(properties);
        // SAFETY: the driver checks the seed's header and ignores data of
        // another GPU or driver.
        let cache =
            unsafe { device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default().initial_data(&seed), None) }?;
        *slot = Some(cache);
        Ok(cache)
    }

    /// Marks the cache as holding pipelines created since the last save was
    /// scheduled.
    pub(crate) fn mark_dirty(&self) {
        self.state.store(DIRTY, Ordering::Release);
    }

    /// Schedules a debounced background save when new pipelines have been
    /// added since the last schedule.
    ///
    /// # Safety
    ///
    /// `device` and `properties` belong to the owning device, and
    /// [`teardown`](Self::teardown) must run on the same `device` before
    /// `device` is destroyed or released to a host.
    pub(crate) unsafe fn schedule_save(&self, device: &ash::Device, properties: &vk::PhysicalDeviceProperties) {
        if self.state.compare_exchange(DIRTY, SCHEDULED, Ordering::AcqRel, Ordering::Relaxed).is_err() {
            return;
        }
        let Some(cache) = *self.cache.lock() else {
            self.state.store(CLEAN, Ordering::Release);
            return;
        };
        let Some(saver) = &*SAVER else {
            // Leave dirty so `teardown` flushes synchronously on drop.
            self.state.store(DIRTY, Ordering::Release);
            return;
        };
        let device = device.clone();
        let properties = *properties;
        let state = Arc::clone(&self.state);
        saver.schedule(
            self.save_id,
            SAVE_DELAY,
            Arc::new(move || {
                // Transition `SCHEDULED -> CLEAN` before reading the cache so
                // a pipeline created concurrently leaves `DIRTY` intact.
                let _ = state.compare_exchange(SCHEDULED, CLEAN, Ordering::AcqRel, Ordering::Relaxed);
                // SAFETY: `teardown` waits for `saver.cancel(save_id)` before
                // destroying `cache` or releasing `device`, and Vulkan allows
                // reading a pipeline cache while another thread creates
                // pipelines through it.
                match unsafe { device.get_pipeline_cache_data(cache) } {
                    Ok(data) => save(&properties, data),
                    Err(error) => {
                        tracing::debug!(target: log_target::RENDER, %error, "the pipeline cache's data is unavailable");
                    }
                }
            }),
        );
    }

    /// Cancels any pending save, waits for any running save to return,
    /// flushes unsaved pipelines synchronously, and destroys the cache.
    ///
    /// # Safety
    ///
    /// No other thread is creating pipelines through this cache, and `device`
    /// is the device that created it.
    pub(crate) unsafe fn teardown(&self, device: &ash::Device, properties: &vk::PhysicalDeviceProperties) {
        let pending = SAVER.as_ref().is_some_and(|saver| saver.cancel(self.save_id));
        let Some(cache) = self.cache.lock().take() else {
            return;
        };
        let dirty = self.state.swap(CLEAN, Ordering::AcqRel) != CLEAN;
        // SAFETY: `cancel` waited for any background save to return and the
        // caller guarantees no renderers remain on this device.
        unsafe {
            if (pending || dirty)
                && let Ok(data) = device.get_pipeline_cache_data(cache)
            {
                save(properties, data);
            }
            device.destroy_pipeline_cache(cache, None);
        }
    }
}

/// A GPU and driver whose pipeline cache data is kept: its vendor ID,
/// device ID, driver version and pipeline cache UUID.
type Key = [u8; 12 + vk::UUID_SIZE];

/// A GPU's pipeline cache data.
struct Saved {
    /// The data last saved or loaded.
    data: Vec<u8>,
    /// The disk cache's directory that holds data of this length: where it
    /// was last written to or read from.
    persisted: Option<(PathBuf, usize)>,
}

/// The data of each GPU's pipeline cache.
static PIPELINE_CACHES: Mutex<Option<HashMap<Key, Saved>>> = Mutex::new(None);

/// The saver of the renderers' pipeline caches, if its thread started.
static SAVER: LazyLock<Option<Saver>> = LazyLock::new(Saver::new);

fn key(properties: &vk::PhysicalDeviceProperties) -> Key {
    let mut key = [0; 12 + vk::UUID_SIZE];
    key[..4].copy_from_slice(&properties.vendor_id.to_le_bytes());
    key[4..8].copy_from_slice(&properties.device_id.to_le_bytes());
    key[8..12].copy_from_slice(&properties.driver_version.to_le_bytes());
    key[12..].copy_from_slice(&properties.pipeline_cache_uuid);
    key
}

/// The disk cache's entry of `key`.
fn entry_name(key: &Key) -> String {
    disk_cache::entry_name("pipelines", key)
}

/// The data a new pipeline cache on the GPU of `properties` starts from:
/// what was last saved in this process, or else in the disk cache. Empty
/// without either.
fn seed(properties: &vk::PhysicalDeviceProperties) -> Vec<u8> {
    seed_from(properties, DiskCache::open("vulkan").as_ref())
}

/// Saves `data` of a pipeline cache on the GPU of `properties` for the next
/// pipeline cache on it, and writes it to the disk cache unless the disk
/// cache holds data of its length already.
fn save(properties: &vk::PhysicalDeviceProperties, data: Vec<u8>) {
    save_to(properties, data, DiskCache::open("vulkan").as_ref());
}

fn seed_from(properties: &vk::PhysicalDeviceProperties, disk: Option<&DiskCache>) -> Vec<u8> {
    let key = key(properties);
    let mut caches = PIPELINE_CACHES.lock();
    let caches = caches.get_or_insert_default();
    if let Some(saved) = caches.get(&key) {
        return saved.data.clone();
    }
    let Some(disk) = disk else { return Vec::new() };
    let Some(data) = disk.load(&entry_name(&key), &key) else { return Vec::new() };
    tracing::debug!(target: log_target::RENDER, len = data.len(), "pipeline cache loaded from disk");
    let persisted = Some((disk.path().to_owned(), data.len()));
    caches.insert(key, Saved { data: data.clone(), persisted });
    data
}

fn save_to(properties: &vk::PhysicalDeviceProperties, data: Vec<u8>, disk: Option<&DiskCache>) {
    let key = key(properties);
    let mut caches = PIPELINE_CACHES.lock();
    let saved = caches.get_or_insert_default().entry(key).or_insert(Saved { data: Vec::new(), persisted: None });
    // The data grows with each pipeline added. Some drivers, such as
    // MoltenVK, write the same pipelines in another order each time, so data
    // of the length on disk is taken to hold the same pipelines. Written
    // holding the lock, so that the file ends with the data saved last.
    if let Some(disk) = disk {
        let target = (disk.path().to_owned(), data.len());
        if saved.persisted.as_ref() != Some(&target) && disk.store(&entry_name(&key), &key, &data) {
            saved.persisted = Some(target);
        }
    }
    saved.data = data;
}

/// The disk cache's data for the GPU of `properties`.
#[cfg(test)]
pub(crate) fn stored(properties: &vk::PhysicalDeviceProperties) -> Option<Vec<u8>> {
    let key = key(properties);
    DiskCache::open("vulkan")?.load(&entry_name(&key), &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties(uuid: u8) -> vk::PhysicalDeviceProperties {
        vk::PhysicalDeviceProperties {
            vendor_id: 0x1234,
            device_id: 0x5678,
            driver_version: 42,
            pipeline_cache_uuid: [uuid; vk::UUID_SIZE],
            ..vk::PhysicalDeviceProperties::default()
        }
    }

    // Each test uses UUIDs of its own: the in-memory caches are the
    // process's.

    #[test]
    fn saved_data_seeds_the_next_process() {
        let dir = tempfile::tempdir().unwrap();
        let disk = DiskCache::at(dir.path().to_owned());
        let gpu = properties(1);
        assert_eq!(seed_from(&gpu, Some(&disk)), Vec::<u8>::new());
        save_to(&gpu, b"pipelines".to_vec(), Some(&disk));
        assert_eq!(seed_from(&gpu, Some(&disk)), b"pipelines");

        // A new process: nothing in memory.
        PIPELINE_CACHES.lock().get_or_insert_default().remove(&key(&gpu));
        assert_eq!(seed_from(&gpu, Some(&disk)), b"pipelines");
    }

    #[test]
    fn data_of_another_gpu_or_driver_is_not_a_seed() {
        let dir = tempfile::tempdir().unwrap();
        let disk = DiskCache::at(dir.path().to_owned());
        let gpu = properties(2);
        save_to(&gpu, b"pipelines".to_vec(), Some(&disk));
        let other_uuid = properties(3);
        let other_driver = vk::PhysicalDeviceProperties { driver_version: 43, ..gpu };
        let other_device = vk::PhysicalDeviceProperties { device_id: 0x5679, ..gpu };
        for other in [other_uuid, other_driver, other_device] {
            assert_eq!(seed_from(&other, Some(&disk)), Vec::<u8>::new());
        }
    }

    #[test]
    fn an_entry_of_another_key_under_the_same_name_is_not_a_seed() {
        let dir = tempfile::tempdir().unwrap();
        let disk = DiskCache::at(dir.path().to_owned());
        let gpu = properties(4);
        disk.store(&entry_name(&key(&gpu)), b"another key", b"pipelines");
        assert_eq!(seed_from(&gpu, Some(&disk)), Vec::<u8>::new());
    }

    #[test]
    fn data_of_the_saved_length_is_not_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let disk = DiskCache::at(dir.path().to_owned());
        let gpu = properties(5);
        save_to(&gpu, b"pipelines".to_vec(), Some(&disk));
        let path = dir.path().join(entry_name(&key(&gpu)));
        std::fs::remove_file(&path).unwrap();
        save_to(&gpu, b"pipelines".to_vec(), Some(&disk));
        save_to(&gpu, b"linespipe".to_vec(), Some(&disk));
        assert!(!path.exists());
        save_to(&gpu, b"more pipelines".to_vec(), Some(&disk));
        assert!(path.exists());
    }

    #[test]
    fn without_a_disk_cache_data_stays_in_memory() {
        let gpu = properties(6);
        save_to(&gpu, b"pipelines".to_vec(), None);
        assert_eq!(seed_from(&gpu, None), b"pipelines");
    }

    #[test]
    fn data_saved_while_the_disk_cache_was_off_is_written_once_it_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let gpu = properties(7);
        disk_cache::set_directory(None);
        save(&gpu, b"pipelines".to_vec());
        disk_cache::set_directory(Some(dir.path().to_owned()));
        save(&gpu, b"pipelines".to_vec());
        assert_eq!(stored(&gpu).as_deref(), Some(&b"pipelines"[..]));
    }

    #[test]
    fn data_is_written_to_each_directory_the_disk_cache_moves_to() {
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let gpu = properties(8);
        for dir in [&first, &second] {
            save_to(&gpu, b"pipelines".to_vec(), Some(&DiskCache::at(dir.path().to_owned())));
        }
        for dir in [&first, &second] {
            assert!(dir.path().join(entry_name(&key(&gpu))).exists(), "{}", dir.path().display());
        }
    }

    #[test]
    fn a_failed_write_is_retried_by_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let gpu = properties(9);
        // A disk cache whose directory is a file, which can't be made.
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"").unwrap();
        save_to(&gpu, b"pipelines".to_vec(), Some(&DiskCache::at(blocked.clone())));
        std::fs::remove_file(&blocked).unwrap();
        save_to(&gpu, b"pipelines".to_vec(), Some(&DiskCache::at(blocked.clone())));
        assert!(blocked.join(entry_name(&key(&gpu))).exists());
    }
}
