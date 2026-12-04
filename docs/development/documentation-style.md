# Documentation policy

This document defines RealWorld's document categories, factual claims and
validation requirements. Formatting changes must not alter the boundaries of
engineering or research evidence.

## Document categories and language

| Type | Policy |
| --- | --- |
| Bilingual root READMEs | Project declarations; preserve HTML, badges, centered layout, literary expression and personal vision |
| `docs/overview/` | Bilingual technical overviews; keep corresponding sections and factual meaning synchronized |
| Architecture, mechanism and development documents | Objective technical English; explain mechanisms, evidence, limitations and entry points |
| `research/` | English for active research summaries and indexes; distinguish original evidence, historical records, research conclusions and current status |
| `CHANGELOG.md` | Keep a Changelog; preserve historical data and defect status |
| `SOURCE_LINEAGE.md` | Generated; regenerate and verify after changing its generator |
| Licenses, third-party notices, frozen materials and fixtures | Preserve legal meaning, bytes or generation constraints; exempt from ordinary Markdown formatting where necessary |

English is authoritative for active engineering and research documentation.
Write new or updated technical documents, architecture decisions, work plans,
task specifications, implementation records, agent instructions and handoffs,
reviews, validation reports, code comments, error codes, schema fields, commit
messages and PR descriptions in English. Use English for inter-agent engineering
communication; direct communication with the maintainer may use their preferred
language.

Keep the bilingual root READMEs and technical overviews semantically synchronized;
sentence-by-sentence translation is not required. Localized editions, original
quotations, frozen evidence, historical originals, immutable fixtures and legally
constrained materials are exceptions. Preserve their original content and
evidence boundaries. Do not create redundant translations of active English
documents by default. The repository checker rejects Han characters in canonical
working Markdown prose and new ordinary commit subjects as a lightweight
regression guard, not as proof that prose is English. The four public bilingual
README/overview files, generated source lineage and immutable fixture trees are
exempt from the language guard. Code spans and fenced blocks may retain exact
original-language literals (such as actual CLI output); do not use them to
evade the English prose requirement. Any additional exception must be explicit
and narrow.

## Facts and evidence

- Use the five capability terms from the [terminology](terminology.md):
  Implemented, Verified, Experimental, Unsupported and Unresolved.
- Distinguish implementation, offline verification, real-model verification and
  production usability; engineering closeout does not imply R1 GO.
- Record the commit, platform, toolchain, feature set, command, counting method
  and evidence source for numbers. Do not recast historical records as current
  measurements. Do not conflate not run, failed, blocked and unverified.
- Cite originals using stable evidence IDs, capability IDs and test ledgers.
  Identify historical index coverage separately from later records; do not
  duplicate original ledgers or renumber them.
- Use [known limitations](../limitations/known-limitations.md) as the entry point
  for limitations, [build and test](build-and-test.md) for build commands, and
  [CONTRIBUTING.md](../../CONTRIBUTING.md) for contribution and release procedures.
- Check commands, paths, modules, features and error codes against source. Mark
  unverified commands and results explicitly; do not present design intent as
  measured results.

## Formatting and references

- Use UTF-8 without BOM, LF and a final newline, subject to `.gitattributes`.
  Preserve PowerShell/CMD line-ending rules and the original bytes in
  `fixtures/**` and `tests/fixtures/**`. Do not renormalize the entire repository.
  Frozen, hash-bound and generated materials follow their own constraints first.
- Ordinary technical documents use one H1, consecutive heading levels, GFM
  tables and explicit code-fence languages. Root README HTML headings and
  declaration structure are exceptions; generated, legal and fixture documents
  do not require the ordinary template.
- Name active Markdown files by their subject in kebab-case. Standard root
  names, paired README translations, generated indexes and stable research or
  evidence identifiers are deliberate exceptions. Distinguish historical
  commands from current executable instructions; update current links and
  paths when moving implementation files without rewriting historical facts.
- Use inline code for paths, commands, versions and symbols; use YYYY-MM-DD for
  dates. Distinguish Cargo package versions, research snapshot names, Git tags
  and GitHub Releases.
- Prefer relative repository links; check case, percent encoding and GitHub
  heading anchors, including duplicate headings. Directory entry points must
  exist. External links to official standards, papers, upstream documentation,
  licenses and badges are allowed. Distinguish broken, restricted, timed out and
  unverified links rather than deleting them blindly.
- Mark external archive or historical workspace paths as code, identifying their
  source and retrieval method. Do not treat them as public repository-relative
  links; see the [evidence directory](../evidence/README.md).
- Do not publish credentials, original restricted evidence, internal hostnames
  or user directories. Use placeholders in examples.

## Imported skill documents

The exact upstream Markdown files documented in
[project skills](../agents/skills.md) retain original front matter,
heading structure and example fence formatting. This narrow style
exemption does not waive UTF-8/LF, language, internal-link or evidence
requirements and does not apply to first-party documentation.
The original license and version are retained.

## Technical writing and maintenance

Mechanism descriptions prioritize the problem, implementation entry points,
invariants, evidence scope and unproven claims. Avoid promotional wording and
unsupported capability claims; use tables for parallel facts. The owner of a
fact change updates its canonical document, associated overview and paired
translation together. Other pages should link rather than duplicate. Historical
records receive only explicitly identified additions or formatting fixes;
preserve original research data.

Before committing, check the document inventory, links, formatting, terminology,
versions, evidence references and actual code. Record formatting exemptions and
their reasons. Automated checks do not replace factual or language review.
