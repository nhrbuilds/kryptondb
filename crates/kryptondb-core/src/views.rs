//! The view catalog: views are rows in a database's real `system.views`
//! collection (`{_id: "<db>.<view>", viewOn, pipeline}`), exactly mongod's
//! storage. Dropping `system.views` drops the catalog; a view resolves
//! dynamically at read time, so dropping and recreating a source collection
//! changes what its views return. Every error shape below was produced by a
//! live mongod 9.0.9 (probes 13/13b/13c).

use bson::{doc, Bson, Document};

use crate::engine::{validate_coll_name, Engine, EngineError};
use std::sync::Arc;

/// The catalog collection's name.
pub const VIEW_CATALOG: &str = "system.views";

/// A view definition, as read from `system.views`.
#[derive(Clone, Debug)]
pub struct ViewSpec {
    pub view_on: String,
    pub pipeline: Vec<Document>,
    /// The view's default collation for reads (mongod: queries cannot
    /// override it, code 167), as the stored spec document.
    pub collation: Option<Document>,
}

impl Engine {
    /// The view definition for `<db>.<coll>`, if it is a view.
    pub fn view_spec_of(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&crate::database::DatabaseState>,
    ) -> Option<ViewSpec> {
        if let Some(snap) = snapshot {
            return self.view_spec_in_snapshot(db_name, coll_name, snap);
        }
        let handle = self.get_handle(db_name)?;
        let db = handle.read();
        view_spec_from_db(&db, db_name, coll_name)
    }

    /// [`Engine::view_spec_of`] over a snapshot.
    pub fn view_spec_in_snapshot(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: &crate::database::DatabaseState,
    ) -> Option<ViewSpec> {
        view_spec_from_db(snapshot, db_name, coll_name)
    }

    /// True when the namespace is a view.
    pub fn is_view(&self, db_name: &str, coll_name: &str) -> bool {
        self.view_spec_of(db_name, coll_name, None).is_some()
    }

    /// mongod's write rejection for a view namespace.
    pub fn view_write_error(db_name: &str, coll_name: &str) -> EngineError {
        EngineError::QueryPlan {
            code: 166,
            message: format!(
                "Namespace {}.{} is a view, not a collection",
                db_name, coll_name
            ),
        }
    }

    /// Create a view: validates the namespace against existing collections
    /// and views, detects self-cycles, and stores the definition in the
    /// catalog. `pipeline` must already be stage-validated by the caller.
    pub fn create_view(
        &self,
        db_name: &str,
        view_name: &str,
        view_on: String,
        pipeline: Vec<Document>,
        collation: Option<Document>,
    ) -> Result<(), EngineError> {
        validate_coll_name(view_name)?;
        let ns = format!("{}.{}", db_name, view_name);
        // An existing REAL collection cannot become a view (48).
        let existing = self.get_handle(db_name).and_then(|h| {
            let db = h.read();
            db.get_collection(view_name).map(|_| ())
        });
        if existing.is_some() {
            return Err(EngineError::QueryPlan {
                code: 48,
                message: format!(
                    "namespace '{}' already exists, but is a collection rather than a view",
                    ns
                ),
            });
        }
        if view_on == view_name {
            return Err(EngineError::QueryPlan {
                code: 5,
                message: format!("View cycle detected: {ns} => {ns} => {ns}"),
            });
        }
        // mongod walks the definition chain at create time and rejects a
        // view whose resolved depth would exceed 20 (code 165).
        self.check_view_chain(db_name, view_name, &view_on)?;
        let new_doc = doc! {
            "_id": ns.clone(),
            "viewOn": view_on.clone(),
            "pipeline": pipeline.iter().cloned().map(Bson::Document).collect::<Vec<Bson>>(),
        };
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        let catalog = db
            .get_collection(VIEW_CATALOG)
            .map(|c| (*c).clone())
            .unwrap_or_default();
        // An existing view under the same name: identical is idempotent;
        // anything else is mongod's 48 with both pipelines echoed.
        let old = catalog
            .documents
            .values()
            .find(|d| d.parse().get_str("_id").map(|id| id == ns).unwrap_or(false))
            .cloned();
        if let Some(old) = old {
            let same = old
                .parse()
                .get_str("viewOn")
                .map(|v| v == view_on)
                .unwrap_or(false)
                && doc_array_eq(old.parse(), &pipeline);
            if same {
                return Ok(());
            }
            return Err(EngineError::QueryPlan {
                code: 48,
                message: format!(
                    "namespace '{}' already exists, but with pipeline {} rather than {}",
                    ns,
                    render_pipeline_as_doc(old.parse()),
                    render_pipeline_list(&pipeline)
                ),
            });
        }
        let mut new_doc = new_doc;
        if let Some(c) = &collation {
            new_doc.insert("collation", Bson::Document(c.clone()));
        }
        let mut new_catalog = catalog;
        // A view IS a row in `system.views`, so the row this writes is
        // recorded the way any document write is: the handle goes on the
        // state before the row lands in it, or the view would be gone after a
        // restart while the client that created it was told otherwise.
        self.attach_log(&mut new_catalog, db_name, VIEW_CATALOG);
        let id = new_doc.get("_id").cloned().unwrap_or(Bson::Null);
        let bytes = crate::collection::doc_bytes(&new_doc);
        let dk = crate::idkey::IdKey::of(&id);
        let stored = match crate::raw::StoredDoc::from_document(new_doc) {
            Some(s) => s,
            None => {
                return Err(EngineError::QueryPlan {
                    code: 2,
                    message: "view definition too large".into(),
                })
            }
        };
        new_catalog.insert_prepared_batch(vec![(dk, id, stored, bytes)]);
        self.record_catalog(db_name, VIEW_CATALOG, &new_catalog)?;
        db.set_collection(VIEW_CATALOG, Arc::new(new_catalog));
        Ok(())
    }

    /// mongod validates a view's definition chain at definition time, not
    /// at read time: a cycle is code 5, a resolved depth beyond 20 is code
    /// 165. Shared by `create` and `collMod`, a collMod that would induce
    /// a cycle (e.g. `viewOn` pointing at a descendant) is rejected when it
    /// runs, so a bad chain can never sit in the catalog.
    fn check_view_chain(
        &self,
        db_name: &str,
        view_name: &str,
        view_on: &str,
    ) -> Result<(), EngineError> {
        let ns = format!("{}.{}", db_name, view_name);
        if view_on == view_name {
            return Err(EngineError::QueryPlan {
                code: 5,
                message: format!("View cycle detected: {ns} => {ns} => {ns}"),
            });
        }
        let mut depth = 1usize;
        let mut cur = view_on.to_string();
        let mut seen = vec![view_name.to_string()];
        while let Some(spec) = self.view_spec_of(db_name, &cur, None) {
            if seen.iter().any(|n| n == &cur) {
                let cycle_ns = format!("{}.{}", db_name, cur);
                return Err(EngineError::QueryPlan {
                    code: 5,
                    message: format!("View cycle detected: {cycle_ns} => {cycle_ns} => {cycle_ns}"),
                });
            }
            seen.push(cur.clone());
            depth += 1;
            if depth > 20 {
                return Err(EngineError::QueryPlan {
                    code: 165,
                    message: "View depth limit exceeded; maximum depth is 20".into(),
                });
            }
            cur = spec.view_on;
        }
        Ok(())
    }

    /// Replace a view's definition (collMod with viewOn/pipeline). The
    /// pipeline must already be stage-validated. `view_on` of `None` keeps
    /// the current source (mongod: `collMod {pipeline}` alone). The stored
    /// collation survives a pipeline-only redefinition, and the new chain is
    /// cycle/depth-checked here, like mongod's collMod.
    pub fn coll_mod_view(
        &self,
        db_name: &str,
        view_name: &str,
        view_on: Option<String>,
        pipeline: Option<Vec<Document>>,
    ) -> Result<(), EngineError> {
        let ns = format!("{}.{}", db_name, view_name);
        let not_found = || EngineError::QueryPlan {
            code: 26,
            message: "ns does not exist".into(),
        };
        // The old definition is read under a SHORT read lock: the chain
        // validation below re-enters the catalog through view_spec_of and
        // must not run while this db's lock is held for write.
        let (old_view_on, old_pipeline, old_collation) = {
            let handle = self.get_handle(db_name).ok_or_else(not_found)?;
            let db = handle.read();
            let catalog = db.get_collection(VIEW_CATALOG).ok_or_else(not_found)?;
            let old = catalog
                .documents
                .values()
                .find(|d| d.parse().get_str("_id").map(|id| id == ns).unwrap_or(false))
                .ok_or_else(not_found)?;
            (
                old.parse()
                    .get_str("viewOn")
                    .unwrap_or_default()
                    .to_string(),
                doc_pipeline(old.parse()),
                old.parse().get_document("collation").ok().cloned(),
            )
        };
        let view_on = view_on.unwrap_or(old_view_on);
        let pipeline = pipeline.unwrap_or(old_pipeline);
        // Validate the NEW chain against the catalog as it will look after
        // the change (the view's own row is skipped during the walk, so a
        // self-reference is the seen-set's cycle, not the old definition).
        self.check_view_chain(db_name, view_name, &view_on)?;
        let handle = self.get_handle(db_name).ok_or_else(not_found)?;
        let mut db = handle.write();
        let catalog = db
            .get_collection(VIEW_CATALOG)
            .map(|c| (*c).clone())
            .ok_or_else(not_found)?;
        let old_key = catalog
            .documents
            .iter()
            .find(|(_, d)| d.parse().get_str("_id").map(|id| id == ns).unwrap_or(false))
            .map(|(k, _)| *k)
            .ok_or_else(not_found)?;
        let mut new_catalog = catalog;
        self.attach_log(&mut new_catalog, db_name, VIEW_CATALOG);
        let old_id = new_catalog
            .documents
            .get(&old_key)
            .and_then(|d| d.parse().get("_id").cloned())
            .unwrap_or(Bson::Null);
        new_catalog.remove(&old_id);
        let mut new_doc = doc! {
            "_id": ns,
            "viewOn": view_on,
            "pipeline": pipeline.iter().cloned().map(Bson::Document).collect::<Vec<Bson>>(),
        };
        if let Some(c) = old_collation {
            new_doc.insert("collation", Bson::Document(c));
        }
        let id = new_doc.get("_id").cloned().unwrap_or(Bson::Null);
        let bytes = crate::collection::doc_bytes(&new_doc);
        let dk = crate::idkey::IdKey::of(&id);
        let stored = match crate::raw::StoredDoc::from_document(new_doc) {
            Some(s) => s,
            None => {
                return Err(EngineError::QueryPlan {
                    code: 2,
                    message: "view definition too large".into(),
                })
            }
        };
        new_catalog.insert_prepared_batch(vec![(dk, id, stored, bytes)]);
        self.record_catalog(db_name, VIEW_CATALOG, &new_catalog)?;
        db.set_collection(VIEW_CATALOG, Arc::new(new_catalog));
        Ok(())
    }

    /// Drop a view (removes its catalog row). Returns true if it was a view.
    ///
    /// The row's removal is a document delete, so it reaches the durable log
    /// the same way any other delete does: a dropped view that came back
    /// after a restart would answer queries the client was told had stopped
    /// existing.
    pub fn drop_view(&self, db_name: &str, view_name: &str) -> Result<bool, EngineError> {
        let ns = format!("{}.{}", db_name, view_name);
        let Some(handle) = self.get_handle(db_name) else {
            return Ok(false);
        };
        let mut db = handle.write();
        let Some(catalog) = db.get_collection(VIEW_CATALOG).map(|c| (*c).clone()) else {
            return Ok(false);
        };
        let key = catalog
            .documents
            .iter()
            .find(|(_, d)| d.parse().get_str("_id").map(|id| id == ns).unwrap_or(false))
            .map(|(k, _)| *k);
        let Some(key) = key else {
            return Ok(false);
        };
        let mut new_catalog = catalog;
        self.attach_log(&mut new_catalog, db_name, VIEW_CATALOG);
        let doc_id = new_catalog
            .documents
            .get(&key)
            .and_then(|d| d.parse().get("_id").cloned())
            .unwrap_or(Bson::Null);
        new_catalog.remove(&doc_id);
        self.record_catalog(db_name, VIEW_CATALOG, &new_catalog)?;
        db.set_collection(VIEW_CATALOG, Arc::new(new_catalog));
        Ok(true)
    }
}

/// Read a view definition from a database state's catalog collection.
fn view_spec_from_db(
    db: &crate::database::DatabaseState,
    db_name: &str,
    coll_name: &str,
) -> Option<ViewSpec> {
    let catalog = db.get_collection(VIEW_CATALOG)?;
    let ns = format!("{}.{}", db_name, coll_name);
    let d = catalog
        .documents
        .values()
        .find(|d| d.parse().get_str("_id").map(|id| id == ns).unwrap_or(false))?;
    let view_on = d.parse().get_str("viewOn").ok()?.to_string();
    let pipeline = doc_pipeline(d.parse());
    let collation = d.parse().get_document("collation").ok().cloned();
    Some(ViewSpec {
        view_on,
        pipeline,
        collation,
    })
}

/// The pipeline array of a catalog row.
fn doc_pipeline(d: &Document) -> Vec<Document> {
    d.get_array("pipeline")
        .map(|a| a.iter().filter_map(|s| s.as_document().cloned()).collect())
        .unwrap_or_default()
}

/// Whether a catalog row's pipeline equals `pipeline`.
fn doc_array_eq(row: &Document, pipeline: &[Document]) -> bool {
    doc_pipeline(row) == pipeline
}

/// mongod renders a stored pipeline as an index-keyed document
/// (`{ 0: { $match: ... } }`); an empty pipeline renders `{}`.
fn render_pipeline_as_doc(row: &Document) -> String {
    let mut d = Document::new();
    for (i, stage) in doc_pipeline(row).into_iter().enumerate() {
        d.insert(i.to_string(), Bson::Document(stage));
    }
    crate::collection::render_mongod_spec(&d)
}

/// mongod renders the REQUESTED pipeline the same way.
fn render_pipeline_list(pipeline: &[Document]) -> String {
    let mut d = Document::new();
    for (i, stage) in pipeline.iter().enumerate() {
        d.insert(i.to_string(), Bson::Document(stage.clone()));
    }
    crate::collection::render_mongod_spec(&d)
}
