# KryptonDB positioning against Atlas agent databases

Research checked 2026-11-27 against MongoDB's current documentation. Product facts below are from MongoDB's own
documentation and announcements; KryptonDB facts refer to this repository and its
local benchmark runs.

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent
project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc.
"MongoDB-compatible" here means that the server speaks the wire protocol
MongoDB drivers use and answers a tested subset of MongoDB's commands and
behaviour; [what is not included](using-kryptondb.md#what-is-not-included)
lists the limits.

## What Atlas now offers

Atlas Ephemeral Clusters are a direct alternative for an agent that needs a
throwaway MongoDB database. An unauthenticated API call creates a real Atlas M0
cluster and returns credentials plus a connection string; no Atlas account is
needed to create or use it. It remains active for 48 hours, is deleted after 7
days if unclaimed, and only a human can claim it. The unclaimed cluster is
limited to 512 MB, fixed to AWS `us-east-1`, and allows connections from any IP
address (`0.0.0.0/0`). These are the published limits for unclaimed ephemeral
clusters, not general Atlas cluster properties. The create API requires
MongoDB's preview media type. [Create an Atlas Ephemeral Cluster](https://www.mongodb.com/docs/atlas/tutorial/create-ephemeral-cluster/)

MongoDB separately describes Atlas Agent Engine as a broader platform for
building and operating agents, with sandboxing, identity, memory, and retrieval.
That is adjacent agent infrastructure, not the same product category as KryptonDB's
local disposable document store. It is also in public preview, and MongoDB says
it does not recommend production workloads on it during preview.
[Atlas Agent Engine](https://www.mongodb.com/docs/agentengine/)

Atlas therefore already covers the generic promise “give my agent a temporary,
real MongoDB database without signup.” KryptonDB should not position that alone as a
unique differentiator. Atlas is the stronger choice when a user needs exact
MongoDB behavior, hosted access, or a path to keep the database in Atlas.

## The narrower KryptonDB opportunity

KryptonDB's possible distinction is the *local branch operation*, rather than the
existence of a temporary database:

- KryptonDB is a local process with a project-local store and `forkDatabase`
  using copy-on-write. A pre-seeded template can produce many isolated branches
  without creating a cloud cluster for each branch.
- The repository's 1,000-branch density run retains 1,000 branches from a
  10,000-document seed, then writes to and drops every branch. The run on this
  machine reported 28 MiB RSS before branch divergence and 58 MiB after; treat
  those as a reproducible local measurement, not a capacity guarantee. See
  [density example](../crates/kryptondb-core/examples/density.rs) and the
  reproduction notes in the [performance campaign](perf-campaign.md).
- Local execution can fit offline development, private CI, and agent sandboxes
  where cloud provisioning, region selection, network dependency, or cloud data
  egress is undesirable. It avoids external cluster provisioning and network
  dependency for repeated branch creation; Atlas ephemeral-cluster creation
  and use do not require an account, while claiming one does.

These advantages matter only if users repeatedly need *many isolated copies of
one fixture* with very low create/drop overhead. For one scratch database per
agent session, Atlas Ephemeral Clusters are more compelling: they are real
MongoDB, managed, and can be claimed later.

## Recommendation

Keep investing only in the local, template-to-many-branches workflow and validate
that workload with users. A useful product test is whether teams will choose
KryptonDB for local/CI branch fan-out even when Atlas offers a free disposable M0.
Measure end-to-end agent startup and test-suite wall time, not just KryptonDB's fork
latency. If that use case does not show clear wins in setup time, cost, privacy,
or throughput, stop broadening MongoDB compatibility and position KryptonDB as a test
utility instead.

KryptonDB is not a drop-in substitute for MongoDB or a production system of record:
its compatibility surface is incomplete, and this project's readiness docs
exclude replication, failover, and PITR. A user who needs those properties
should use MongoDB/Atlas.

## Sources

- [MongoDB: Create an Atlas Ephemeral Cluster](https://www.mongodb.com/docs/atlas/tutorial/create-ephemeral-cluster/)
- [MongoDB: Atlas Ephemeral Clusters product overview](https://www.mongodb.com/products/tools/atlas-ephemeral-clusters)
- [MongoDB: Atlas Agent Engine](https://www.mongodb.com/docs/agentengine/)
- [KryptonDB readiness and scope](readiness.md)
- [KryptonDB density example](../crates/kryptondb-core/examples/density.rs)
- [KryptonDB benchmark reproduction notes](perf-campaign.md)
- [current product roadmap](roadmap.md)
