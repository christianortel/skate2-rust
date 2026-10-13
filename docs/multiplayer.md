# Multiplayer engineering track

Full multiplayer is a required outcome and **not implemented**. The existing release has no validated session path. The Rust code currently has no socket/session implementation, sign-in replacement or replication layer. REA cannot automatically recover or enable these services.

Start with a private Free Skate host/join trace from two independent clients or a bounded isolated reference build. Record executed call sites and state transitions for sign-in, session creation/join, address exchange, EA-specific dependencies, transport, packet layout, game-state ownership and timing. Static XAM import references provide leads only. Do not turn a feature flag on or return success from session calls to make a menu progress.

Preserve a local event schema that separates connection state from game state. Classify each dependency as reproduced locally, replaced by a Rust service, dependent on an external service, or unresolved. Choose original replication adaptation versus new replication after observing actual state semantics, especially tricks, physics, missions, streaming and replay interactions. An echo server or remote avatar display is not a multiplayer milestone.

## Acceptance order

| Stage | Required observable result |
| --- | --- |
| Private local session | Two independent native clients enter the same Free Skate session and see consistent movement/actions with shared state |
| Session lifecycle | Join, leave, reconnect, late join, host disconnect and clean shutdown; no silent state corruption |
| Adverse network conditions | Measured latency/loss/jitter, bounded retries, desynchronization detection, compatible serialization and versions |
| Authority and input validation | Bounds-check untrusted messages, reject malformed/unsupported packets and invalid transitions, test resource limits |
| Internet play | Verified NAT traversal/relay or dedicated-server path; account/service decisions made explicitly when needed |
| Matchmaking / modes | Working private foundation first, then supported modes and public matchmaking with operational requirements |
| Cross-platform | Desktop-to-Android or desktop-to-native-Linux session after each platform is independently playable |

Original Xbox/official-service interoperability has no supporting evidence. No public server is deployed and no multiplayer ETA is asserted. The renderer and networking tracks remain separate; a faster renderer does not solve session dependencies.
