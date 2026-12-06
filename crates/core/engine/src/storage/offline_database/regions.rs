// Offline region management, region resources, and sideloaded database merging.

use rusqlite::{Row, params};

use super::resources::{CACHING_COLUMNS, DatabaseSizeChangeStats, read_caching};
use super::{Begin, DatabaseError, DbResult, OfflineDatabase, Stored, Table, exec};
use crate::log_target;
use crate::storage::chrono::{Timestamp, now};
use crate::storage::merge_sideloaded::MERGE_SIDELOADED_DATABASE_SQL;
use crate::storage::offline::{
    OfflineRegion, OfflineRegionDefinition, OfflineRegionExpiry, OfflineRegionMetadata, OfflineRegionStatus,
    OfflineRegions, decode_offline_region_definition, encode_offline_region_definition,
};
use crate::storage::resource::{Kind, Resource};
use crate::storage::response::{Caching, Response};

impl OfflineDatabase {
    /// Makes the region's copies stale, so maps revalidate them when they
    /// next use them and its next download refreshes them. See `invalidate`.
    pub fn invalidate_region(&mut self, region_id: i64) -> DbResult<()> {
        let result = self.invalidate(
            "id IN (SELECT tile_id FROM region_tiles WHERE region_id = ?1)",
            "id IN (SELECT resource_id FROM region_resources WHERE region_id = ?1)",
            params![region_id],
        );
        self.report(result, "invalidate region")
    }

    /// The regions that `sql` selects: their id, definition and description. A region whose
    /// definition is malformed fails, or, with `skip_malformed`, is left out.
    fn read_regions(
        &mut self,
        sql: &str,
        params: impl rusqlite::Params,
        skip_malformed: bool,
    ) -> DbResult<OfflineRegions> {
        let rows = {
            let mut stmt = self.db()?.prepare_cached(sql)?;
            let mut rows = stmt.query(params)?;
            let mut result = Vec::new();
            while let Some(row) = rows.next()? {
                result.push((row.get(0)?, text_or_blob(row, 1)?, text_or_blob(row, 2)?));
            }
            result
        };
        let mut regions = OfflineRegions::new();
        for (id, definition, metadata) in rows {
            let definition = match decode_offline_region_definition(&definition) {
                Ok(definition) => definition,
                Err(e) if skip_malformed => {
                    tracing::error!(target: log_target::GENERAL, error = %e.message, "Skipping a malformed offline region");
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            regions.push(OfflineRegion { id, definition, metadata });
        }
        Ok(regions)
    }

    /// Every region whose definition can be read.
    pub(crate) fn list_regions(&mut self) -> DbResult<OfflineRegions> {
        let result = self.read_regions("SELECT id, definition, description FROM regions", [], true);
        self.report(result, "list regions")
    }

    /// The region `region_id`, or `None` when the database has none.
    pub(crate) fn region(&mut self, region_id: i64) -> DbResult<Option<OfflineRegion>> {
        let sql = "SELECT id, definition, description FROM regions WHERE id = ?1";
        let result = self.read_regions(sql, params![region_id], false).map(|regions| regions.into_iter().next());
        self.report(result, "get region")
    }

    /// Creates a region without resources.
    pub fn create_region(
        &mut self,
        definition: &OfflineRegionDefinition,
        metadata: &OfflineRegionMetadata,
    ) -> DbResult<OfflineRegion> {
        let result = (|| -> DbResult<OfflineRegion> {
            self.check_flags()?;
            self.execute(
                "INSERT INTO regions (definition, description) VALUES (?1, ?2)",
                params![encode_offline_region_definition(definition), metadata_blob(metadata)],
            )?;
            Ok(OfflineRegion {
                id: self.last_insert_row_id()?,
                definition: definition.clone(),
                metadata: metadata.clone(),
            })
        })();
        self.report(result, "create region")
    }

    /// How long the region's stored resources stay usable.
    pub(crate) fn region_expiry(&mut self, region_id: i64) -> DbResult<OfflineRegionExpiry> {
        let result = (|| -> DbResult<OfflineRegionExpiry> {
            let mut sql = Vec::new();
            for table in [Table::Tiles, Table::Resources] {
                let (name, (regions, id)) = (table.name(), table.regions());
                sql.push(format!(
                    "SELECT {CACHING_COLUMNS} FROM {regions} AS held JOIN {name} ON {name}.id = held.{id} \
                     WHERE held.region_id = ?1"
                ));
            }
            let now = now();
            let mut expiry = OfflineRegionExpiry::default();
            let mut stmt = self.db()?.prepare_cached(&sql.join(" UNION ALL "))?;
            let mut rows = stmt.query(params![region_id])?;
            while let Some(row) = rows.next()? {
                let caching = read_caching(row, 0)?;
                let earliest = |a: Option<Timestamp>, b: Option<Timestamp>| a.into_iter().chain(b).min();
                expiry.stale_after = earliest(expiry.stale_after, caching.expires);
                expiry.usable_offline_until = earliest(expiry.usable_offline_until, caching.usable_until());
                expiry.stale_resource_count += u64::from(!caching.is_fresh(now));
                expiry.unusable_resource_count += u64::from(!caching.is_usable(now));
            }
            Ok(expiry)
        })();
        self.report(result, "get region expiry")
    }

    pub(crate) fn merge_database(&mut self, side_database_path: &str) -> Result<OfflineRegions, DatabaseError> {
        self.check_flags()?;

        match self.execute("ATTACH DATABASE ?1 AS side", params![side_database_path]) {
            Ok(_) => {}
            Err(e @ DatabaseError::Sqlite { code, .. }) => {
                tracing::error!(
                    target: log_target::DATABASE,
                    code = i64::from(code & 0xff),
                    path = side_database_path,
                    error = %e,
                    "Can't attach the database to merge"
                );
                return Err(e);
            }
            Err(e) => return Err(e),
        }

        let result = (|| -> DbResult<OfflineRegions> {
            // A sideloaded database has the main database's version, 6.
            let side_user_version = self.pragma_i64("PRAGMA side.user_version")?;
            let main_user_version = self.pragma_i64("PRAGMA user_version")?;
            if side_user_version != main_user_version {
                return Err(DatabaseError::Failed("Merge database has incorrect user_version".to_owned()));
            }

            self.with_transaction(Begin::Deferred, |this| {
                exec(this.db()?, MERGE_SIDELOADED_DATABASE_SQL)?;
                Ok(())
            })?;

            let sql = "SELECT DISTINCT r.id, r.definition, r.description FROM side.regions sr \
                       JOIN regions r ON sr.definition = r.definition AND sr.description IS r.description \
                       ORDER BY r.id";
            let result = self.read_regions(sql, [], false)?;
            exec(self.db()?, "DETACH DATABASE side")?;
            Ok(result)
        })();

        match result {
            Err(e) => {
                exec(self.db()?, "DETACH DATABASE side")?;
                tracing::error!(target: log_target::DATABASE, error = %e, "Merging the database failed");
                Err(e)
            }
            result => result,
        }
    }

    pub(crate) fn update_metadata(
        &mut self,
        region_id: i64,
        metadata: &OfflineRegionMetadata,
    ) -> Result<OfflineRegionMetadata, DatabaseError> {
        let result = (|| -> DbResult<OfflineRegionMetadata> {
            self.check_flags()?;

            self.execute(
                "UPDATE regions SET description = ?1 \
                 WHERE id = ?2",
                params![metadata_blob(metadata), region_id],
            )?;

            Ok(metadata.clone())
        })();
        self.report(result, "update region metadata")
    }

    pub(crate) fn delete_region(&mut self, region: &OfflineRegion) -> DbResult<()> {
        let result = (|| -> DbResult<()> {
            self.check_flags()?;
            // Eviction uses the stored timestamps if this fails.
            self.flush_accessed();

            self.execute("DELETE FROM regions WHERE id = ?", params![region.id])?;

            // Unshared copies of the deleted region now belong to the ambient
            // cache, so recompute its size before snapshotting page counts.
            self.current_ambient_cache_size = None;
            self.ambient_cache_size()?;

            let stats = DatabaseSizeChangeStats::new(self)?;
            self.evict(0, &stats, false)?;
            if self.autopack {
                self.vacuum()?;
            }
            self.update_ambient_cache_size(&stats)?;
            Ok(())
        })();
        self.report(result, "delete region")
    }

    /// The stored copy of `resource`, with its stored size, whether or not
    /// the ambient cache is enabled.
    pub(crate) fn region_resource(&mut self, resource: &Resource) -> Option<(Response, u64)> {
        let result = self.get_internal(resource);
        self.report(result, "read region resource").ok().flatten()
    }

    /// The stored size and caching rules of the copy of `resource`; `None`
    /// without one, or for a copy without data.
    pub(crate) fn check_region_resource(&mut self, resource: &Resource) -> Option<(u64, Caching)> {
        let result = self.has_internal(resource);
        self.report(result, "query region resource").ok().flatten()
    }

    #[cfg(test)]
    pub(crate) fn put_region_resource(&mut self, region_id: i64, resource: &Resource, response: &Response) -> u64 {
        let result = (|| -> DbResult<u64> {
            self.check_flags()?;

            if self.db.is_none() {
                self.initialize()?;
            }
            self.with_transaction(Begin::Deferred, |this| {
                this.put_region_resource_internal(region_id, resource, response)
            })
        })();
        result.unwrap_or_else(|e| {
            self.handle_error(&e, "write region resource");
            0
        })
    }

    pub(crate) fn put_region_resources(
        &mut self,
        region_id: i64,
        resources: &[(Resource, Response)],
        status: &mut OfflineRegionStatus,
    ) {
        let result = (|| -> DbResult<()> {
            self.check_flags()?;

            if self.db.is_none() {
                self.initialize()?;
            }
            // Accumulate all statistics locally first before adding them to
            // the OfflineRegionStatus object to ensure correctness when the
            // transaction fails.
            let mut completed_resource_count = 0u64;
            let mut completed_resource_size = 0u64;
            let mut completed_tile_count = 0u64;
            let mut completed_tile_size = 0u64;

            self.with_transaction(Begin::Deferred, |this| {
                for (resource, response) in resources {
                    let resource_size = this.put_region_resource_internal(region_id, resource, response)?;
                    completed_resource_count += 1;
                    completed_resource_size += resource_size;
                    if resource.kind == Kind::Tile {
                        completed_tile_count += 1;
                        completed_tile_size += resource_size;
                    }
                }
                Ok(())
            })?;

            status.completed_resource_count += completed_resource_count;
            status.completed_resource_size += completed_resource_size;
            status.completed_tile_count += completed_tile_count;
            status.completed_tile_size += completed_tile_size;
            Ok(())
        })();
        if let Err(e) = result {
            self.handle_error(&e, "write region resources");
        }
    }

    fn put_region_resource_internal(
        &mut self,
        region_id: i64,
        resource: &Resource,
        response: &Response,
    ) -> DbResult<u64> {
        self.check_flags()?;

        let mut size = self.put_internal(resource, response, false)?.1;
        if response.not_modified {
            // A 304 keeps the stored data, so report the size it takes up.
            size = self.has_internal(resource)?.map_or(0, |(stored, _)| stored);
        }
        self.mark_used(region_id, resource)?;
        Ok(size)
    }

    /// Adds `resource`, which the database holds, to the region.
    fn mark_used(&mut self, region_id: i64, resource: &Resource) -> DbResult<()> {
        self.check_flags()?;
        match Stored::of(resource) {
            Stored::Tile(t) => self.execute(
                "INSERT OR IGNORE INTO region_tiles (region_id, tile_id) SELECT ?, id FROM tiles \
                 WHERE url_template = ? AND pixel_ratio = ? AND x = ? AND y = ? AND z = ?",
                params![region_id, t.url_template, t.pixel_ratio, t.x, t.y, t.z],
            )?,
            Stored::Resource { url, .. } => self.execute(
                "INSERT OR IGNORE INTO region_resources (region_id, resource_id) SELECT ?, id FROM resources \
                 WHERE url = ?",
                params![region_id, url],
            )?,
        };
        Ok(())
    }

    pub(crate) fn mark_used_resources(&mut self, region_id: i64, resources: &[Resource]) {
        let result = (|| -> DbResult<()> {
            if self.db.is_none() {
                self.initialize()?;
            }
            self.with_transaction(Begin::Deferred, |this| {
                for resource in resources {
                    this.mark_used(region_id, resource)?;
                }
                Ok(())
            })
        })();
        if let Err(e) = result {
            self.handle_error(&e, "mark resources as used");
        }
    }

    #[cfg(test)]
    pub(crate) fn region_definition(&mut self, region_id: i64) -> Result<OfflineRegionDefinition, DatabaseError> {
        let result = (|| -> DbResult<OfflineRegionDefinition> {
            // A missing region reads as an empty, malformed definition.
            let definition = self
                .query_row("SELECT definition FROM regions WHERE id = ?1", params![region_id], |row| {
                    text_or_blob(row, 0)
                })?
                .unwrap_or_default();

            Ok(decode_offline_region_definition(&definition)?)
        })();
        self.report(result, "load region")
    }

    /// The number and size of the resources that the region holds, tiles
    /// included, and of its tiles.
    pub(crate) fn region_completed_status(&mut self, region_id: i64) -> DbResult<OfflineRegionStatus> {
        let result = (|| -> DbResult<OfflineRegionStatus> {
            let mut status = OfflineRegionStatus::default();
            for table in [Table::Tiles, Table::Resources] {
                let (name, (regions, id)) = (table.name(), table.regions());
                let (count, size) = self
                    .query_row(
                        &format!(
                            "SELECT COUNT(*), IFNULL(SUM(LENGTH(data)), 0) FROM {regions} \
                             JOIN {name} ON {name}.id = {regions}.{id} WHERE region_id = ?1"
                        ),
                        params![region_id],
                        |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64)),
                    )?
                    .unwrap_or_default();
                status.completed_resource_count += count;
                status.completed_resource_size += size;
                if matches!(table, Table::Tiles) {
                    status.completed_tile_count = count;
                    status.completed_tile_size = size;
                }
            }
            Ok(status)
        })();
        self.report(result, "get region status")
    }
}

/// The bytes of a TEXT or BLOB column, such as a region's definition and
/// metadata; empty for NULL.
fn text_or_blob(row: &Row<'_>, index: usize) -> DbResult<Vec<u8>> {
    Ok(row.get_ref(index)?.as_bytes_or_null()?.unwrap_or_default().to_vec())
}

/// The metadata as a blob to bind. Empty metadata is stored as NULL.
fn metadata_blob(metadata: &OfflineRegionMetadata) -> Option<&[u8]> {
    if metadata.is_empty() { None } else { Some(metadata.as_slice()) }
}
