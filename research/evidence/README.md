# Evidence index and publication eligibility

The historical index holds 247 entries (`E0001`–`E0247`). Each carries byte
count, SHA-256, date, confidence and `public_eligibility`. Of the 247,
205 are public, 24 require license review, 18 require redaction or exclusion
and 0 are undetermined. This document defines the scheme and eligibility rules.

## 1. Index scope

| Field | Meaning |
| --- | --- |
| `evidence_id` | Stable historical ID, `E0001`–`E0247` |
| `bytes` | Byte count measured during closeout |
| `sha256` | Measured lowercase hexadecimal; directory evidence records size only and notes that the directory package was not hashed file by file |
| `date` | Prefer filename date; otherwise local file mtime |
| `confidence` | `confirmed` / `provider-reported` / `unverified` |
| `public_eligibility` | `public` / `pending-license` / `restricted` / `unknown` |

Later documents cite E0248 (bounded product runs), outside the historical
247-item statistics. Its full metadata and original are not provided in the
public repository; do not infer its SHA-256, eligibility or confidence from
existing summaries.

The `date` mtime belongs to the **preservation copy**, not necessarily the
original creation time. Use filename dates and document contents for chronology.

Index `status` totals: success 196 / partial 42 / failure 8 / unverified 1.
`status=success` means the evidence file is complete, readable and not
classified as failed; it **does not establish the research conclusion**.

## 2. Publication eligibility

| Classification | Meaning | Count |
| --- | --- | ---: |
| `public` | May be published directly (minimal formatting if necessary) | 205 |
| `pending-license` | Content may be discussed, but third-party rights or model output require license/terms review first | 24 |
| `restricted` | Sensitive fields, environment fingerprints or credential clues require redaction or exclusion | 18 |
| `unknown` | Rights ownership undetermined | 0 |

### Classification rules

1. **Prefer publishable metadata:** hashes, byte counts, exit codes, Boolean
   declarations and schema field names do not themselves contain third-party
   rights.
2. **Own contracts and adjudications may be published:** closure contract,
   five-gate adjudication, case matrix, experiment ledger and these documents.
3. **Third-party code copies are `pending-license`:** third-party RP frontend
   source and evidence metadata collected during research have not received
   item-by-item license review; do not publish them as attachments.
4. **Original model output is `pending-license`:** provider response bodies,
   world-book and prompt fragments in requests implicate service terms and
   third-party content.
5. **Credential clues are `restricted`:** files containing tokens, keys,
   authentication headers, environment variable values, account pool status
   or local path fingerprints.
6. **Size threshold:** an item above about 20 MB or directory package above
   about 100 MB goes to external attachments; retain only SHA-256 index
   and purpose in prose.
7. **Internal circulation does not imply permission to publish.**

The claim classification and the raw preservation asset classification are
separate. The 2026-12-10 recovery report records E0105 and E0119 as confirmed
claims with restricted raw preservation copies. Publish only sanitized
acceptance and disposition summaries; do not attach the originals. See the
[evidence directory](../../docs/evidence/README.md#recovery-and-index-reconciliation-2026-12-10).

### Redaction rules for `restricted`

- Remove account/key/token/authentication-header values, process identifiers,
  usernames, user directories in absolute paths and internal hostnames.
- Retain field names, Boolean declarations, hashes, byte counts and whether
  a port is loopback.
- **Never alter historical SQLite ledger bytes** (the contract prohibits
  modifying historical schema/bytes). A ledger is either excluded or
  published in full; partial rewriting is prohibited.

### Recommended representation for `pending-license`

Represent model output by digest + byte count + structured classification +
conclusion instead of original text. This supports hash comparison without
redistributing the original. All raw-request / raw-response index entries
follow this rule.

## 3. What the repository contains and omits

**Contains:** conclusions, judgments, IDs, hashes and byte counts,
reproduction commands and publication eligibility determinations.

**Omits:**

- Provider request or response bodies.
- Third-party code copies.
- Credentials, tokens, account pool status or environment fingerprints.
- Historical SQLite ledgers.
- Attachment packages above the threshold.

Conclusions are **traceable** (IDs locate archived originals), not
**self-proving** (the repository alone cannot establish them). See L-21 in
[known limitations](../../docs/limitations/known-limitations.md).

## 4. Three decisions reserved for the contracting party

1. **Whether model output may be redistributed:** determines whether SEM/G3/G4
   evidence is original text or digest + classification, directly affecting
   external review of G3 failure boundaries.
2. **Whether third-party code copies remain in the public package:** retaining
   them creates license risk; exclusion weakens verifiability of survey
   conclusions. Keep them in restricted archives and publish hashes and
   summaries only.
3. **Whether historical ledgers are published whole or excluded whole:**
   byte preservation precludes partial redaction, requiring an explicit decision.

## 5. Evidence citation format

```text
Conclusion (E0119, confirmed, public)
```

Include all three: ID, confidence and publication eligibility. Without any
one, readers cannot judge whether the reference may be used or repeated.

## 6. Cross-consistency checks (examples supporting index credibility)

These byte-level comparisons were performed during closeout:

- Three 005 ledger copies have identical bytes and digest: E0063, E0140.
- Original 005 response preserved at 38,287 bytes, matching its
  `raw_response_bytes` and digest: E0127, E0130.
- Two delivery ZIPs are byte-identical (review did not alter content):
  E0241, E0244.
- Two input packages are byte-identical: E0247, E0128.
- Pilot08 `research.sqlite` and post-commit copy are byte-identical:
  E0228, E0230.
