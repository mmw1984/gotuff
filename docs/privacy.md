# Journey planning privacy

KongGo's bundled `hk-planner` crate accepts data from its caller and has no
network dependencies. Its dependency-graph test enforces that boundary,
including transitive dependencies.

Cloud journey planning is enabled by default for better routes. In that mode
the exact requested origin and destination are sent to the hosted
Transitous/MOTIS service, and returned candidate journeys may be corrected
with journey-specific official operator ETA and pedestrian-routing requests.
Users can turn off **雲端路線規劃 / Cloud journey planning** in Settings; the
app then plans statically from the bundled transport network without sending
the endpoints to Transitous or journey-specific walking/ETA correction
services.

Offline data packs and map privacy are separate follow-up stages.

Run workspace checks with:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
