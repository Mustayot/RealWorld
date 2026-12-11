# ADR-0002: Version subject identity at the accepted-event boundary

- Status: Accepted
- Scope: Open reducer last-writer facts and replay
- Related: [ADR-0001](adr-0001-llm-world-semantics.md), [issue #75](https://github.com/Mustayot/RealWorld/issues/75)

Two different entity IDs can have the same display label. The first Open reducer compared their labels and could retire the wrong actor's position. Changing that comparison in place makes replay of an affected, otherwise valid archive fail its committed post-state digest.

For baseline histories, writers stamp accepted events with `open-reducer/2`. A reader selects the reducer from each event's recorded version and enforces the same event chain and pre/post digests as before. A v1 lineage may continue with v2 events; a v2 lineage may not revert to v1. Unknown versions fail closed. Opening a v1 archive does not upgrade its events. Older programs do not support histories after the first v2 event.

Under v2, canonical IDs have priority. A textual subject can match a canonical ID only through a unique label. Active last-writer facts asserted through a unique alias retain that binding even if another entity later takes the label. The original subject spelling stays in the accepted event, receipt and fact. At the first v2 event, carry forward still-active v1 aliases only when the strictly verified retained event sequence identifies a unique owner at the original assertion. A later namesake does not erase that proof. A fact already ambiguous or unresolved when asserted, or present only in the initial snapshot, is not bound by guessing from present-day labels. Existing unit qualifiers still distinguish separate commitments.

Version 1 replays exactly as recorded, including its incorrect retirements. Adding a v2 event never implicitly resurrects a retired fact: an explicit new assertion is necessary to correct the current world. Neither accepted event bytes nor frozen research evidence are rewritten. Historical projection-only research reconciliation remains a separate v1-only operation.

Scoped governing material extends this lineage under [ADR-0003](adr-0003-scoped-semantic-material.md) without changing v1 or v2 history.
