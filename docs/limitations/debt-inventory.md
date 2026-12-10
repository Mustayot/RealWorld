# Debt and capability-gap inventory

Current-state baseline: [integrated main 73ba140](https://github.com/Mustayot/RealWorld/commit/73ba140d6779fd434b65db5ba797ecf54f9b421f), 2026-12-10. Governance: [#69](https://github.com/Mustayot/RealWorld/issues/69). This index is the current backlog navigation and disposition authority; source documents retain detailed evidence and historical IDs. It is not a new adjudication, implementation plan, or authorization.

## Reading and maintenance

Priority P1 means a demonstrated correctness or prerequisite gap worth resolving before dependent claims; P2 means an independently valuable research or capability increment; P3 means conditional operational or maintenance work; D means deliberate constraint, historical disposition or deferred work. Priority is not permission to execute. Status is independent of priority: OPEN (including UNRESOLVED), PARTIAL, UNSUPPORTED, BLOCKED, NOT_RUN, RESOLVED, CONSTRAINT, DEFERRED, HISTORICAL or EVIDENCE_UNAVAILABLE. SCOPED_PASS denotes the recorded historical research disposition, not a new acceptance status. A scoped test does not establish a broader pass. Owners below are issue scopes, not personal assignments; unassigned means no dedicated issue was identified in the reviewed tracker.

When changing a disposition, cite the exact source revision and evidence, preserve original identifiers and verdicts, identify the affected requirement and update the linked canonical facts and bilingual overview together. Do not delete resolved records, infer execution from closed issues, turn NOT_RUN into FAIL, or duplicate a research case as a new defect. If a source is unavailable, keep the gap open until an authorized reviewer can recover it. Do not add raw operational configuration or restricted evidence.

## Engineering, compatibility and product capabilities

| ID / priority | Current status and impact | Evidence and ownership | Resolution condition / dependency |
| --- | --- | --- | --- |
| GAP-001 / P1 | OPEN: mixed-clause player plan can reference a nonexistent prerequisite. Prior offline comparison returned INVALID_REFERENCE for an unknown clause followed by recognized actions; current source still retains original step IDs but derives predecessor IDs from filtered enumeration. | [#15 recorded defect](https://github.com/Mustayot/RealWorld/issues/15#issuecomment-7430298245), [player input](../../src/product/session/player_input.rs), #34/#36 closed for extraction, no dedicated owner. Affects RQ3, CAP-022. | Decide meaning of unknown, conditional and skipped predecessors before repair; test mixed clauses, dependency validity, clarification and no execution of unchosen steps. Before relying on #4 mixed interventions. No new runtime reproduction in #69. |
| GAP-002 / P2 | BLOCKED: historical C1 offline request reconstruction no longer produces the captured request bytes; fails closed, not a send or commit. | [Operator runbook](../development/operator-runbook.md), [qualification](../development/provider-qualification.md), CAP-010–013; no dedicated owner. | Reconcile immutable capture with exact historical serializer or an explicitly approved recovery route; retain zero-send and no false commit. Depends on historical material; never rewrite the original. |
| L-07 / D | RESOLVED: BOM-prefixed command parsing. | [L-07 detail](known-limitations.md), product session regression; CAP-022. | Retain both lexical and pause/reopen regressions; do not infer unrelated lifecycle coverage. |
| L-10 / P3 | OPEN: bundle-export test requires Git metadata in source archive. | [L-10 detail](known-limitations.md), [test](../../tests/bundle_export.rs), CAP-025/026; unassigned. | Verify explicit source-archive identity strategy or document checkout-only support; do not fabricate provenance. |
| L-11 / D | RESOLVED: ordered-wire legacy readers and negative cases; GAP-002 is separate exact reconstruction. | [L-11 detail](known-limitations.md), [#3](https://github.com/Mustayot/RealWorld/issues/3). | Preserve fail-closed reader and operator regression boundaries. |
| L-13 / P2 | UNRESOLVED: independently evidenced trusted ACTIVE-to-SEALING initiation. | [L-13 detail](known-limitations.md), E0122/E0176, gate X, CAP-014–018; unassigned. | Establish independent legal entry evidence; no registry-write bypass. Coordinate with L-15 and X. |
| L-14 / P2 | UNSUPPORTED for nonempty resource closure: typed references and resource portability unresolved. | [L-14 detail](known-limitations.md), [import](../../src/migration/import/mod.rs), CAP-033; unassigned. | Explicit resource/reference closure contract, negative path controls and independent verification; do not label nonempty unresolved manifests fully portable. |
| L-15 / P2 | UNSUPPORTED: product open-world saves do not use the legacy managed-transfer schema; local product branching is not cross-device migration. | [L-15 detail](known-limitations.md), [migration mechanism](../mechanisms/managed-transfer.md), CAP-009/014–019/022/033; unassigned. | Decide product authority/data migration contract first, qualify lifecycle, resource closure and independent cross-device checks. Do not bypass fencing or claim historic WP5 coverage applies to product saves. |
| GAP-003 / P2 | UNRESOLVED: full three-level editing, observation and narration boundary qualification beyond the CLI slice. | [R0 background](../../research/background/README.md), E0001/E0010/E0026/E0027, F15/F27–30/F41, CAP-004/005/007/022; #4/#5 cover subsets, no complete product owner. | Verify noncausal configuration persistence without history mutation, paused audited current-state intervention, checkpoint fork for history changes, and bounded pre-display conflict resolution. Preserve immutable history; post-display substantive correction is explicit, not silent rewriting. |
| GAP-011 / P2 | UNRESOLVED host/product integration: input-start and focus-loss pause, advance to next meaningful observation, independent interface consumer and eventually local mobile execution. Windows CLI engineering evidence is not proof of these requirements. | E0001/E0010/E0027, F03/04/23/24/30, M1-C, OBS-04/SEAM-01/HOST-01; unassigned. | Qualify core and actual host event integration separately, then portable local execution and lifecycle behavior when selected. Mobile is a long-term requirement, not a first-stage app deliverable; no indefinite background promise. |
| GAP-012 / P2 | UNRESOLVED long-history memory and narration acceptance: retrieval quality under comparable budgets, privacy-first filtering, authorized narration and durable actionable detail. | E0001/E0010/E0027, F07/37/40, MEM-01/NARR-01; CAP-004/005/022; #4–#6 subsets only. | Compare bounded retrieval baselines and trace provenance, correction and view scope; reject invented player choices and unsupported actionable details. No claim of automatic memory quality. |
| GAP-013 / P2 | PARTIAL initial-world compilation and open future: scoped manual T0-01 is not broad source extraction or T0-02 behavioral confirmation. | E0001/E0010/E0027/E0119, F19–21/36/38, #5 and CAP-007/022. | Trace source, time and knowledge in reviewed initial facts; test changed initial conditions and non-forced futures. Semi-automatic novel import is a future candidate, not required in this R1 slice. |
| GAP-014 / P2 | UNSUPPORTED / BLOCKED: the product seed explicitly advertises cabinet registration authorization and archive record access as OPEN_BLOCKED; authority-level location checks for cabinet unlock and communication and recipient inventory observation for typed TRANSFER are UNSUPPORTED. These are declared product boundaries, not evidence that every related operation is absent. | [Product world declarations](../../src/product/world/mod.rs), [product view](../../src/product/view.rs), CAP-007/022; #4/#5 cover related scenarios, no dedicated owner identified. | Establish lawful access and authority-level location enforcement, scoped recipient inventory visibility, and positive/negative controls before claiming these specific capabilities. Coordinate with GAP-003, GAP-012 and SEM; preserve privacy and authority checks. |
| L-17 / D | CONSTRAINT: legacy and open layers have different storage and evidence contracts. | [L-17 detail](known-limitations.md), [module map](../architecture/module-map.md), #15. | Preserve legacy evidence and separate ownership; revisit only with justified compatibility decision. |
| L-18 / D | CONSTRAINT: legacy observation CLI can reopen and pause a world; product read-only replay is separate. | [L-18 detail](known-limitations.md), #29/#45. | Keep warnings; any future read-only legacy interface needs explicit side-effect-free acceptance. |
| GAP-004 / D | RESOLVED within #45 engineering scope: existing-file replay, cursor/slot publication and two-store lifecycle recovery. | [#45 acceptance](https://github.com/Mustayot/RealWorld/issues/45), #29/#31/#40 and PRs #32/#33/#44; CAP-001/002/003/022. | Retain fault, repeated reopen, normal continuation and no-send replay evidence. Not a full H/P adjudication. |
| GAP-005 / D | RESOLVED within #45: seed-prefix mismatch and idempotent recovery in both shipped fixtures. | [PR #64](https://github.com/Mustayot/RealWorld/pull/64), #52/#45; CAP-022. | Preserve mismatch rejection without writes, valid prefix continuation and stable ordering. |
| GAP-006 / D | RESOLVED within architectural phase: warm lineage membership, fixture names, semantic evaluation/actor ownership, verifier input binding, reserved transfer reads and module layout. | [#15](https://github.com/Mustayot/RealWorld/issues/15), [#45](https://github.com/Mustayot/RealWorld/issues/45), #28/#34/#35/#37/#41/#42/#43/#47/#51/#54–#57/#61. | Maintain behavior and registered identities; no automatic additional crate split or reopening from historical checkpoints. |

## Provider, operations and quality

| ID / priority | Current status and impact | Evidence and ownership | Resolution condition / dependency |
| --- | --- | --- | --- |
| L-04 / P2 | PARTIAL: historical scoped product/cache observations and newer A3-P2/P3 success do not establish comparable multi-round rate, upstream request equivalence, long-term quality or general reliability. | [Qualification](../development/provider-qualification.md), [experiments](../../research/experiments/README.md), CAP-022/023; #3 closed, #4 dependent. | Qualify exact selected profile and comparable workload only with fresh approval; report usage as provider-reported. Do not use warm single-request rate as multi-round proof. |
| L-05 / P1 | PARTIAL: #3 engineering contract and offline transport qualification complete; frozen 004/005 stops still fail, H3 unproven, research live NOT_RUN. | [Qualification](../development/provider-qualification.md), [#3](https://github.com/Mustayot/RealWorld/issues/3), [PR #68](https://github.com/Mustayot/RealWorld/pull/68), E0062/E0063/E0129/E0130; #4. | New approved A3 material, bounded research registration, role/authority validation and independent review; never replay failed slots. |
| L-06 / P1 | OPEN: upstream identity unverified even for approved exact alternate labels; transport label matching is not identity proof. | [Qualification](../development/provider-qualification.md), E0219; #6/C4D and G4 depend on qualified identity. | Independently qualify the model identity and second-model requirement where the claim depends on it. |
| L-12 / P2 | PARTIAL: raw/content ledger and semantic/authority accounting reconciled for #3; historical prompt-causality attribution remains unresolved. Legacy accepted-outcome counters are not transport-start counts. | [Qualification](../development/provider-qualification.md), E0129/E0130, CAP-010–013; #3 closed, no separate attribution owner. | Preserve separate reservation/start/capture/semantic/commit accounting; if causal attribution is required, obtain matched independent approved comparison. No reinterpretation of frozen records. |
| GAP-007 / P1 | OPEN qualification boundary: native product protocol conformance and scoped live product cases do not establish all live endpoints, roles, research wire or remote cancellation/delivery and cost enforcement. Missing or malformed accounting is not zero. | [Qualification](../development/provider-qualification.md), [permit](../../src/model/permit.rs), [HTTP](../../src/model/http.rs), CAP-010–013/022; #3 closed. #4–#6 require scoped prerequisites. | Select and independently qualify exact private profile, bounded budgets, explicit cap and correct campaign admission; external spending limit if accounting unavailable. Unknown delivery is terminal. No broad provider claim. |
| L-08 / D | CONSTRAINT: ignored cases require external evidence or explicit authorization; count is historical/qualified, not a new enumeration. | [Runbook](../development/operator-runbook.md), #45 accepted 4 default/17 research ignores. | Preserve reason strings; run only individually with appropriate material and authority. GAP-002 remains blocked. |
| L-09 / D | CONSTRAINT: optional evidence export differs from required manual evidence inputs. | [Runbook](../development/operator-runbook.md), CAP-019/024. | Keep optional export nonessential; missing mandatory input fails closed. |
| L-19 / P3 | CONSTRAINT plus NOT_RUN general performance: NPC/mind calls grow with workload; offline runtime is not live latency/cost. | [L-19 detail](known-limitations.md), CAP-003/006/022/023; no dedicated owner. | Establish capacity/latency/cost targets and comparable authorized workload before optimization; keep quota and role bounds. |
| L-20 / P3 | HISTORICAL: about 419 Clippy style warnings at earlier baseline, not current count; no zero-warning policy. | [Build and test](../development/build-and-test.md), #45. | If maintenance priority changes, measure current warnings, triage meaningful defects and retain required gates. No cosmetic cleanup mandate. |
| GAP-008 / D | DEFERRED / NOT PLANNED FOR THE CURRENT PHASE: residual #18 agent activation, behavioral compliance and efficiency measurement. Static discovery and registration were accepted; outcome/cost studies are NOT_RUN. | [#18](https://github.com/Mustayot/RealWorld/issues/18), [#45](https://github.com/Mustayot/RealWorld/issues/45), [workflow evaluation](../development/agent-workflow-evaluation.md). | Preserve completed workflow changes; do not reopen, investigate, implement or measure residual work in #69. Reconsider only by explicit maintainer decision. |
| L-21 / P2 | OPEN: current Git lineage cannot retroactively prove original archived builds or historical live immutability. | [Evidence directory](../evidence/README.md), E0123/E0126/E0129; H/X/E, CAP-024/026. | Recover and independently reconcile original Git/source/material provenance; if unavailable, retain explicit limitation. |

## Research gates and uncovered obligations

| ID / priority | Status and affected requirement | Evidence and ownership | Resolution condition / dependency |
| --- | --- | --- | --- |
| L-01 / P1 | BLOCKED overall R1 CONDITIONAL / NOT_READY, not GO. | [Results](../../research/results/README.md), E0114–E0116/E0119. | Separate authorized adjudication against all five gates; never infer from engineering closure. |
| L-02 / D | CONSTRAINT: six SCOPED_PASS cases are not full passes. | E0119, [results](../../research/results/README.md). | Preserve original status/scope; only separately authorized new evidence can change adjudication. |
| GATE-H / P2 | SCOPED_PASS historical H; B_ORACLE_QUAL and B_G123_REAL remain. | E0116/E0148/E0154, CAP-001–005/027–031; #45 is engineering only. | Independent qualification and full governing historical/real case obligations; recover originals and coordinate E/#4/#6. |
| GATE-P / P1 | BLOCKED P; B_G123_REAL and B_SEM_REAL. | E0116/E0130, #4 and #5, CAP-006–013/022. | New A3 plan and explicit provider scope, completed causal loop and applicable SEM controls. L-05/GAP-007 precede live execution. |
| L-03 / P2 | BLOCKED SEM-01–05 in authoritative matrix; real semantic cases NOT_RUN. | E0105/E0119, [#5](https://github.com/Mustayot/RealWorld/issues/5), RQ5. | Recover original clauses, predeclare discriminating controls, trace accepted novel actions, persistence and consequences; #4 workable loop before dependent live execution. |
| GAP-009 / P2 | PARTIAL G1/G2: exploratory G1 and partial G2, not sustained autonomy or full cognition qualification. | [Experiments](../../research/experiments/README.md), RQ1/RQ2, #4/#6. | Bound G1 continuation with justified inactivity and pause; separately cover full G2 propagation, correction, isolation and negative controls, not just #4 subset. |
| L-16 / P2 | NOT_RUN G4 real study; G4 gate BLOCKED (B_NO_NEW_LIVE_AUTH, B_G4_HUMAN). | E0032/E0106/E0116/E0168, [#6](https://github.com/Mustayot/RealWorld/issues/6), CAP-021; RQ4. | Matched branches, adaptation/memory/personality ablations, delayed retention, second qualified model, two blind human assessors, adjudication and power; explicit A4 approval. |
| GATE-X / P2 | SCOPED_PASS historical X, B_WP5_PROVENANCE. Joint product migration not run. | E0116/E0122/E0123; L-13–15/L-21; no dedicated full X owner. | Recover WP5 Git metadata and independent end-to-end scope; preserve fence and resource constraints. |
| GATE-E / P1 | BLOCKED independent oracle, B_ORACLE_QUAL/B_WP5_PROVENANCE. | E0116/E0146; CAP-024, no dedicated owner. | Assign oracle sign-off independent of executor, complete qualification and provenance; prerequisite to stronger H/X/E conclusions. |
| GAP-010 / P1 | PARTIAL: R0 requirements and decisions, and all 55 WP0 protocol case IDs recovered from historical source. Exact later E0119 matrix, E0105 SEM clauses and per-CAP verdict ledger still not located. | E0119/E0105/E0001/E0010/E0027; [evidence directory](../evidence/README.md), [history](../../research/history/README.md). #69 inventory blocker. | Compare the reconstructed crosswalk against the exact later matrix and original per-CAP ledger; do not promote inferred individual dispositions or publish original archive contents. |

### Authoritative case coverage

Frozen counts: 6 SCOPED_PASS, 15 BLOCKED, 39 NOT_RUN (total 60). The recovered WP0 test protocol of 2026-10-24 contains 55 unique case IDs. Adding the five later SEM cases yields exactly 60 distinct IDs; subtracting the 21 explicitly named cases yields 39 candidates consistent with the published NOT_RUN count and domains. The WP0 protocol is not the later E0119 adjudication ledger. These 39 individual mappings are reconstructed candidates, not directly verified matrix dispositions; confirm them under GAP-010.

| Case IDs (all public named rows) | Historical disposition | Inventory ownership |
| --- | --- | --- |
| CLK-01, MIND-01, T0-01 | SCOPED_PASS engineering | L-02, GATE-H |
| REPLAY-01, KNOW-06 | SCOPED_PASS local demo | L-02, GATE-H, GAP-009 |
| AUTO-01 | SCOPED_PASS mock autonomy | L-02, GAP-009 |
| ACT-01, ACT-02, ACT-03, AUTO-02 | BLOCKED | GATE-P, #4/#6 |
| G4-01, G4-02, G4-03, G4-04, G4-05, G4-06 | BLOCKED | L-16, #6 |
| SEM-01, SEM-02, SEM-03, SEM-04, SEM-05 | BLOCKED | L-03, #5 |
| CLK-02, TXN-01, TXN-02, EPOCH-01 | NOT_RUN candidate | GATE-H, GAP-004; pause/atomic interruption/idempotency/stale results |
| FRONT-01, FRONT-02, FRONT-03, FRONT-04 | NOT_RUN candidate | GATE-H, GAP-009; dependency frontier, independent progress, conflict fairness and ordering |
| FAIR-01, FAIR-02 | NOT_RUN candidate | GATE-H, GAP-009; scheduling opportunity and bounded loops |
| MIND-02, MIND-03 | NOT_RUN candidate | GATE-H, L-16; one accepted mind update, durable pending obligation and stale attempt rejection |
| EDIT-01, EDIT-02, EDIT-03 | NOT_RUN candidate | GAP-003; configuration, paused intervention, checkpoint fork and derived cognition |
| KNOW-01, KNOW-02, KNOW-03, KNOW-04, KNOW-05 | NOT_RUN candidate | GAP-009, GATE-H/P; lawful knowledge, isolation, cache and view scope, positive propagation |
| OBS-01, OBS-02, OBS-03, OBS-04 | NOT_RUN candidate | GAP-003/011; scoped observation, response barrier, interruption and host input/focus integration |
| NARR-01, MEM-01 | NOT_RUN candidate | GAP-003/012, GAP-009; narration guard and permission-first retrieval with controlled comparison |
| T0-02 | NOT_RUN candidate | GAP-013, #5; altered initial conditions permit divergent future |
| XFER-01, XFER-02, XFER-03, XFER-04, XFER-05, XFER-06, XFER-07 | NOT_RUN candidate | L-13–15, GATE-X; authority handoff, recovery, idempotency, target binding, full closure, rejection and stale-writer fencing |
| SEAM-01, WIRE-01, HOST-01, LIMIT-01, REUSE-01 | NOT_RUN candidate | GAP-011/007, GATE-H/E/X; second consumer, wire bounds, host integration, budget and license provenance |

## Capability archaeology crosswalk

All 33 historical IDs are accounted for by public range/individual mapping. The archived row-by-row KEEP/MERGE/FIX/ARCHIVE_ONLY/UNRESOLVED verdict and verification columns must be recovered separately (GAP-010). These are current navigation dispositions, not replacement historical verdicts. Paths in the archaeology summary refer to historical layouts; use the [current module map](../architecture/module-map.md).

| CAP IDs | Current capability scope and related disposition |
| --- | --- |
| CAP-001, CAP-002, CAP-003, CAP-004, CAP-005 | Authoritative persistence, reduction, scheduling, mind, observation: implemented; scoped engineering evidence GAP-004/006, GATE-H; behavior GAP-009, L-16. |
| CAP-006, CAP-007, CAP-008, CAP-009 | Research host/open semantics/execution/branch migration: implemented mechanisms; L-03, L-15, GAP-009, GATE-P; product migration not established. |
| CAP-010, CAP-011, CAP-012, CAP-013 | Authorization, G2/G3 and single-send: scoped engineering verification; L-05/06/11/12, GAP-002/007. |
| CAP-014, CAP-015, CAP-016, CAP-017, CAP-018 | Legacy bundle export/import, fence, registry and CLI: integrated; L-13–15, GATE-X; no product migration proof. |
| CAP-019 | Frozen format guard: retain fixtures and scoped evidence; L-09/14, GATE-X. |
| CAP-020 | Source inventory CLI: implemented; L-10/21, GATE-X/E provenance remains. |
| CAP-021 | G4 study workflow: implemented, L-16 NOT_RUN real study. |
| CAP-022, CAP-023, CAP-024 | Product, cache stable prefix, evidence verifier: scoped evidence; GAP-001/003/004/005/007, L-04/12/19, GATE-E independent oracle. |
| CAP-025, CAP-026 | CLI and implementation manifest/preflight: integrated engineering, GAP-006/L-10/21; preserve source identity. |
| CAP-027, CAP-028, CAP-029, CAP-030, CAP-031 | Full-state continuation, cross-store crash, counterfactual gate, multi-NPC and WP3 compatibility bridges: preserve scoped historical and integrated evidence, GAP-004/009, GATE-H/P/E. |
| CAP-032 | Cache closeout sessions: archive only, historical evidence; L-04, no replacement live claim. |
| CAP-033 | Resource closure/typed reference: UNRESOLVED, L-14/15. |

## Original product and decision coverage

The historical R0 requirements and decision records of 2026-10-24, with the 2026-10-26 open-world amendment, were reviewed through authorized archive access. The following is a scoped requirement-to-backlog crosswalk, not a reproduction of the originals or an acceptance verdict. The original requirements enumerate 40 functional IDs (F01–F17 and F19–F41; F18 is absent) and 16 invariants. Grouped rows retain all IDs; status must be interpreted at the individual requirement's scope. See [background](../../research/background/README.md) and E0001/E0010/E0026/E0027.

| Original confirmation | Current disposition and acceptance route |
| --- | --- |
| M1-C | Windows, Android and iOS ultimately need independent local world execution and authority, with paused migration. Windows CLI verified within #45; L-13–15 and GAP-011 remain. No mobile application in the first-stage acceptance scope. |
| Q17-A | Long-term architecture quality is a constraint; #15/#45 completed the recorded phase, GAP-006. It is not a demand for speculative refactoring or a frozen stack. |
| EDITING-B | Three editing levels: noncausal configuration, paused audited intervention on current state, and new history branch from a checkpoint. GAP-003; distinguish pre-display bounded rejudgment from editing levels. |
| OBSERVATION-B | Meaningful player-perceptible observations create response opportunities; minor repeats may aggregate. GAP-003/011, #4. |
| PERSONALITY-B | Inertia and evidence-driven changes affecting actual future behavior, with valid stability. L-16, #6. |
| R1-B | Fixed research baseline of five NPCs, three locations and one world, all G1–G4; bounded costs with unknown usage explicit. #4/#6, GAP-007/009, L-16; not a product capacity ceiling or approval for numerical limits. |

| Requirement IDs | Current scope / disposition |
| --- | --- |
| F01, F02, F12, F13, F14, F26 | Scoped persistence, pause, continuation, audit, replay and fence engineering evidence (#45/GAP-004); broader H/X and product transfer remain. |
| F03, F04, F23, F24, F30 | Windows CLI scope and long-term local platform/host response integration; GAP-003/011. |
| F05, F06, F08, F11, F16 | Partial cognition, autonomous action, privacy and role evidence; GAP-009, #4/#6, GATE-H/P. |
| F07, F37, F40 | Long-memory and narration acceptance unresolved; GAP-012, #4/#5/#6. |
| F09, F10, F36, F38, F39 | Open actions, world-specific rules, local precedent, dynamic facts and non-forced plot require semantic qualification; L-03, GAP-001/013, #5. |
| F15, F27, F28, F29, F41 | Three editing levels and conflict/correction boundaries; GAP-003, #5. |
| F17, F35 | Bounded failures, accounting and explicit limits; engineering scope #3, L-05/12, GAP-007. |
| F19, F20, F21 | Source-grounded initial facts and open future; GAP-013. Format interoperability is optional. |
| F22 | Licensing constraint; [dependency and license policy](../development/dependencies-and-licenses.md), REUSE-01 candidate; audit actual selected reuse. |
| F25 | Full paused migration closure: L-13–15, GATE-X. |
| F31, F32, F33 | Personality and experience-linked behavioral change; L-16, #6. |
| F34 | R1-B and full G1–G4 coverage; GATE-H/P, L-16, GAP-009; frozen verdict retained. |

| Invariant IDs | Related verification and remaining scope |
| --- | --- |
| I01, I02, I08, I09 | Trusted event/transaction/branch contracts, GAP-004/006, GATE-H; semantic quality L-03 remains distinct. |
| I03, I04, I05, I12, I14 | Pause, epoch, edit and authority boundaries; GAP-003/004, L-13–15, GATE-H/X. |
| I06, I07, I10, I11, I16 | Scoped views, model permissions, player agency and narration; GAP-003/007/009/012, #4/#5, GATE-H/P. |
| I13 | Experience attribution; L-16, #6. |
| I15 | Open-world semantics rather than fixed action tables; L-03, #5. |

D01–D10 are also retained: D01 trusted facts/cognition/narration (GAP-009/012); D02 platform and migration (M1-C); D03 license (F22); D04 independent core/interface, single writer and preferred persistence (GAP-004/011, L-15); D05 research scale (R1-B); D06–D07 preferred Rust/UI/SQLite route and optional offline preprocessing (Q17-A, GAP-013, not a frozen stack); D08 alternative-core selection recommendation (not a permanent prohibition or defect); D09 method reference and optional interoperability (F21); D10 open semantics with trusted history (L-03, ADR-0001). Preserve the distinction between approved behavior and candidate mechanisms, numerical thresholds or future features. Concurrent multi-device writes, multiplayer, parallel worlds and automatic cloud sync are not first-stage commitments.

## Dependency-aware backlog

1. Preserve the integrated baseline and reconcile source inventories: GAP-010 and GATE-E evidence/access and independent review ownership can proceed without live execution. GAP-001 is the first discrete product correctness decision before mixed causal scenarios. Resolve GAP-002 only if historical recovery is needed; do not block a fresh authorized campaign merely to recreate old bytes.
2. #4: design bounded causal loop and scoped G2 controls; #3 engineering is closed but L-05/GAP-007 fresh qualification and actual authorization remain prerequisites. Review identity limitations for claim-specific use. No automatic live approval.
3. #5: recover exact SEM criteria and design in parallel; live execution depends on workable #4 loop and fresh admission. #6 G1 planning can proceed in parallel and reuse #4; G4 confirmation requires qualified second model, assessors, statistical design and separate A4 authorization.
4. Define uncovered product editing/observation, host/mobile integration, memory/narration and initial-world scope (GAP-003/011/012/013/014), full G2 and H qualification (GAP-009/GATE-H), independently verified X/E and provenance (L-21/GATE-X/GATE-E). Decide product migration contract before resource closure/activation integration; not a prerequisite to the existing local causal loop unless selected scenario requires it.
5. Address archive build portability and performance/quality maintenance only against explicit acceptance targets. Preserve constraints, historical resolved work and #18 deferral.

No implementation issue is automatically created or closed by this index.

## Coverage and verification boundary

Baseline tree enumeration and public document/issue inspection establish the listed starting inventory, not a complete file-by-file source and test audit. The PR review enumerated 537 tracked blobs, including 110 under `src/` and 328 under `tests/` (including fixtures). Targeted inspection of the product world declaration, product view, player plan parser, narration and retrieval interfaces, session entry points and crate exports confirmed GAP-014 and the existing mixed-clause construction. These counts describe the reviewed PR tree, not test execution or exhaustive semantic coverage. #15, #45 and #3 acceptance records were reused at their recorded revisions. Source inspection confirms the mixed-clause construction remains present; no new code execution, research experiments or provider sends were performed. Authorized archive inspection recovered R0 requirements, six confirmations, ten decisions and the 55 WP0 protocol cases. The 39 reconstructed NOT_RUN candidate IDs require confirmation against E0119; exact per-CAP verdict rows and the later SEM clauses remain unavailable. Review remaining active implementation/test files and original issue/PR acceptance histories before claiming exhaustive reconciliation. The private publication denylist is operator-controlled; its check must be performed against the actual outgoing commit and metadata before final publication acceptance. Documentation CI is separately required on the candidate. Root project declarations remain intentionally separate from technical status; current toolchain instructions follow the repository pin, and historical measurements remain labeled.
