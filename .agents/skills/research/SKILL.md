---
name: research
description: Investigate a question against high-trust primary sources and capture the findings as a Markdown file in the repo. Use when the user wants a topic researched, docs or API facts gathered, or reading legwork delegated to a background agent.
---

## RealWorld execution contract

Apply [project routing](../../../docs/agents/skills.md) and [research methodology](../../../research/methodology/README.md) where applicable. Background delegation below is optional; investigate small or tightly coupled questions directly. Delegate only bounded independent work when host support and expected benefit justify it.

State the question, evidence and stopping criterion. Use primary sources and reproducible offline probes. Distinguish observation, inference, uncertainty and unrun validation. Record material findings in the existing issue/PR or canonical research location, not automatically a new file. Literature, mocks, prototypes and green CI are not real-model research verdicts. Live sends and sensitive evidence require separate authorization.

Spin up a **background agent** to do the research, so you keep working while it reads. Start it with a fresh context window.

Its job:

1. Investigate the question against **primary sources** (official docs, source code, specs, first-party APIs), not a secondary write-up of them. Follow every claim back to the source that owns it.
2. Write the findings to a single Markdown file, citing each claim's source.
3. Save it where the repo already keeps such notes; match the existing convention, and if there is none, put it somewhere sensible and say where.
