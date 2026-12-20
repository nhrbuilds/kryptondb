//! Document reads and query planning.

use super::*;

/// The byte lane's answer with its walk counts: the records it returned and
/// what the walk read, fetched and returned.
pub type CountedArcs = (
    Vec<Arc<crate::raw::StoredDoc>>,
    crate::collection::WalkCounts,
);

/// The covered lane's answer with its walk counts: the projected documents
/// it built from the index's keys, and the keys it read.
pub type CountedDocs = (Vec<Document>, crate::collection::WalkCounts);

/// The covered lane's answer with its walk counts: the result documents' own
/// BYTES, and the keys the walk read.
pub type CountedBytes = (Vec<Vec<u8>>, crate::collection::WalkCounts);

impl Engine {
    pub fn find_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_with_opts(db_name, coll_name, filter, limit, skip, None, None, None)
    }

    pub fn find_all_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_all_documents_in(db_name, coll_name, filter, None)
    }

    /// Collection scan without the single-batch cap. `snapshot` overrides the
    /// live database (session snapshot reads).
    pub fn find_all_documents_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_all_documents_collated_in(db_name, coll_name, filter, snapshot, None)
    }

    /// The collection's default collation, if it has one. A query that
    /// passes no collation of its own inherits it; `None` is simple byte
    /// order.
    ///
    /// A caller that answers one filter two ways needs to know whether the
    /// two agree: the planner's fast path inherits the collection's
    /// default collation, a pipeline that carries only the command's
    /// collation does not.
    pub fn collection_default_collation(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
    ) -> Option<std::sync::Arc<MongodCollator>> {
        match snapshot {
            Some(db) => db
                .get_collection(coll_name)
                .and_then(|c| c.default_collation.clone()),
            None => {
                let h = self.get_handle(db_name)?;
                let db = h.read();
                db.get_collection(coll_name)
                    .and_then(|c| c.default_collation.clone())
            }
        }
    }

    /// A sorted find served by a sort-matching index's own order, mongod's
    /// index scan (backward for descending), whose tie order the in-memory
    /// stable sort cannot reproduce. `Ok(None)` when no index can serve the
    /// sort: the caller materializes and sorts instead.
    pub fn find_sorted_via_index_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        skip: Option<i64>,
        sort: &Document,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Option<Vec<Document>>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let sorted = match snapshot {
            Some(db) => db
                .get_collection(coll_name)
                .ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
                .find_via_sort_index(filter, sort, skip, collation),
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name)
                    .ok_or_else(|| {
                        EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                    })?
                    .find_via_sort_index(filter, sort, skip, collation)
            }
        };
        Ok(sorted)
    }

    /// [`Engine::find_all_documents_in`] with a query collation (which wins
    /// over the collection's default). Matches are locale-aware when one
    /// applies.
    pub fn find_all_documents_collated_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_all_documents_collated_hinted_in(
            db_name,
            coll_name,
            filter,
            snapshot,
            &crate::collation::CollationChoice::from_option(collation),
            None,
        )
    }

    pub fn find_all_documents_collated_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        collation: &crate::collation::CollationChoice,
        hint: Option<&crate::collection::IndexHint>,
    ) -> Result<Vec<Document>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        let unpacked = coll
            .options
            .timeseries
            .as_ref()
            .map(|spec| self.unpack_timeseries_state(db_name, coll_name, snapshot, spec));
        let coll_ref = unpacked.as_ref().unwrap_or(coll.as_ref());
        let effective = collation.resolve(&coll.default_collation);
        let extras = coll_ref.plan_extras(filter)?;
        let docs = crate::js::with_where_scope(|| {
            coll_ref.find_all_extras_hinted(filter, effective.as_ref(), &extras, hint)
        });
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        // An `$expr` runtime error is mongod's error, not a non-match.
        if let Some((code, message)) = crate::document::take_expr_error() {
            return Err(EngineError::QueryPlan { code, message });
        }
        self.record_reads(db_name, coll_name, &docs);
        Ok(docs)
    }

    /// Every matching record as an UNMATERIALIZED handle, ordered by the
    /// encoded sort keys, the byte lane a no-limit sorted find rides, so
    /// the caller pages and parses afterwards instead of sorting whole
    /// documents. `Ok(None)` takes the parsed lane: a collation (the
    /// collator orders strings the encoded keys cannot), a `$meta` sort
    /// term, or a value the byte reader could not encode.
    pub fn find_sorted_arcs_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        sort: &Document,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Option<Vec<std::sync::Arc<crate::raw::StoredDoc>>>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        validate_sort(sort).map_err(EngineError::InvalidQuery)?;
        if collation.is_some() {
            return Ok(None);
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        // A collection default collation orders strings too: the parsed
        // lane answers it.
        if coll.default_collation.is_some() {
            return Ok(None);
        }
        let unpacked = coll
            .options
            .timeseries
            .as_ref()
            .map(|spec| self.unpack_timeseries_state(db_name, coll_name, snapshot, spec));
        let coll_ref = unpacked.as_ref().unwrap_or(coll.as_ref());
        let extras = coll_ref.plan_extras(filter)?;
        if extras.text.is_some() || extras.geo.is_some() {
            return Ok(None);
        }
        let arcs = match coll_ref.scan_sorted_bytes(filter, sort, &extras) {
            Some(arcs) => arcs,
            None => return Ok(None),
        };
        // An `$expr` runtime error is mongod's error, not a non-match.
        if let Some((code, message)) = crate::document::take_expr_error() {
            return Err(EngineError::QueryPlan { code, message });
        }
        if self.read_log.is_some() {
            let dks = arcs
                .iter()
                .map(|d| {
                    crate::raw::id_key_of_stored(d.as_bytes())
                        .unwrap_or_else(|| crate::document::id_key(&Bson::Null))
                })
                .collect::<Vec<_>>();
            self.record_read_ids(db_name, coll_name, dks);
        }
        Ok(Some(arcs))
    }

    /// A sorted page as record handles, reading the sort keys off each
    /// record's BYTES and keeping only what a top-k heap retains.
    ///
    /// This is the shape a `[$match]? $sort [$skip]? [$limit]?` aggregation
    /// takes. Materializing every source document first — the parsed lane —
    /// cost ~1s at 500k inputs before the sort ran; a top-k heap over byte
    /// keys costs a scan and materializes only the survivors.
    ///
    /// `None` means the byte lane cannot serve this shape: a collation, a
    /// `$meta` sort term, a text/geo predicate, or a time-series collection.
    /// The caller falls back to the parsed lane.
    pub fn find_sorted_page_arcs_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        sort: &Document,
        skip: usize,
        limit: Option<usize>,
        snapshot: Option<&DatabaseState>,
        collation: Option<&MongodCollator>,
    ) -> Result<Option<Vec<std::sync::Arc<crate::raw::StoredDoc>>>, EngineError> {
        self.find_sorted_page_arcs_hinted_in(
            db_name, coll_name, filter, sort, skip, limit, snapshot, collation, None,
        )
    }

    pub fn find_sorted_page_arcs_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        sort: &Document,
        skip: usize,
        limit: Option<usize>,
        snapshot: Option<&DatabaseState>,
        collation: Option<&MongodCollator>,
        hint: Option<&crate::collection::IndexHint>,
    ) -> Result<Option<Vec<std::sync::Arc<crate::raw::StoredDoc>>>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        validate_sort(sort).map_err(EngineError::InvalidQuery)?;
        if collation.is_some() {
            return Ok(None);
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        // A collection default collation orders strings too: the parsed lane
        // answers it.
        if coll.default_collation.is_some() || coll.options.timeseries.is_some() {
            return Ok(None);
        }
        let extras = coll.plan_extras(filter)?;
        if extras.text.is_some() || extras.geo.is_some() {
            return Ok(None);
        }
        // A sort an index can serve IS the walk: it reads the index in order
        // and stops once the page is full, so a top-100 over 500k documents
        // reads ~100 index entries instead of scanning and sorting everything.
        // Measured against mongod 9.0.9 on this shape: 2.0 ms against 508 ms.
        // A filter selective enough that sorting its own matches is cheaper
        // takes the filter's index instead (mongod's blocking-sort plan).
        let limit_i64 = limit.map(|l| l as i64);
        let skip_i64 = Some(skip as i64);
        if let Some(h) = hint {
            if let Some((arcs, _)) = coll.find_arcs_counted_hinted(
                filter,
                limit_i64,
                skip_i64,
                Some(sort),
                None,
                Some(h),
            ) {
                return Ok(Some(arcs));
            }
        } else if let Some((arcs, _)) =
            coll.find_sorted_arcs_planned(filter, sort, skip_i64, limit_i64, None)
        {
            return Ok(Some(arcs));
        }
        let Some(arcs) = coll.page_sorted_handles(filter, sort, &extras, skip, limit) else {
            return Ok(None);
        };
        if self.read_log.is_some() {
            let dks = arcs
                .iter()
                .map(|d| {
                    crate::raw::id_key_of_stored(d.as_bytes())
                        .unwrap_or_else(|| crate::document::id_key(&Bson::Null))
                })
                .collect::<Vec<_>>();
            self.record_read_ids(db_name, coll_name, dks);
        }
        Ok(Some(arcs))
    }

    /// The collation a read on this namespace uses: the query's collation
    /// wins; when the query passes none, the collection's default applies.
    /// `None` = simple byte order.
    pub fn effective_collation(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
        choice: &crate::collation::CollationChoice,
    ) -> Option<Arc<MongodCollator>> {
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => {
                let h = self.get_handle(db_name)?;
                let db = h.read();
                db.get_collection(coll_name)
            }
        };
        let default = coll.and_then(|c| c.default_collation.clone());
        choice.resolve(&default)
    }

    pub fn find_with_opts(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_with_opts_in(
            db_name, coll_name, filter, limit, skip, sort, projection, None, collation,
        )
    }

    /// `find` against either the live database or a pinned session snapshot.
    /// The query's collation wins; when the query passes none, the
    /// collection's default collation applies.
    pub fn find_with_opts_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_with_opts_hinted_in(
            db_name,
            coll_name,
            filter,
            limit,
            skip,
            sort,
            projection,
            snapshot,
            &crate::collation::CollationChoice::from_option(collation),
            None,
        )
    }

    pub fn find_with_opts_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        collation: &crate::collation::CollationChoice,
        hint: Option<&crate::collection::IndexHint>,
    ) -> Result<Vec<Document>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        if let Some(s) = sort {
            validate_sort(s).map_err(EngineError::InvalidQuery)?;
        }
        if let Some(p) = projection {
            validate_projection(p).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        let unpacked = coll
            .options
            .timeseries
            .as_ref()
            .map(|spec| self.unpack_timeseries_state(db_name, coll_name, snapshot, spec));
        let coll_ref = unpacked.as_ref().unwrap_or(coll.as_ref());
        let effective = collation.resolve(&coll.default_collation);
        // The full-text and geospatial predicates of the query need the
        // collection's indexes: mongod fails the query when the index it
        // requires is missing.
        let extras = coll_ref.plan_extras(filter)?;
        let docs = crate::js::with_where_scope(|| {
            coll_ref.find_with_opts_extras_hinted(
                filter,
                limit,
                skip,
                sort,
                projection,
                effective.as_ref(),
                &extras,
                hint,
            )
        });
        // A `$where` script that throws for any document fails the whole
        // query (mongod code 139), never a silent partial result.
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        // An `$expr` runtime error is mongod's error, not a non-match.
        if let Some((code, message)) = crate::document::take_expr_error() {
            return Err(EngineError::QueryPlan { code, message });
        }
        self.record_reads(db_name, coll_name, &docs);
        Ok(docs)
    }

    /// The byte lane behind [`Self::find_with_opts_in`]: matched records come
    /// back as `Arc<StoredDoc>`, no parsed clone per match, or `None` when
    /// the query needs a parsed lane (a collection default collation, a
    /// time-series collection, text/geo predicates, `$natural`, an in-memory
    /// sort). Sorting, skipping and limiting follow the same rules as
    /// `find_with_opts_in`; an absent limit means every match.
    pub fn find_arcs_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<Vec<Arc<crate::raw::StoredDoc>>>, EngineError> {
        self.find_arcs_hinted_in(
            db_name, coll_name, filter, limit, skip, sort, snapshot, None,
        )
    }

    pub fn find_arcs_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        hint: Option<&crate::collection::IndexHint>,
    ) -> Result<Option<Vec<Arc<crate::raw::StoredDoc>>>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        if let Some(s) = sort {
            validate_sort(s).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        // Time-series buckets unpack into measured documents, a parsed lane.
        // A collection default collation changes matching, also parsed.
        if coll.options.timeseries.is_some() || coll.default_collation.is_some() {
            return Ok(None);
        }
        let Some((arcs, _counts)) = crate::js::with_where_scope(|| {
            coll.find_arcs_counted_hinted(filter, limit, skip, sort, None, hint)
        }) else {
            return Ok(None);
        };
        // A `$where` script that throws for any document fails the whole
        // query (mongod code 139), never a silent partial result.
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        // An `$expr` runtime error is mongod's error, not a non-match.
        if let Some((code, message)) = crate::document::take_expr_error() {
            return Err(EngineError::QueryPlan { code, message });
        }
        // Transaction read tracking keys the matched records, the way
        // `record_reads` keys parsed matches.
        if self.read_log.is_some() {
            let dks = arcs
                .iter()
                .filter_map(|a| crate::raw::id_key_of_stored(a.as_bytes()));
            self.record_read_ids(db_name, coll_name, dks);
        }
        Ok(Some(arcs))
    }

    /// [`Engine::find_arcs_in`] with the walk's own counts: the index entries
    /// it read, the documents it fetched and the documents it returned.
    /// `explain`'s `executionStats` reports what the query actually did, so
    /// the counts come from the bounded walk -- a limit of 5 reads 5 keys,
    /// and a skip reads `skip + limit` keys while fetching only what it
    /// returns.
    pub fn find_arcs_counted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<CountedArcs>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        if let Some(s) = sort {
            validate_sort(s).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        if coll.options.timeseries.is_some() || coll.default_collation.is_some() {
            return Ok(None);
        }
        Ok(coll.find_arcs_counted(filter, limit, skip, sort, None))
    }

    /// The covered / index-only find, answering with each result document
    /// own BYTES: the lane builds them once, so the reply carries them
    /// without a Document per result and without a second encode.
    pub fn find_covered_bytes_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        projection: &crate::collection::ParsedProjection,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<CountedBytes>, EngineError> {
        self.find_covered_bytes_hinted_in(
            db_name, coll_name, filter, projection, limit, skip, sort, snapshot, None,
        )
    }

    pub fn find_covered_bytes_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        projection: &crate::collection::ParsedProjection,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        hint: Option<&crate::collection::IndexHint>,
    ) -> Result<Option<CountedBytes>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        if coll.options.timeseries.is_some() || coll.default_collation.is_some() {
            return Ok(None);
        }
        Ok(coll.find_covered_bytes_hinted(filter, projection, limit, skip, sort, hint))
    }
    /// The covered / index-only find: the projected documents built from the
    /// index's own keys, with no record fetched (mongod's
    /// `PROJECTION_COVERED`, `totalDocsExamined: 0`). `None` when the query
    /// is not one an index can cover, and the fetch lane answers.
    pub fn find_covered_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        projection: &crate::collection::ParsedProjection,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<CountedDocs>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        if coll.options.timeseries.is_some() || coll.default_collation.is_some() {
            return Ok(None);
        }
        Ok(coll.find_covered(filter, projection, limit, skip, sort))
    }

    /// The full-text and geospatial predicates of a query, bound to the
    /// collection's indexes. A query that needs an index the collection does
    /// not have fails here, like mongod.
    pub fn plan_query_extras(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
        filter: Option<&Document>,
    ) -> Result<crate::collection::QueryExtras, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => match db.get_collection(coll_name) {
                Some(c) => c,
                None => return Ok(crate::collection::QueryExtras::default()),
            },
            None => {
                let Some(h) = self.get_handle(db_name) else {
                    return Ok(crate::collection::QueryExtras::default());
                };
                let db = h.read();
                match db.get_collection(coll_name) {
                    Some(c) => c,
                    None => return Ok(crate::collection::QueryExtras::default()),
                }
            }
        };
        Ok(coll.plan_extras(filter)?)
    }

    /// The geospatial index covering `field`, if the collection has one. The
    /// type decides the distance unit and the geometry semantics.
    pub fn geo_index_for(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
        field: &str,
    ) -> Result<Option<crate::geo::GeoIndexType>, EngineError> {
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => {
                let Some(h) = self.get_handle(db_name) else {
                    return Ok(None);
                };
                let db = h.read();
                db.get_collection(coll_name)
            }
        };
        Ok(coll.and_then(|c| {
            if !field.is_empty() {
                return c.geo_index(field).map(|(t, _)| t);
            }
            // No `key`: mongod uses the collection's only geospatial index
            // (probed: $geoNear without a key rides a lone 2dsphere).
            let mut found: Option<crate::geo::GeoIndexType> = None;
            for spec in c.index_specs.values() {
                let Some(geo) = spec.geo else { continue };
                if found.replace(geo).is_some() {
                    // More than one geo index, mongod demands an explicit key.
                    return None;
                }
            }
            found
        }))
    }

    /// The field of the collection's ONLY geospatial index, the implicit
    /// `key` of a `$geoNear` without one (probe 19). `None` when there is no
    /// geo index, or more than one (mongod demands an explicit key then).
    pub fn only_geo_index_field(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
    ) -> Option<String> {
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => {
                let h = self.get_handle(db_name)?;
                let db = h.read();
                db.get_collection(coll_name)
            }
        }?;
        let mut found: Option<String> = None;
        for spec in coll.index_specs.values() {
            if spec.geo.is_none() {
                continue;
            }
            let field = spec.fields.first()?.0.clone();
            if found.replace(field).is_some() {
                return None;
            }
        }
        found
    }

    /// The collection's geospatial indexes, as `(field, type)` pairs.
    ///
    /// A `$geoNear` without a `key` needs exactly one of these: none is
    /// mongod's 27 "requires a 2d or 2dsphere index", and more than one is its
    /// 27 "more than one 2dsphere index ... unsure which to use".
    pub fn geo_index_fields(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
    ) -> Vec<(String, crate::geo::GeoIndexType)> {
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => {
                let Some(h) = self.get_handle(db_name) else {
                    return Vec::new();
                };
                let db = h.read();
                db.get_collection(coll_name)
            }
        };
        let Some(coll) = coll else { return Vec::new() };
        coll.index_specs
            .values()
            .filter_map(|spec| {
                let geo = spec.geo?;
                let field = spec.fields.first()?.0.clone();
                Some((field, geo))
            })
            .collect()
    }

    /// The plan a `find` would follow, against the live database or a pinned
    /// session snapshot. The plan mirrors [`Engine::find_with_opts_in`], so
    /// explain and execution can never disagree.
    pub fn explain_find_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<FindPlan, EngineError> {
        self.explain_find_hinted_in(db_name, coll_name, filter, None, snapshot)
    }

    pub fn explain_find_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        hint: Option<&crate::collection::IndexHint>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<FindPlan, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        Ok(coll.find_plan_hinted(filter, hint))
    }

    /// The index walk a sorted find rides, the way mongod plans it: the
    /// sort IS the index's own order, so there is no SORT stage, the plan
    /// is the walk, backwards through the index for a descending sort.
    /// `None` when no index can serve the sort (mongod then sorts in
    /// memory, and the plan says so).
    pub fn explain_sort_plan_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<crate::collection::SortPlan>, EngineError> {
        self.explain_sort_plan_hinted_in(
            db_name, coll_name, filter, sort, skip, limit, collation, None, snapshot,
        )
    }

    pub fn explain_sort_plan_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        hint: Option<&crate::collection::IndexHint>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<crate::collection::SortPlan>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        validate_sort(sort).map_err(EngineError::InvalidQuery)?;
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        Ok(coll.sort_plan_hinted(filter, sort, skip, limit, collation, hint))
    }

    /// Exact live bytes for one collection. 0 when the namespace is absent.
    pub fn estimate_coll_bytes(&self, db_name: &str, coll_name: &str) -> usize {
        self.get_handle(db_name)
            .map(|h| {
                let db = h.read();
                let name = if db
                    .get_collection(coll_name)
                    .map(|c| c.options.timeseries.is_some())
                    .unwrap_or(false)
                {
                    crate::timeseries::buckets_coll_name(coll_name)
                } else {
                    coll_name.to_string()
                };
                db.collections
                    .get(&name)
                    .map(|c| c.estimated_bytes())
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }
}
