# Journey planning privacy

Every network request during planning must be identical for all users:
whole-dataset downloads only. Never send origins, destinations, nearby stop
IDs, or journey-specific ETA requests as part of planning.

The `hk-planner` crate accepts data from its caller and has no network
dependencies. Its dependency-graph test enforces this boundary, including
transitive dependencies. Network loaders remain in the app; this extraction
does not change their existing download behaviour. Offline data packs and
map privacy are separate follow-up stages.

Run workspace checks with:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
