# Quick start

Build the product binaries, create a session, play the offline world and
replay it without a model call. The commands and numbers below are recorded
measurements against the source tree, not estimates or fresh HEAD results.
This is the shortest executable path for RealWorld `v0.1.0-research`.

## 0. Prerequisites

- Rust toolchain: use the [repository pin](../../rust-toolchain.toml)
  (1.100.1 at this baseline), edition 2024. The earlier 1.99.1 measurements
  are historical.
- Windows requires MSVC build tools (measured 17.14).
- Offline builds require a local registry cache; with the cache present,
  `--offline --locked` can be added.

Do not place source or evidence files in a RealWorld session directory.
`init` requires an empty destination, which becomes the runtime data directory.

## 1. Build

```powershell
cargo build --release --features research-pilot,offline-admission
```

Historical Windows builds produced 15 executables. See
[build and test](../development/build-and-test.md) for sizes and measurement
scope by commit. These are not fresh measurements of the current HEAD.

Without features, the measured closeout result was zero errors from
`cargo check --all-targets` (no separate release build). The difference is
the live path: without `live-model`, `play --config` with live configuration
fails closed with `LIVE_MODEL_UNAVAILABLE`; the offline path is unaffected.

## Try the included ferry

Run `realworld_demo visit` and choose **3** for the included offline Dawn
Ferry. Enter a new save directory and choose a role; no separate world
file or repository checkout is needed. You start paused. Read the opening,
then use `/resume` to act. Use `/quit` to save and **2** on a later visit to
return. Choose **1** for a different, separately reviewed opening or edition.
The included example is not a live-model visit.

## 2. Create a session

```powershell
target\release\realworld_demo.exe init --session local-run\session-1
```

Output is a JSON object with `status` (`initialized`), `mode`
(`SEED/NOT_LIVE`), `world_id`, `branch_id` (`product-demo-main`),
`session_id`, `open_db` and `research_db`.

The default world `product-demo-archive-v1` is a synthetic archive setting:
five NPCs (`npc-a`…`npc-e`) and three locations (`loc-commons` entrance hall,
`loc-mirror` reading room, `loc-archive` archive room). Another available
world is `product-demo-snowbound-mountain-inn-v1`:

```powershell
target\release\realworld_demo.exe init --session local-run\session-2 --world product-demo-snowbound-mountain-inn-v1
```

After initialization the directory contains:

```text
session.json         Session identity, world and branch, pack digest
cursor.json          Next step, pause, clean stop and optional interpretation hold
product_slots.json   Decision slots, live authorization bindings and call limits
product_writer.lock  Single-writer file lock held by interactive process
product_live_ledger.json  Copy of the same ledger
world.json           Public world materials and UNSUPPORTED list
seed.json            Seed events
open.sqlite          Open-world store
research.sqlite      Research-host store
evidence/            Persisted request and response per call
```

### Reviewed origins

Use the same executable with [a small harbor](../examples/reflection.json)
and [a larger icehouse](../examples/messenger.json). These synthetic
examples cover [#140](https://github.com/Mustayot/RealWorld/issues/140)'s
first contrast: optical reflection versus a reflection that can carry a
message under conditions. No recompilation, model connection
or registration is needed. Run from the repository root with new paths:

```sh
cargo build --locked --bin realworld_demo
demo=target/debug/realworld_demo
root=$(mktemp -d)
"$demo" init --session "$root/a" --reviewed-world docs/examples/reflection.json
"$demo" init --session "$root/b" --reviewed-world docs/examples/messenger.json
for id in a b; do
  printf '/look\n/wait\n/quit\n' | "$demo" play --session "$root/$id"
  printf '/resume\n/fork %s\n/quit\n' "$root/$id-child" | "$demo" play --session "$root/$id"
  "$demo" replay --session "$root/$id-child"
done
printf 'go workshop\n/quit\n' | "$demo" play --session "$root/a-child"
printf 'go porch\n/quit\n' | "$demo" play --session "$root/b-child"
```

Do not combine `--world` and `--reviewed-world`. The reviewed save contains
a private `reviewed-world.json`; keep it with its session. Subsequent
commands use the saved copy, never the input path. Changing it invalidates
the binding. To edit a world, initialize a new origin. The offline responder
can exercise exact moves and actor scopes but cannot judge novel laws.
See [ADR-0006](../decisions/adr-0006-reviewed-worlds.md) for field meanings,
compatibility and bounds.

### Creating from text

Use a private terminal. The offline creator shows **all** source lines and
secrets, unlike the player console. Start with these invented notes:

```sh
cargo build --locked --bin realworld_demo
demo=target/debug/realworld_demo
root=$(mktemp -d)
printf '%s\n' 'Jun and Liv tend the Salt Yard.' 'A mirror carries a whisper unless it rains.' > "$root/premise.txt"
printf '%s\n' 'A mirror carries no sound.' > "$root/notes.txt"
"$demo" create --output "$root/edition" --source "$root/premise.txt" --source "$root/notes.txt"
```

Follow the Chinese prompts. One possible reading:

1. Start at 500 milliseconds. Enter `Salt Yard`, describe it as `Open kettles.`
   and leave the next place blank. With several places, enter only the
   one-way connections you want, by number.
2. Enter `Jun`, occupation `worker`, blank goal; then `Liv`, occupation
   `keeper`, goal `Guard the gate.`. Leave the next name blank. Offer both
   roles with `1 2`. In an interactive terminal, an out-of-range or
   repeated decimal role number asks again without losing the existing
   map and cast. Correcting the choice does not bypass edition review. Only use public information in names and occupations.
3. Pick line option `2`, blank for the entire line, `2` for law, `p` for
   public, and `Posted rules.` for how people know it. Repeat with line
   option `3`, blank, `2`, `p`, `Another account.`. This time, identify
   judgment `1` as incompatible and keep the first with `1` or replace it
   with `2`. Enter `0` at the next passage prompt.
4. Check the audiences, chosen law and rejected alternative. Type `yes`
   only if correct. To reconsider an existing conflict, enter `改选 2` to
   select reading 2 from its displayed group. This repeats the review
   without re-entering the source. Enter `no` to cancel. This step does
   not edit quotations, audiences, dates or already written files.

After success, run `"$demo" visit` from the same working directory.
Choose `1` and paste the printed creation output directory, not
`review.json` or an origin filename. Enter a fresh save path and pick
the starting time and character by number. In an offline terminal the
start menu shows the names and occupations the author offers at each
start, not where those people are or what they know. Try `/recall` and
`/quit`.
Reopen with `visit` option `2` and the save path alone. For another
reading use a new output directory and a new save. Never publish the
private `review.json`, compiled origins, terminal output or save.

This is a [guided snapshot](../decisions/adr-0007-source-interpretation.md#guided-snapshot),
not automatic interpretation or a test of how a model applies the law.
Use the editor workflow below for timed handoff constraints or a different
map, roster or non-player goal at each start.

### Comparing starting times

For one setting at different dates, add `--timeline` before the sources.
Here is an invented fact that Liv learns before the book tells the reader:

```sh
printf '%s\n' 'Jun and Liv tend the Salt Yard.' 'The kiln has two doors.' > "$root/yard.txt"
"$demo" create --output "$root/dated" --timeline --source "$root/yard.txt"
```

1. Enter `499 500` for two starts on the same millisecond clock. Enter the
   same place and people as above, with both goals blank. Offer `1 2`.
2. Choose passage `2`, blank for the whole line, `1` for fact, `2` for Liv
   and `I lifted a floor tile.` for how she knows. Enter `10` for when the
   fact became true, blank for no expiry, `999` for disclosure to the
   reader and `500` for when Liv learned it. Choose `0` to finish.
3. Inspect each private review. The first should show the fact as active
   but hidden. Only the second should show Liv as informed. Approve each
   with `yes`. A conflict selection applies to the whole edition and
   repeats every review from the first start. A rejection or unfinished
   reapproval writes neither start.
4. In `visit` option `1`, use the same printed `$root/dated` directory
   for both starts. Choose `1` for 499 or `2` for 500, each with a fresh
   save. As Liv, `/recall` shows the discovery only in the second life.
   As Jun it appears in neither. Waiting in the first life cannot deliver
   the second life's memory. Only events in that life can change what you know.

### Setting up a different life at each start

In an edition with several starts, enter `开局设置` during a start's
private review. Use the displayed person numbers to offer a different
set of roles; leave the line blank to keep the current choices. Then
enter a person number and a place number for any existing character whose
starting place you want to change, including someone not offered as a
playable role. A blank line completes the edit; `返回` discards both kinds
of change. Use only people and places already in this edition. Placement
changes who starts nearby without changing playability, what anyone knows
or the world's routes. It is not a travel event.

The other starts keep their settings, but every approval is tied to the
whole edition. After an edit, review and approve all starts again before
any files are written. Visit the new edition in a fresh save; an existing
save is not updated.

### Adding starting possessions

At a start's private review, enter `物品`. Choose the holder, an
active fact that the holder knows, and an item name quoted from that fact.
For example, after keeping *Liv carries the brass token*, select Liv and
enter `brass token`. Choose the fact that actually shows who has the item.
Rumors, rejected readings and facts unknown to that holder cannot be used.

This replaces only the displayed start's list. Enter a blank holder to
finish (or remove all items with an empty list); `返回` keeps the old
list. The review shows each item, owner and cited fact. If a conflict
change invalidates a citation, explicitly revise the list or restore the
reading. The program does not silently substitute an owner or citation.
Reconfirm every start before any files are written. In a new life,
`/look` shows the occupied role's own possessions.

### Reviewing source evidence

The [chart house dossier](../examples/source-review.json) is an original,
already interpreted example for two entry times. This is an editor tool,
not automatic extraction. Keep both the review and compiled origin private.
Review the numbered passages, assertions, dates, audiences and selected start
before accepting. Resolve any listed conflicts and repeat the review.
Use a new directory outside the repository:

```sh
cargo build --locked --bin realworld_demo
demo=target/debug/realworld_demo
root=$(mktemp -d)
source_file=docs/examples/source-review.json
"$demo" source-review --input "$source_file" --entry early
```

For the differences between two starts in the same private dossier, use
their one-based order in the dossier. No source IDs or approval are needed:

```sh
"$demo" source-compare --input "$source_file" --starts 1 2
```

The report keeps source order and separates applicability, the audience at
entry, source disclosure and recorded learning. Each changed assertion
distinguishes its interpreted `statement_text` from the original
`source_passage` at the one-based `source_line`. It lists changes and an
unchanged count, plus any unresolved rows and changed starting setup.
Comparing a start with itself yields no changes. This report is private:
it does not compile an origin, produce an acceptance token or update a save.

Copy the non-null `accept` value from the individual review, not a
comparison. A different entry (try
`late`) or an edited file needs its own review. Compile first; initialize only
if compilation succeeds:

```sh
read -r token
"$demo" source-compile --input "$source_file" --entry early --accept "$token" > "$root/origin.json" &&
  "$demo" init --session "$root/life" --reviewed-world "$root/origin.json" &&
  printf '/look\n/wait\n/quit\n' | "$demo" play --session "$root/life" &&
  "$demo" replay --session "$root/life"
```

A later disclosure can explain existing circumstances without telling the
player or forcing a future scene. See [ADR-0007](../decisions/adr-0007-source-interpretation.md)
for the time, provenance and inventory rules.

### Choosing a role

The [public dawn ferry opening](../examples/ferry-dawn.json) is ready
to play offline. Liv and Noor already know one another; you can try each
role in a separate save without preparing any source or acceptance value.

```sh
cargo build --locked --bin realworld_demo
demo=target/debug/realworld_demo
"$demo" visit
```

Choose `1`, enter `docs/examples/ferry-dawn.json`, then enter a new save
directory and choose `1` for Liv or `2` for Noor. Use paths without shell
quotes. The session opens paused. Inspect with `/look` or `/recall` and use
`/resume` when ready. While running, `/fork <new directory>` keeps you in
the original. After `/quit`, choose `2` in `visit` and enter either
directory. The Chinese prompts guide both visits. With terminal input and
output, an invalid start or role number asks again without losing the
earlier selections or creating a save. Scripted input still stops at the
first invalid number, and end of input stops either mode. Without an
operator configuration this rehearsal cannot open a live-bound save or
improvise replies.
When choosing from a compiled edition in an offline terminal, use
`b` at the role prompt to go back to the start list without reopening
the edition. From that start list, or from the role menu for a single
reviewed file, `b` returns to the main menu without creating a save.
Use `q` to cancel from a start, role, path or main menu.
At a path prompt use `b` to return to the main
menu, or `./b` and `./q` for literal filenames. A missing opening can
be corrected before choosing a save. If the destination is occupied,
enter an empty or new directory without repeating the role selection.
Malformed material and initialization errors still stop the visit.
Configured visits and scripted input do not use these controls.

For a supported offline handoff in this opening, play as Liv and wait
until Noor is in the same room. If `/look` still lists the Iron key among
your possessions, `把Iron key交给Noor` is the exact handoff phrase. The
world still checks custody and any applicable handoff constraint. This
does not teach the offline fixture to interpret other requests.
If the role later receives an item, its exact label in the current
`/look` inventory can also be used in this handoff form. For example,
Noor can use `把key交给Kit` while `key` is held and Kit is in range.
Both forms need a current local listener for an exact offline hint.
Without one, the fixture cannot infer a delivery method. This is not a
world rule against sending things elsewhere.
This does not expose the original owner's private description. An old
receipt is not current custody, and a name that matches more than one
item or person does not select either.

To reproduce the shipped opening, review the original public synthetic
[ferry dossier](../examples/ferry-roles.json) as the author. Copy the
non-null acceptance value when the dawn entry is correct. Other material
still requires its own review. Keep private dossiers and saves out of the
repository.

```sh
root=$(mktemp -d)
source_file=docs/examples/ferry-roles.json
"$demo" source-review --input "$source_file" --entry dawn
read -r token
"$demo" source-compile --input "$source_file" --entry dawn --accept "$token" > "$root/ferry.json" &&
  "$demo" roles --reviewed-world "$root/ferry.json"
```

The [player regression](../../tests/product_session_lifecycle/reviewed.rs)
compares the shipped JSON with fresh compiler output and uses the shipped
opening in the ordinary visit, save, fork and return flow.

With an output directory from `create`, choose `1` and give that
directory instead of an individual file. Supply a new save directory, then
choose the authored starting time and a role. The picker reads the count
in `edition.json` (when present) and the numbered compiled origins, never
the original text or `review.json`. Dates are authored entry times, not
the time of events in an existing life. All numbered origins must be
consecutive, valid and compatible; gaps and linked origins are refused.
A marked edition also requires the declared number of origins. Copy
`edition.json` with the origins. If a copy is incomplete, restore the
missing files or create again in a new private directory. The count is
not authenticity evidence. In a markerless legacy directory, a retained
complete prefix can still appear to be a shorter edition. An explicitly
selected direct origin file still works.
The separate operator path below still requires explicit authorization.

For non-interactive setup, choose an offered ID, not a display name. In play, try `/recall`, then
make your own choice. Liv could say `/say I am staying ashore.` or
`go upstairs`. Neither is required. The offline fixture checks the
mechanics and cannot improvise a natural reaction.

```sh
"$demo" init --session "$root/first" --reviewed-world "$root/ferry.json" --role liv
"$demo" play --session "$root/first"
"$demo" init --session "$root/second" --reviewed-world "$root/ferry.json" --role noor
"$demo" play --session "$root/second"
```

Use `/quit` to finish each visit. Reopen the same directory without
`--role`, then use `/resume`. A fork keeps the role. To change roles,
start a new life. [ADR-0008](../decisions/adr-0008-reviewed-role.md)
describes the binding and the difference between private memories,
current facts and NPC profiles.

## 3. Interactive play

```powershell
target\release\realworld_demo.exe play --session local-run\session-1
```

Startup identifies offline simulation or the configured provider, then
shows the current place, its public description, known routes, witnessed
possessions and up to five recent observations. A selected role can also
have an entry-time relationship memory. This is not a claim that the
relationship is unchanged. A quoted report is what the speaker said,
not proof of its contents. Quiet automatic steps do not print repeated
prompts. The structured banner remains available in the local transcript.
On an ordinary offline return, if an input was left unconfirmed, the
console suggests checking confirmed observations and describing the next
action. It does not restore the question or submit an answer.

Available commands:

| Command | Purpose |
| --- | --- |
| `/recall` | Recall scoped entry history in a selected role without acting |
| `/look` | Inspect the current scene and up to five recent witnessed observations without advancing |
| `/look all` | Inspect all witnessed observations available to the role, in order |
| `/look find <text>` | In ordinary play or visit, show complete observations from `/look all` whose displayed text contains this exact, case-sensitive phrase |
| `/look with <label>` | In ordinary offline play or visit, recall up to five recent witnessed exchanges with the exact label shown in dialogue |
| `/evidence` | Inspect the corresponding event, receipt and fact references without acting |
| `/say <text>` | Speak to actors at the same location; length-limited, recipient reachability validated before delivery |
| `/whisper <full name> \| <text>` | In ordinary offline play or visit, speak to one exact, unambiguous local listener; a missing or ambiguous name never falls back to a broadcast |
| `/reply <exact heard words> \| <reply>` | Privately answer a witnessed speaker who is still local, even among namesakes. |
| `/aside "name" "name" \| <text>` | In ordinary offline play or visit, whisper once to an explicit group of local listeners |
| `/step` | Take at most one NPC decision. An ordinary offline terminal reports no advance when paused or given an argument. |
| `/wait` | Advance NPC decisions in order; submit mind updates when experience receipts and quota remain |
| `/pace [slow\|normal\|fast]` | Show or change automatic step interval; ordinary terminals remember a successful choice for this save, but still open paused |
| `/pause` | Pause both research host and world writes |
| `/resume` | Reopen writes (meaningful only when paused) |
| `/status` | Print open sequence, research record sequence, epoch, used slots and pause state |
| `/fork <directory>` | Derive a playable child session from the current common history checkpoint |
| `/quit` | Pause, close research host and mark clean stop |

For example, after resuming at South Pier as Liv,
`/whisper Noor | Wait by the bell.` sends only to Noor if Noor is still
there. A distant name or a same-room namesake is not resolved for you.
To try a different choice, fork before speaking and tell both companions
on the other branch: `/aside "Noor" "Kit" | Wait by the bell.` Use two to
sixteen distinct, exact names in straight double quotes, separated by
spaces. Names containing a double quote are not supported. If any listener
is missing, repeated or ambiguous, no one receives the message. Use
`/look find Wait by the bell.` on each return to see whom you told.
If you remember the person but not the words, try `/look with Kit`.
This shows the latest five observations in which you heard Kit speak or
spoke to Kit, including group audiences, in their original order. A
mention of Kit in a whisper to Noor does not count. For namesakes, copy
the full label from the current `/look all` display. This reads past
speech, not who is nearby now. Delivery does not imply agreement or a reply.

If two speakers have the same name, use the words you personally heard:
`/reply The ferry is late. | Meet me upstairs.` finds the exact full line
on this branch and whispers only your reply to its speaker. The same speaker
may have repeated it. If more than one speaker said it, or that speaker is
now elsewhere, nothing is sent. Quoting what you said or what someone told
a third party does not select a recipient. Use a single space–pipe–space
separator; it cannot occur inside either part.

Describe an attempt in your own words. A precise duration such as
`wait 5s` controls the clock. Otherwise, recognized phrases supply hints,
not a menu or a limit on what the player may try. The offline control
can follow an exact hint such as `go 阅览室` in the archive. It cannot
interpret an unfamiliar attempt. In an ordinary offline terminal, quote
a currently offered exit's full displayed name if it contains punctuation,
for example `go "Bell Loft, East"`. The route still has to remain available.
A proposal alone is not an observation.

The [scene account](../../src/product/view/scene.rs) uses authorized
receipts, not the transcript. A correction can withdraw a prior observation
without deleting it. Identical words heard twice remain two occurrences.
On a fork, the scene history can also show what you said and where you
arrived before the split, using your receipt and the matching statement
or accepted arrival in that checkpoint. An old arrival is not an exit
or a claim about where you are now. This history does not settle a
pending choice or make your statement true. The
display marks uncertain order within an event and does not reconstruct
missing parent actions. An inspection repeats
history as history. The [text display](../../src/product/session/presentation.rs)
does not add ambient witnesses or infer reactions, intentions or causes.
There is no narrator call. Structured replay and the timer-free
`command-stream` remain available separately.

One measured `/wait` produced one event for each of five NPCs
(`wait_round` advances actors in `fixture.npc_ids()` order).

## 4. Authorize a real model

Double-click the release entry point to start an offline session. Live mode
uses a separate session directory and loads private operator JSON through
`visit --config <file>` or the direct `play --session <dir> --config <file>`
route. Both use the same authorization checks and do not fall back to the
offline fixture.

For the guided route, the operator runs `realworld_demo visit --config
<private config file>` in a binary built with `live-model`. The player
chooses `1 新生活` (reviewed start and role) or `2 继续存档或分支` (a
compatible save or branch). It opens paused: use `/look` before `/resume`,
and `/quit` to save and leave. Pass the applicable configuration again
when returning, including a separate session-bound approval for a live
fork. For a new life, a missing or mismatched approval is rejected before
the selected save directory is created. There is no need to enter model,
approval or storage IDs in the player menu.

- `profile`, `approval` and `review_catalog` serve the existing A3/A4 gate.
  Approval should cover the selected world's material digest (`pack_digest`
  in `session.json` from a private offline setup for the same origin and
  role) and the ActorIntent and MindInterpreter roles.
- In the profile, specify the complete Chat Completions URL and model. Limits
  must include max_request_bytes, max_response_bytes, max_completion_tokens
  and max_calls. Remote endpoints use HTTPS; local loopback may use HTTP.
  The standard layout is ordered_roles; the service must return pure JSON
  decisions. By default its model label must equal requested_model.
- Save the profile object as separate JSON. Run
  `realworld_demo profile-digest --profile <file>` to calculate
  provider_profile_digest in the approval material. Retain valid A3/A4
  approval, both roles, world digest and review references. Inject credentials
  into the process environment variable named by credential_env_name.
- Keep live profiles and approval material in operator-local files. If the
  endpoint needs user messages, cache hints, or an exact alternate response
  label, see the [private profile configuration](../development/provider-qualification.md#private-profile-configuration)
  and get approval for the updated profile digest.
- Live session restart checks approval ID and profile digest. Switching service
  or model requires a new session and matching approval. Live branches require
  separate approval, with top-level bound_session_id set to the session_id
  returned by /fork. Live calls cover player, NPC, mind and bounded retry;
  quota is the smaller of profile and approval limits.
- In `play`, enter `/pace slow`, `/pace normal` (default) or `/pace fast`
  for 4, 2 or 0.5 seconds between attempts. `/pace` shows the interval.
  Speed affects only the wait before the next single NPC decision. A late
  wake never runs a backlog. `/pause` stops both writers; `/resume` starts a
  fresh interval without answering a question. Pace resets on cold start.
- `/silent` makes one explicit NPC step without a player action. Like
  `/step`, it does not waive a protected response. `/wait` still asks for
  a whole fixed round. In the ordinary offline terminal, use it without
  arguments: `/wait until morning` advances nothing. For a fixed duration,
  enter e.g. `wait 2s` without a slash. When the only result is a quiet notice, the console
  names the request you made. This is not a clock or confirmation that
  time advanced. Inspection, speed changes, pause and reopen do not
  answer; only a settled player action releases a pending opportunity.
  An unresolved interpretation may have no event. The optional cursor
  flag `pending_interpretation: true` only stops automatic progress. Old
  cursors default to false; older strict readers cannot read a new flag.
- Deliveries and messages hold the timer by default. A public aside to
  another listener can appear without requiring a reply. The
  [attention rule](../decisions/adr-0009-interactive-pacing.md)
  applies only to eligible interactive single steps, not private channels.
  A cold return conservatively protects retained unanswered speech, even
  an aside. Model mistakes about urgency remain possible.
- The default host sees complete lines only. Use `/pause` before leaving.
  On a terminal supporting focus reports, try
  `realworld_demo play --session <dir> --terminal xterm`. Enter submits,
  Backspace deletes one character and Esc abandons a draft. Editing holds
  automatic advancement. A focus-loss report pauses the writers; focus
  gain never resumes. An unfinished line is parked in memory for an
  explicit `/resume`, which restores it without submitting. `<` marks a
  clipped preview; Enter sends the whole draft. Quitting discards drafts.
  This adapter requires terminal input and output.
  Reports depend on the emulator and are processed between steps, not
  during an in-flight operation. Use `command-stream` for no timer.
- A failed interpretation no longer requests a repair by default. To allow
  the former bounded follow-up explicitly, add `--mind-repair once` to
  `play` or `command-stream`. See the [exact eligibility and study
  policies](../decisions/adr-0004-product-consequences.md#settlement-and-interruption).
  A repair is a new counted call, not free recovery or a new approval.

```powershell
target\release\realworld_demo.exe play --session local-run\live-1 --config local-run\operator-live.json
```

See [cache-specific experiments](../../research/experiments/README.md#6-cache-specific-experiments)
for comparison results.

## 5. Replay

```powershell
target\release\realworld_demo.exe replay --session local-run\session-1
```

Output JSON has `mode` = `REPLAY`, `live_posts` = `0`, and
`replayed_seq` as the reduced sequence. The literal localized `notice` is
`REPLAY；没有模型调用或真实 POST。` (no model call or real POST).
Replay only recomputes the projection from committed events; it does not
read the model or send network requests.

## 6. Scripted input caveats

Command recognition in `play` performs lexical normalization: this version
strips UTF-8 BOM and leading whitespace at the start of each line. Windows
text pipes (such as Windows PowerShell 5.1 `Set-Content -Encoding utf8`,
which writes a BOM) can therefore feed commands such as `/resume` correctly.

Before the fix, a first-line BOM caused the line to take the natural-language
path instead of being recognized as a command. In a paused world it returned
`{"error":"WRITER_NOT_ACTIVE"}`, making the session appear unable to resume.
See L-07 in [known limitations](../limitations/known-limitations.md) for root
cause, fix and regression test.

Repeated /resume retains running state. Only one play process may write to a
session directory at a time.

## 7. Engineering verification only

For the current backlog and supported behavior boundaries, see the
[debt inventory](../limitations/debt-inventory.md). The product seed advertises
specific unsupported authority and observation operations. A successful local
session does not establish full open-world semantics or product migration.
Use the build matrix for candidate-specific validation; the commands and
counts below do not establish a new research verdict.

```powershell
cargo fmt --check
cargo check --all-targets
cargo test
cargo test --features research-pilot,offline-admission
```

On baseline `df7b9e4`, `cargo test` recorded 597 passed / 0 failed / 4 ignored;
the feature combination recorded 719 passed / 0 failed / 17 ignored. See
[build and test](../development/build-and-test.md) for command details,
feature matrix and individual test groups.
