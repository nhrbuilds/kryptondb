# Patent-lead table

**Prepared:** 2026-12-11  
**Scope:** the `main` branch at `1950e99`, which is the tag `v1.1.0`
(`f38209f`) plus the fifteen provenance-remediation commits that follow it.
Every code path below was read in that tree.

## What this document is, and what it is not

This is a **record of identifiable patent leads** and an evidence-based
comparison between the claim text of each and the code in this repository.
It is not a legal opinion, it does not conclude that anything here infringes
anything, and it does not say that any of it is free of risk. A claim
element being absent from this repository says that no corresponding code
was found; it is not a legal conclusion about the claim, about any
unpublished code, or about any other implementation of the same idea.

Where a mapping is recorded, it is recorded because a specific file and
line in this repository was read and found to do the thing the claim
element describes. Where no mapping is recorded, the element is marked as
having no corresponding code found, and the search that established that
is named.

## Method and sources

| what | where it came from |
| --- | --- |
| claim text, owner, status, dates, jurisdictions | the public patent record on Google Patents, one page per patent |
| the asserted patents, the case number, the plaintiff's own claim charts | the complaint in *MongoDB, Inc. v. FerretDB Inc.*, No. 1:25-cv-00641 (D. Del.), filed 2025-05-23, read from the public RECAP copy of the filing |
| the case's current status | the public docket |
| the KryptonDB side | this repository, read directly |

No MongoDB source code was read, searched or fetched in preparing this
comparison; the comparison is between published claim text and this
repository's code. The repository's own provenance history -- the
MongoDB-derived material that earlier versions of the tree contained and
the commits that replaced it -- is recorded in the `NOTICE` file at the
repository root, and forms no part of this comparison.

## The litigation that made these leads identifiable

*MongoDB, Inc. v. FerretDB Inc.*, No. **1:25-cv-00641-MN** (D. Del.),
before Judge Maryellen Noreika. Filed **2025-05-23**.

**Established from the public docket and the complaint:**

* The complaint asserts infringement of four patents -- US 8,996,463, US
  9,262,462, US 10,031,956 and US 10,866,868 (the "Asserted Patents") --
  together with false advertising under the Lanham Act and trademark
  dilution under Delaware law. The four patents are the ones charted in
  Counts 1 to 4 of the complaint.
* The complaint also alleges that FerretDB, an "unlicensed purported
  'replacement' for MongoDB", "is directed to inventive aggregation
  framework system architectures and methods to optimize aggregate
  operations over a database based on data dependencies".
* FerretDB answered with counterclaims on 2025-09-17 and amended
  counterclaims on 2025-11-05. On **2026-09-25** the court denied
  MongoDB's motion to dismiss FerretDB's false-advertising, defamation
  and tortious-interference counterclaims as premature. The patent and
  trademark claims remain to be decided. The case is **pending**.

**Allegation, not finding:** every characterisation of infringement in the
complaint is the plaintiff's allegation. The court has not construed any
claim, and no claim has been adjudicated.

**What the complaint is not.** The number list that appears near the
complaint's trademark exhibits -- `3,930,955`, `4,523,518`, `3,930,957`
and `3,930,956` -- is a list of **USPTO trademark registration numbers**
(the MONGODB and MONGO word marks), not patent numbers. They are recorded
here only so that nobody later mistakes them for patent leads. The four
patents above are the only patents the complaint asserts.

## The leads

| patent | title | owner | status (as recorded on the public patent record) | jurisdictions |
| --- | --- | --- | --- | --- |
| US 8,996,463 | Aggregation framework system architecture and method | MongoDB, Inc. | Active; adjusted expiration 2033-08-19 | US |
| US 9,262,462 | Aggregation framework system architecture and method | MongoDB, Inc. | Active; adjusted expiration 2033-09-30 | US |
| US 10,031,956 | Aggregation framework system architecture and method | MongoDB, Inc. | Active; adjusted expiration 2033-09-04 | US |
| US 10,866,868 | Systems and methods for optimization of database operations | MongoDB, Inc. | Active; adjusted expiration 2038-12-23 | US |
| US 10,740,353 | Systems and methods for managing distributed database deployments | MongoDB, Inc. | Active; adjusted expiration 2031-05-09 | US |
| US 10,713,280 | Systems and methods for managing distributed database deployments | MongoDB, Inc. | Active; adjusted expiration 2031-02-13 | US |

**Status.** "Active" and the expiration date are the public patent
record's own legal-status entry. That entry is the publisher's
determination, not a court's; the public record itself carries the
caution that the publisher has performed no legal analysis.

**Jurisdictions.** The public record's country-status table lists the
United States for each of the six. No foreign counterpart is recorded there.
Patent rights are territorial, so this table is about the United States
only, and says nothing about where a third party might assert a
corresponding foreign right.

**Owner.** All six record MongoDB, Inc. as both the original and the
current assignee.

**How the leads were found.** US 10,740,353 and US 10,713,280 were not
asserted in the FerretDB case and had no mapping in this repository. They
are leads because they share an owner and a subject matter with the asserted
ones: the two "managing distributed database deployments" patents are the
MongoDB Atlas deployment patents. US 10,866,868 is different: the FerretDB
complaint asserts it (Count 4), and the comparison below found no mapping
for it here either. **The presence of a lead in this table is a lead, not a
finding.** The element-by-element comparison below is what separates them
from noise.

---

## 1. US 8,996,463 -- claim 1

Asserted in the FerretDB case as Count 1. The complaint quotes claim 1 as:

> 1. A computer implemented method for executing aggregation operations in
> a non-relational architecture, the method comprising the acts of:
> receiving, at database routing system, database requests from computer
> executed processes; routing, by the database routing system, the database
> requests to a plurality of database access managers over a communication
> network; identifying, by an aggregation engine, an aggregation operation
> including a plurality of data operations; determining, by the aggregation
> engine, an optimization for execution of the aggregation operation;
> modifying, by the aggregation engine, the plurality of data operations to
> optimize execution; and communicating, by the aggregation engine, the
> aggregation operation having at least one optimization for execution.

| # | claim element | KryptonDB code path and evidence | correspondence |
| --- | --- | --- | --- |
| 1 | "receiving, at database routing system, database requests from computer executed processes" | Requests are received on one listener in one process and dispatched by `crates/kryptondb-server/src/router.rs` (module header: "Command dispatcher"), bound at `crates/kryptondb-server/src/connection.rs:38` and held by `Server` at `crates/kryptondb-server/src/server.rs:89`. There is one tier. | **Partial.** The receiving and dispatching exist; a separate routing *system* with a downstream tier does not. |
| 2 | "routing ... to a plurality of database access managers over a communication network" | `run_pipeline` takes `engine: &Engine` (`crates/kryptondb-server/src/commands/aggregation.rs:1699`) -- the aggregation runs in-process against the one engine. A repository-wide search for a second access tier, a router-to-node network hop, sharding or `mongos` behaviour returns nothing outside comments. | **No corresponding code found.** |
| 3 | "identifying, by an aggregation engine, an aggregation operation including a plurality of data operations" | `run_pipeline` (`.../aggregation.rs:1699`) iterates the caller's stage list at `.../aggregation.rs:1989`; `validate_pipeline_stages` runs first (`.../aggregation.rs:1711`). | **Corresponds.** |
| 4 | "determining, by the aggregation engine, an optimization for execution of the aggregation operation" | No pipeline optimiser exists. The stage list is executed in the order it was given. The two things in the tree called an optimiser are different: the *expression* constant-folding at `.../aggregation.rs:625`, and the *query-plan* canonicalisation `expand_nors` at `crates/kryptondb-core/src/explain_filter.rs:271` -- the latter is on the find/explain path and rewrites a filter, not a pipeline. A repository-wide search for a stage-reordering or pipeline-rewriting function returns nothing. | **No corresponding code found.** |
| 5 | "modifying ... the plurality of data operations to optimize execution" | Same search as element 4. | **No corresponding code found.** |
| 6 | "communicating ... the aggregation operation having at least one optimization for execution" | Follows from elements 4 and 5: there is no optimization to communicate. | **No corresponding code found.** |

**Claim 3** of the same patent adds "determining any data dependencies for
a group of operations in the plurality of data operations". No
dependency-analysis pass over a pipeline exists in this repository.

---

## 2. US 9,262,462 -- claim 1

Asserted as Count 2. The complaint quotes claim 1 as:

> 1. A computer implemented method for consistent execution of aggregation
> expressions, in a non-relational architecture, the method comprising the
> acts of: determining, by a computer system, an optimization for execution
> of the aggregation operation, wherein the aggregation operation includes a
> plurality of data operations on a non-relational database; modifying, by
> the computer system, the plurality of data operations to optimize
> execution; wherein determining the optimization for execution of the
> aggregation operation includes identifying an aggregation expression to
> execute as at least part of a data request on the non-relational database;
> determining, by the computer system, a set of responsive data objects for
> input into the aggregation expression; flattening, by the computer system,
> data content stored within each data object based on a specified
> attribute, wherein the act of flattening includes generating a new data
> object for each respective data record, stored within an array or as a
> reference to another data object within a respective data object, matching
> the specified attribute; executing, by the computer system, the aggregation
> expression against the flattened data content.

| # | claim element | KryptonDB code path and evidence | correspondence |
| --- | --- | --- | --- |
| 1 | "determining ... an optimization for execution of the aggregation operation" | As in US 8,996,463 element 4. | **No corresponding code found.** |
| 2 | "modifying ... the plurality of data operations to optimize execution" | As in US 8,996,463 element 5. | **No corresponding code found.** |
| 3 | "identifying an aggregation expression to execute as at least part of a data request" | The router dispatches `aggregate` to `run_pipeline` (`.../aggregation.rs:1699`), which evaluates each stage's expression. | **Corresponds.** |
| 4 | "determining ... a set of responsive data objects for input into the aggregation expression" | The pipeline's input is the documents the collection scan returns, handed to the first stage by `run_pipeline` (`.../aggregation.rs:1699`). | **Corresponds.** |
| 5 | "flattening ... generating a new data object for each respective data record, stored within an array ... matching the specified attribute" | The `$unwind` arm at `.../aggregation.rs:2588`: for each element of the array at the named path it clones the document and inserts the element, producing one new document per array record. | **Corresponds.** |
| 5b | the same limb's alternative, "or as a reference to another data object within a respective data object" | The `$lookup` arm at `.../aggregation.rs:2766` produces the referenced document; `$unwind` then flattens the joined array. The two stages are separate operators here, not one operation that flattens either an array or a reference. | **Partial.** The referenced-document data is produced and can then be flattened, but the flattening step in this repository reads an array in the *current* document only. |
| 6 | "executing ... the aggregation expression against the flattened data content" | The stage executor at `.../aggregation.rs:1989`. | **Corresponds.** |

---

## 3. US 10,031,956 -- claim 1

Asserted as Count 3. The complaint quotes claim 1 as:

> 1. A computer implemented method for consistent execution of aggregation
> expressions, the method comprising the acts of: determining, by a computer
> system, an optimization for execution of an aggregation operation, wherein
> the aggregation operation includes a plurality of data operations on a
> non-relational database including an aggregation expression operation;
> determining, by the computer system, a set of responsive data objects for
> input into the aggregation expression; flattening, by the computer system,
> data content stored within each data object of the set of responsive data
> objects based on a specified attribute, wherein the act of flattening
> includes generating a new data object for each respective data record,
> stored within an array or as a reference to another data object within a
> respective data object, matching the specified attribute; executing, by
> the computer system, the aggregation expression against the flattened data
> content.

| # | claim element | KryptonDB code path and evidence | correspondence |
| --- | --- | --- | --- |
| 1 | "determining ... an optimization for execution of the aggregation operation" | As in US 8,996,463 element 4. | **No corresponding code found.** |
| 2 | "determining ... a set of responsive data objects for input into the aggregation expression" | As in US 9,262,462 element 4. | **Corresponds.** |
| 3 | "flattening ... generating a new data object for each respective data record, stored within an array or as a reference to another data object ..." | As in US 9,262,462 elements 5 and 5b. | **Partial** -- the array limb corresponds; the reference limb is split across `$lookup` and `$unwind`. |
| 4 | "executing ... the aggregation expression against the flattened data content" | The stage executor at `.../aggregation.rs:1989`. | **Corresponds.** |

---

## 4. US 10,866,868 -- claim 12

Asserted as Count 4, and one of the three that had no mapping in this
repository before this document. The complaint quotes claim 12 as:

> 12. A computer-implemented method of managing a database, the method
> comprising acts of: storing data in a distributed database having a dynamic
> schema architecture, the storing comprising storing a replica set hosting
> a respective shard of data; performing, by a primary node of the replica
> set, write operations on the distributed database wherein the primary node
> includes an operational log; replicating, by at least one secondary node of
> the replica set, write operations performed by the primary node, comprising
> retrieving the operational log and replicating write operations in the
> operational log performed by the primary node; receiving, by at least one
> processor from a client system, a submission of a write operation to
> perform on the distributed database; executing, by the at least one
> processor, the submitted write operation at least in part by transmitting
> a command to the primary node to perform the write operation; determining,
> by the at least one processor, that the execution of the write operation
> failed responsive to determining occurrence of an error during execution of
> the write operation; and triggering, by the at least one processor,
> re-execution of the submitted write operation responsive to determining
> that the execution of the write operation failed at least in part by
> re-transmitting the command to the primary node to perform the write
> operation.

| # | claim element | KryptonDB code path and evidence | correspondence |
| --- | --- | --- | --- |
| 1 | "storing data in a distributed database ... storing a replica set hosting a respective shard of data" | No replica set and no sharding. The `Engine` holds one map of databases (`crates/kryptondb-core/src/lib.rs:21` describes it as "per-DB sharded `RwLock<HashMap<DB, Arc<RwLock<DatabaseState>>>>`" -- the word "sharded" there means the map is internally sharded, not that the database is sharded across nodes). A repository-wide search for replica-set, replication or shard behaviour returns only comments, refusal messages (mongod's own wording, for commands a standalone refuses, such as `"Sharding is not enabled"` and `"setQuerySettings can only run on replica sets or sharded clusters"`) and the echoed IDL field name `oplogReplay` -- no replication, no shard routing, no second node. | **No corresponding code found.** |
| 2 | "performing, by a primary node of the replica set, write operations ... wherein the primary node includes an operational log" | There are no node roles. The only durable log is a local write-ahead file: `FileLog` at `crates/kryptondb-storage/src/log.rs:35`, opened per `--data-dir` and replayed by `recover_into` (`crates/kryptondb-storage/src/recovery.rs:53`). It is not replicated and is not an operational log in the sense the claim uses. The word `oplog` occurs 29 times in `crates/`, in five files, and none of them is a replication log: two are comments about the *shape of a change-stream event document* (`crates/kryptondb-core/src/watch.rs:11` and `:56`), four are comments about mongod's oplog entries in the session, insert and admin paths, and the remaining 23 are the echoed IDL field name `oplogReplay` (`crates/kryptondb-server/src/idl_fields.rs:54` and its siblings). | **No corresponding code found.** |
| 3 | "replicating, by at least one secondary node ... retrieving the operational log and replicating write operations" | No replication of any kind exists. | **No corresponding code found.** |
| 4 | "receiving, by at least one processor from a client system, a submission of a write operation" | The router receives write commands over the one listener and dispatches them (`crates/kryptondb-server/src/router.rs`). | **Corresponds.** |
| 5 | "executing ... at least in part by transmitting a command to the primary node to perform the write operation" | The write is executed in-process by the engine; there is no primary node to transmit to. | **No corresponding code found.** |
| 6 | "determining that the execution of the write operation failed responsive to determining occurrence of an error during execution of the write operation" | A failed write is detected and reported per document in `writeErrors` (`crates/kryptondb-server/src/commands/crud.rs:30`), with mongod's own codes. | **Corresponds.** |
| 7 | "triggering ... re-execution of the submitted write operation ... by re-transmitting the command to the primary node" | No write-retry path exists. A search of the server and the engine's write path for a retry of a failed write returns nothing; a write error is reported to the client and the command ends. | **No corresponding code found.** |

---

## 5. US 10,740,353 -- claim 1

Not asserted in the FerretDB case; a lead by owner and subject matter.
Claim 1 reads:

> 1. A system for managing a cloud hosted database service, the system
> comprising: at least one hardware-based processor operatively connected to a
> memory, wherein the at least one processor when executing is configured to:
> accept user specification of configuration for a distributed database
> including specification of a number of nodes for the distributed database;
> provision cloud based resources having processor and memory for a user
> responsive to user specification of the configuration; install and configure
> a database subsystem automatically on the cloud based resource, wherein the
> database subsystem comprises: at least one replica set including a primary
> node hosting a primary database instance that accepts database write
> operations from client systems, and at least two secondary nodes that host
> copies of data of the primary database instance that replicate logged
> operations from the primary node obtained from an operation log hosted on the
> primary node, wherein the database subsystem is configured to accept write
> and read commands from client systems, and provide a result to the client
> from matching records in the database stored in the replica set responsive to
> client communicated operations; a monitoring component, executing on the at
> least one cloud based resource, configured to communicate performance
> metrics for database operation to a central management server; and wherein
> the database subsystem is further configured to accept optimization
> information from the central management server based on analysis of the
> performance metrics for cloud resource utilization and the performance
> metrics for database operation by the central management server.

| # | claim element | KryptonDB code path and evidence | correspondence |
| --- | --- | --- | --- |
| 1 | "accept user specification of configuration for a distributed database including specification of a number of nodes" | No configuration service, and no node count: the server binds one listener (`crates/kryptondb-server/src/server.rs:98`). | **No corresponding code found.** |
| 2 | "provision cloud based resources having processor and memory for a user" | KryptonDB is a program that runs on the user's own machine. No provisioning of any kind exists. | **No corresponding code found.** |
| 3 | "install and configure a database subsystem automatically on the cloud based resource" | Nothing is installed or configured automatically. | **No corresponding code found.** |
| 4 | "at least one replica set including a primary node ... and at least two secondary nodes" | No replica set, no secondary nodes. | **No corresponding code found.** |
| 5 | "a monitoring component, executing on the cloud based resource, configured to communicate performance metrics for database operation to a central management server" | There is an in-process query analyzer: `crates/kryptondb-core/src/query_stats.rs`, surfaced by the MongoDB 9.0 `$queryStats` stage. It keeps counters for the query shapes the process served and reports them **to the client that asks**, in the query's own reply. There is no cloud resource and no central management server, and nothing is communicated to one. | **No corresponding code found** for the element as written. The *per-query counters* are a related function, not this element. |
| 6 | "the database subsystem ... further configured to accept optimization information from the central management server" | Nothing is received from a management server; there is no such server. | **No corresponding code found.** |

---

## 6. US 10,713,280 -- claim 1

Not asserted in the FerretDB case; a lead by owner and subject matter.
Claim 1 reads:

> 1. A cloud distributed database, the database comprising: at least one cloud
> based resource, the at least one cloud based resource including processor
> and memory; a database subsystem executing on the at least one cloud based
> resource, wherein the database subsystem comprises: at least one replica
> set comprising a primary node hosting a primary database instance that
> accepts database write operations from client systems, and at least two
> secondary nodes that host copies of data of the primary database instance
> that replicate logged operations from the primary node; a proxy layer
> configured to: control authentication of client systems based on
> connection strings communicated from the client systems connecting to the
> at least one cloud resources; assign a portion of the at least one cloud
> based resource and operating capability of the database subsystem to
> respective clients; manage access to the database application for
> respective clients based on the client connection strings to enable
> transparent execution of write and read commands against the database
> subsystem and respective portions of the database hosted by the replica
> set, and communicate a result to the client system from the portion of
> database associated with the client system responsive to client
> communicated operations; and a monitoring component, executing within the
> proxy layer, configured to: monitor usage metrics for cloud resource
> utilization and database operation; wherein the proxy layer is further
> configured to limit resource utilization by any client to pre-defined
> thresholds for processor, bandwidth, memory, and storage based on usage
> metrics from the monitoring component.

| # | claim element | KryptonDB code path and evidence | correspondence |
| --- | --- | --- | --- |
| 1 | "at least one cloud based resource ... including processor and memory" | No cloud resource; the server runs on the user's own machine. | **No corresponding code found.** |
| 2 | "a database subsystem ... at least one replica set comprising a primary node ... and at least two secondary nodes" | No replica set and no secondary nodes. | **No corresponding code found.** |
| 3 | "a proxy layer configured to ... control authentication of client systems based on connection strings" | There is no proxy layer, and the server has **no authentication at all** -- documented in `docs/using-kryptondb.md` and in the README's caveats. | **No corresponding code found.** |
| 4 | "assign a portion of the at least one cloud based resource and operating capability of the database subsystem to respective clients" | There is no per-client allocation of resources. The repository has a process-wide connection cap (`max_connections`, `crates/kryptondb-server/src/server.rs:23`) and a per-*branch* connection cap (`branch_max_connections`, `crates/kryptondb-server/src/server.rs:40`, `crates/kryptondb-server/src/branch_caps.rs`) -- both are caps, not allocations, and both are per branch rather than per client. | **No corresponding code found.** |
| 5 | "manage access to the database application for respective clients based on the client connection strings ... and communicate a result to the client system from the portion of database associated with the client system" | Connections are not identified by a connection string for access control, and there is no per-client portion of the database. | **No corresponding code found.** |
| 6 | "a monitoring component, executing within the proxy layer, configured to monitor usage metrics for cloud resource utilization and database operation" | There is no proxy layer to hold one. | **No corresponding code found.** |
| 7 | "the proxy layer ... further configured to limit resource utilization by any client to pre-defined thresholds for processor, bandwidth, memory, and storage based on usage metrics from the monitoring component" | KryptonDB does have resource limits -- a per-database memory limit (`Engine::default_db_memory_limit`, used at `crates/kryptondb-server/src/router.rs:351`), an aggregation stage-memory limit (`stage_memory_limit_bytes`, `crates/kryptondb-server/src/server.rs:48`) and an RSS limit (`crates/kryptondb-cli/src/commands/run.rs:18`). They are fixed, process- or database-scoped, and not derived from any usage metric; there is no proxy layer and no per-client thresholding. | **Partial** -- the *function* of bounding resource use exists; the element as written does not. |

---

## 7. Leads considered and set aside

| lead | why it is not a patent lead |
| --- | --- |
| `3,930,955`, `4,523,518`, `3,930,957`, `3,930,956` | These are **USPTO trademark registration numbers** for the MONGODB and MONGO word marks, listed in the complaint as trademark exhibits. Checked against the public patent record: the matching US patent numbers are unrelated biotechnology and construction patents with other assignees, which confirms they are not what the complaint means. |
| A "time-series storage" patent | Raised as a general warning in the review plan that produced this table. No patent number, owner or claim was ever identified, so there is nothing to chart against. **Unverified.** |
| A "restart / recovery" patent | Same: raised as a warning, never identified. **Unverified.** |
| Any patent covering the `$text` scoring, the diacritic map or the stop-word lists | No patent lead was identified for these. They are listed because they are the components with the most third-party history in this repository, and their absence from the leads table is a fact about this search, not a clearance. |

## 8. What this table does not establish

* **No conclusion of infringement.** Nothing here says that KryptonDB
  infringes any of these patents, or that it does not.
* **No claim construction.** No court has construed any of these claims.
  The element-by-element comparison above is a reading of the claim text
  against this repository's code, and the reading of a claim is exactly what
  claim construction exists to settle.
* **No search for the patents that might actually matter.** This is a list
  of *identifiable* leads. It is not a freedom-to-operate search, and it
  did not look for expired, abandoned, co-pending or unpublished
  applications, for continuation or divisional filings, or for the
  patents behind any other feature of this repository.
* **No consideration of the published releases.** The element mapping above
  is against the current tree. `v1.0.0`, `v1.1.0` and `origin/main`
  contain the older implementations; whether those trees map differently to
  any claim element is a separate question that this table does not answer.
* **No jurisdiction other than the United States.**
* **No assessment of non-patent rights.** The trademark and false-advertising
  claims in the FerretDB case are separate from the patent claims, and this
  table says nothing about them. The branding review
  ([`branding-and-compatibility-review.md`](branding-and-compatibility-review.md))
  is about this project's own wording.