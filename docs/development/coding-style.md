# Coding style

This guide applies to new and modified code, including tests, build scripts and
code written by agents. It complements [AGENTS.md](../../AGENTS.md), which
takes precedence for architecture, authorization and evidence constraints.
Use the [module map](../architecture/module-map.md) to locate responsibilities
and the [build matrix](build-and-test.md) for validation.

## Formatting and naming

- Follow the [Rust Style Guide](https://doc.rust-lang.org/style-guide/) and
  default Rustfmt configuration. Apply the existing EditorConfig and Git
  attributes; do not introduce personal formatting preferences.
- Use idiomatic Rust naming: snake case for functions, variables and modules,
  upper camel case for types and traits, and upper snake case for constants.
  Use established domain terms consistently; avoid opaque abbreviations.
- Name active modules, source files, tests and helpers for the subsystem,
  operation or behavior they own. Use semantic snake_case for Rust source and
  integration-test files; do not encode transient delivery milestones in new
  implementation names. Established terms such as NPC, API and CLI are valid.
  The repository checker guards active Rust paths against new delivery labels;
  frozen fixtures are excluded; the check does not scan code or evidence IDs.
- Keep existing public Rust paths and Cargo executable/test selectors when
  changing them would break consumers or operator scripts. Use one explicit
  target path or a narrow re-export, not duplicate implementations or test
  harnesses. New CLI target names should follow Cargo's kebab-case convention;
  retain existing target spelling for compatibility. Document exceptions in
  review and obtain maintainer approval before removing compatibility names.
- Preserve research protocol identifiers, evidence and test-ledger IDs,
  serialized strings, feature flags, environment variables, frozen fixture
  paths and digest domains. A protocol-specific research tool may keep its
  registered name when it identifies an actual protocol rather than a work
  package. Do not rename an identifier until its readers are classified.
- Prefer imports at module scope, grouped according to the surrounding code.
  Use explicit imports where they improve clarity; avoid unnecessary glob
  imports outside conventional test modules.
- Follow the existing language policy for comments, identifiers and technical
  prose. Preserve contractual error codes, schema fields and historical
  identifiers; do not rename them for style alone.

## Module organization

- Locate the owner in the [module map](../architecture/module-map.md)
  before adding files. Prefer a native Rust child module under the responsible
  subsystem or existing implementation owner. Add a directory when it expresses
  meaningful cohesion or private ownership, not to meet a size or depth quota.
- Distinguish a physical source path, a logical Rust module path, a public
  import and a binary-qualified test identity. Existing root `#[path]`
  declarations preserve established logical identities; they are a compatibility
  exception, not the pattern for new modules. Do not declare the same file in
  both the root and a subsystem.
- Use the owning module's actual logical path in new internal imports.
  For example, use `crate::actor::request` for a native child and
  `crate::open_runtime` for an owner still declared at the root. Inside a
  subsystem prefer local child or sibling imports where they clarify ownership.
  Keep established public import paths as narrow re-exports when evolving the
  logical tree. Do not introduce new root aliases for ordinary internal code.
- Review dependencies and visibility independently of directory placement.
  Keep implementation-private items private; use the narrowest visibility
  that supports real consumers. Do not use a directory, a re-export, or
  `pub(crate)` as evidence that a trust boundary is enforced.
- Keep private invariant tests with their implementation owner and cross-module
  or subprocess contracts in existing integration targets. Preserve registered
  selectors, feature gates, ignored dispositions and historical evidence.
  Moving a public module to a native child with a re-export can still change
  unit-test identities. Retire a compatibility declaration only with an
  explicit consumer inventory, a verified identity mapping or parity, and
  review of the public and research contracts.
- Review every source relocation using the
  [implementation identity checklist](build-and-test.md#source-names-and-implementation-identity).
  Avoid copying entire modules or adding generalized facades merely to conceal
  structural complexity.

## Readability and design

- Prefer straightforward control flow and small, cohesive functions. Use
  iterators, combinators and generics where they clarify intent, not merely
  to shorten code. Avoid needless nesting, cloning and allocation.
- Search for existing domain types, validators and helpers before adding
  another implementation. Keep authoritative decisions in one place.
- Extend the module responsible for the behavior. Keep implementation
  details private or crate-visible where possible; apply the
  [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/) when
  designing public interfaces. Do not widen visibility for test convenience.
- Introduce abstractions to solve demonstrated problems. Prefer concrete
  implementations until a shared abstraction has a clear purpose.
- Prefer existing dependencies and standard-library facilities when suitable.
  Justify new dependencies, features and changes to the lockfile in review.
- Keep unrelated renames, formatting changes and structural refactors out of
  functional patches. Do not impose arbitrary function or file size limits.

## Types, errors and trust boundaries

- Represent distinct identities, validated values and state transitions with
  appropriate types where practical. Prefer exhaustive matching over wildcard
  arms for closed domain enums when each state requires explicit handling.
- Use `Result` for recoverable failures and `Option` for legitimate absence.
  Preserve meaningful failure context and stable error codes. Do not collapse
  authorization, malformed input and absence into an indistinguishable default.
- Avoid `unwrap()`, `expect()`, unchecked indexing and panics on fallible
  production paths. They may be appropriate in tests or for demonstrably
  enforced internal invariants; make the reason clear when it is not obvious.
- Validate untrusted input at the responsible boundary. Reuse existing
  admission, identity and authority mechanisms rather than constructing
  parallel paths. Do not infer trust from model output or add silent fallback.
- Keep replay deterministic and free of model calls. Do not introduce
  uncontrolled time, randomness or external I/O into deterministic reduction.
- Preserve event, wire, storage and digest semantics. Review compatibility and
  downstream consumers before changing serialized representations or ordering.
- Prefer safe Rust. New `unsafe` operations must have a concrete justification
  and a local safety explanation covering the required invariants.

## Comments and diagnostics

- Explain intent, constraints, non-obvious behavior and the reasons for
  tradeoffs. Do not narrate obvious statements or preserve transient agent
  conversations and implementation attempts in source comments.
- Document public contracts, failure conditions and relevant invariants.
  Update comments when behavior changes; remove stale explanations in scope.
- Keep diagnostics actionable and consistent with the existing interface.
  Do not expose credentials, private cognition or restricted operator data.
  Preserve stable machine-readable errors and evidence boundaries.

## Tests and static analysis

- Follow the neighboring test structure and naming conventions. Search for
  relevant coverage before creating new tests; add regression coverage for
  defects and changed contracts.
- Test observable behavior rather than incidental implementation details.
  Include boundary and rejection cases for changes to validation, storage,
  replay or authorization, with fault cases where applicable.
- Make ordinary tests deterministic and isolated. Use controlled inputs,
  temporary state and existing fake providers rather than live model calls.
  Do not modify frozen fixtures or weaken assertions to obtain a pass.
  Justify test replacement, consolidation or retirement in review; preserve
  applicable regression coverage and follow the test policy in AGENTS.md.
- Run the applicable checks in the [build matrix](build-and-test.md).
  Rustfmt checks are automated; Clippy warnings are currently non-fatal.
- Do not introduce avoidable new Clippy warnings. Investigate warnings in
  changed code; fix them or document the reason for an exception in review.
  Keep necessary lint allowances narrow and explain their justification.
  Do not perform a blanket cleanup of existing warnings or disable lint
  categories to hide findings.

## Review and scope

Review the actual change for correctness, readability, unnecessary complexity,
module boundaries, compatibility and adequate regression coverage. For
authorization-sensitive code, also check rejection paths and whether the
existing trust boundaries remain intact.

Explain any compatibility or design constraint that motivates a style
exception in the PR. Follow [CONTRIBUTING.md](../../CONTRIBUTING.md) for
parallel ownership, integration and review.

### Historical compatibility names

Use domain names for new internal code and public entry points. Historical
protocol-version values, serialized keys, evidence identifiers and registered
Cargo/test selectors are compatibility contracts, not new implementation names.
Keep exact old public methods as forwarding wrappers when introducing semantic
entry points; keep existing request types available through re-exports to avoid
changing their identity. A version-specific research contract may retain its
registered name, but ordinary implementation helpers should describe their role.
