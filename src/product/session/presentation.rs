//! Deterministic text control over the same authorized account for opening,
//! inspection, automatic and manual frames. No narration call or new witness.
use super::{
    PlayerFrame, PlayerVocabulary, ProductRunMode, ProductSession, StepStop, format_status,
    render_recall,
};
use crate::product_view::scene::{Detail, Observation, Scene};
use crate::product_world::{ARCHIVE_PAPER_ID, ARCHIVE_PAPER_INSPECTION, ARCHIVE_WORLD_ID};
use crate::{OpenFact, OpenObjectKind, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const PENDING: &str = "时间停在这里，是否回应由你决定。";
const INPUT_ORIENTATION: &str =
    "上次输入的结果尚待确认。先看已确认的见闻，再描述你接下来想做什么。";
const QUIET: &str = "暂无新的可见消息。";
const RECENT_OBSERVATIONS: usize = 5;

// Keep each attribution on one line, including for multi-line testimony.
pub(super) fn inline(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => '↵',
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

fn actor(names: PlayerVocabulary, id: &str) -> String {
    if id == "player" {
        "你".into()
    } else {
        inline(names.actor_name(id).unwrap_or("有人"))
    }
}

fn conversation_participants(detail: &Detail) -> &[String] {
    match detail {
        Detail::Heard { speaker, .. } => std::slice::from_ref(speaker),
        Detail::Said { audience, .. } => audience,
        _ => &[],
    }
}

// Only people in receipt-backed speech belong in the name comparison. A
// name elsewhere in the authored roster must not change a visible label.
fn conversation_labels<'a>(
    scene: &'a Scene,
    names: PlayerVocabulary<'_>,
) -> BTreeMap<&'a str, String> {
    let mut seen = BTreeSet::new();
    let mut name_counts = BTreeMap::new();
    let mut witnessed = Vec::new();
    for detail in scene.observations.iter().flat_map(|row| &row.details) {
        for id in conversation_participants(detail).iter().map(String::as_str) {
            if id != "player" && seen.insert(id) {
                let name = actor(names, id);
                *name_counts.entry(name.clone()).or_insert(0) += 1;
                witnessed.push((id, name));
            }
        }
    }

    // Reserve actual visible names and unique public occupation labels
    // before generating any suffix. Compare complete rendered strings:
    // an authored occupation such as "Engineer 1" is not a generated index.
    let mut used: BTreeSet<_> = name_counts.keys().cloned().collect();
    let mut preferred_counts = BTreeMap::new();
    let mut namesakes = Vec::new();
    for (id, name) in witnessed {
        if name_counts[&name] < 2 {
            continue;
        }
        let occupation = names.public_actor_role(id).map(inline).unwrap_or_default();
        let occupation = occupation.trim().to_owned();
        let preferred = if occupation.is_empty() {
            None
        } else {
            let label = format!("{name}（{occupation}）");
            *preferred_counts.entry(label.clone()).or_insert(0) += 1;
            Some(label)
        };
        namesakes.push((id, name, occupation, preferred));
    }

    let mut labels = BTreeMap::new();
    let mut needs_number = Vec::new();
    for (id, name, occupation, preferred) in namesakes {
        if let Some(label) = preferred
            && preferred_counts[&label] == 1
            && used.insert(label.clone())
        {
            labels.insert(id, label);
        } else {
            needs_number.push((id, name, occupation));
        }
    }
    // This queue is in first-witnessed order, not catalog or logical-ID order.
    for (id, name, occupation) in needs_number {
        let label = (1..)
            .map(|number| {
                if occupation.is_empty() {
                    format!("{name}（第 {number} 位）")
                } else {
                    format!("{name}（{occupation} {number}）")
                }
            })
            .find(|label| used.insert(label.clone()))
            .expect("a finite set of visible labels cannot exhaust numbering");
        labels.insert(id, label);
    }
    labels
}

fn describe_fact(
    names: PlayerVocabulary,
    fact: &OpenFact,
    history: Option<(&Scene, u64)>,
) -> String {
    // Use only the label already witnessed by the time of this
    // observation, never an arbitrary name from the current projection.
    let witnessed_name = |id: &str| history.and_then(|(scene, seq)| scene.historical_name(id, seq));
    let subject = &fact.subject_ref;
    let object = &fact.object.value;
    let label = |id: &str| {
        if id == "player" {
            return "你".to_string();
        }
        if let Some(name) = names
            .actor_name(id)
            .or_else(|| names.location_name(id))
            .or_else(|| names.item_name(id))
            .or_else(|| witnessed_name(id))
        {
            return inline(name);
        }
        if id.starts_with("entity-") {
            return "未具名的事物".to_string();
        }
        inline(id)
    };
    match fact.predicate.as_str() {
        "position" | "position_changed" if subject == "player" => {
            format!(
                "你到了 {}。",
                inline(
                    names
                        .location_name(object)
                        .or_else(
                            || history.and_then(|(scene, seq)| scene.historical_place(object, seq))
                        )
                        .unwrap_or("尚未辨明的地方")
                )
            )
        }
        "ownership_transferred" => {
            format!("{} 转归{}持有。", label(subject), actor(names, object))
        }
        predicate => {
            let value = if fact.object.kind == OpenObjectKind::Ref {
                label(object)
            } else {
                inline(object)
            };
            format!(
                "{}的{}：{}",
                label(subject),
                inline(&predicate.replace('_', " ")),
                value
            )
        }
    }
}

fn describe(
    scene: &Scene,
    names: PlayerVocabulary,
    labels: &BTreeMap<&str, String>,
    row: &Observation,
    readable_archive_paper: bool,
    with: Option<&str>,
) -> String {
    let speech_actor = |id: &str| labels.get(id).cloned().unwrap_or_else(|| actor(names, id));
    let mut lines = Vec::new();
    for item in &row.details {
        // One receipt can hold several statements. A matching participant
        // does not make the rest of this event part of the exchange.
        if let Some(label) = with
            && !conversation_participants(item)
                .iter()
                .any(|id| id != "player" && speech_actor(id) == label)
        {
            continue;
        }
        if row.order_unknown && lines.is_empty() {
            lines.push("这几项的先后次序无法确认。".into());
        }
        let line = match item {
            Detail::Heard {
                speaker,
                channel,
                text,
            } => {
                let how = match channel.as_str() {
                    "whisper" => "低声对你说",
                    "speech" => "说",
                    _ => "传来消息",
                };
                format!("{}{how}：「{}」", speech_actor(speaker), inline(text))
            }
            Detail::Said {
                audience,
                channel,
                text,
            } => {
                let to = audience
                    .iter()
                    .map(|id| speech_actor(id))
                    .collect::<Vec<_>>()
                    .join("、");
                let how = if channel == "whisper" {
                    "低声说"
                } else {
                    "说"
                };
                format!("你对{to}{how}：「{}」", inline(text))
            }
            Detail::Delivery { item, held, .. } => {
                let now = if *held {
                    ""
                } else {
                    "（现在已不在你手中）"
                };
                let name = names
                    .item_name(item)
                    .map(|s| format!("（{}）", inline(s)))
                    .unwrap_or_default();
                format!("你收到 {}{name}。{now}", inline(item))
            }
            Detail::Wait(ms) => format!("过去了 {ms} 毫秒。"),
            Detail::Entity { label, description } => {
                format!("{}：{}", inline(label), inline(description))
            }
            Detail::Assertion(fact) => {
                if readable_archive_paper
                    && fact.subject_ref == ARCHIVE_PAPER_ID
                    && fact.predicate == "interaction_applied"
                    && fact.object.kind == OpenObjectKind::Text
                    && fact.object.value == ARCHIVE_PAPER_INSPECTION
                    && fact
                        .qualifiers
                        .get("actor_id")
                        .is_some_and(|id| id == "player")
                    && let Some(name) = names.item_name(ARCHIVE_PAPER_ID)
                {
                    // This exact action receipt confirms inspection, not contents.
                    format!("你检查了{}。", inline(name))
                } else {
                    describe_fact(names, fact, Some((scene, row.seq)))
                }
            }
            Detail::Retraction { previous, .. } => match previous {
                Some(fact) => format!("先前的记录已撤回：「{}」", describe_fact(names, fact, None)),
                None => "先前的一项记录已撤回，原内容未能确认。".into(),
            },
        };
        lines.push(line);
    }
    lines.join("\n")
}

fn position(scene: &Scene) -> String {
    let mut line = format!(
        "你在 {}。",
        inline(scene.location.as_deref().unwrap_or("尚未辨明的地方"))
    );
    if let Some(description) = scene
        .description
        .as_ref()
        .or(scene.witnessed_description.as_ref())
    {
        line.push_str(&inline(description));
    }
    if let Some(hint) = route_hint(scene) {
        line.push('\n');
        line.push_str(&hint);
    }
    line
}

fn route_hint(scene: &Scene) -> Option<String> {
    if scene.routes.is_empty() {
        return None;
    }
    Some(format!(
        "从这里可通往 {}。",
        inline(&scene.routes.join("、"))
    ))
}

enum HistoryDisplay<'a> {
    Recent,
    All,
    Find(&'a str),
    Page(&'a str),
    With(&'a str),
}

impl<'a> HistoryDisplay<'a> {
    fn for_look(input: &'a str, ordinary_offline: bool) -> Self {
        let args = input.strip_prefix("/look").unwrap_or_default().trim();
        let (mode, query) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        match mode {
            "all" if query.is_empty() => Self::All,
            "find" => Self::Find(query.trim()),
            "page" if ordinary_offline => Self::Page(query.trim()),
            "with" if ordinary_offline => Self::With(query.trim()),
            _ => Self::Recent,
        }
    }
}

fn context(
    scene: &Scene,
    names: PlayerVocabulary,
    history: HistoryDisplay<'_>,
    readable_archive_paper: bool,
) -> String {
    let mut lines = vec![position(scene)];
    if !scene.held.is_empty() {
        let items = scene
            .held
            .iter()
            .map(|(id, _)| inline(names.item_name(id).unwrap_or(id)))
            .collect::<Vec<_>>();
        lines.push(format!("你手里有{}。", items.join("、")));
    }
    if !scene.remembered_places.is_empty() {
        lines.push(format!(
            "你记得这些地名（不代表有路可达）：{}。",
            inline(&scene.remembered_places.join("、"))
        ));
    }
    let skip = match history {
        HistoryDisplay::Recent => scene.observations.len().saturating_sub(RECENT_OBSERVATIONS),
        _ => 0,
    };
    // Format with the same full set of witnessed names as /look all.
    // Only the resulting player-visible text may participate in a match.
    let labels = conversation_labels(scene, names);
    if let HistoryDisplay::Page(query) = history {
        let count = scene.observations.len();
        let pages = count.div_ceil(RECENT_OBSERVATIONS).max(1);
        let page = if query.is_empty() {
            Some(pages)
        } else if query.bytes().all(|b| b.is_ascii_digit()) {
            query.parse::<usize>().ok()
        } else {
            None
        };
        match page.filter(|page| (1..=pages).contains(page)) {
            None => lines.push(format!(
                "用法：/look page 页码（1 至 {pages}）；省略页码查看最新一页。"
            )),
            Some(_) if count == 0 => lines.push("目前还没有可回顾的见闻。".into()),
            Some(page) => {
                lines.push(format!(
                    "过往见闻，第 {page}/{pages} 页（按发生顺序，不代表现状）："
                ));
                let start = (page - 1) * RECENT_OBSERVATIONS;
                lines.extend(
                    scene.observations[start..]
                        .iter()
                        .take(RECENT_OBSERVATIONS)
                        .map(|row| {
                            describe(scene, names, &labels, row, readable_archive_paper, None)
                        }),
                );
                if page > 1 {
                    lines.push(format!("更早：/look page {}", page - 1));
                }
                if page < pages {
                    lines.push(format!("更晚：/look page {}", page + 1));
                }
            }
        }
        return lines.join("\n");
    }
    if let HistoryDisplay::With(label) = history {
        if label.is_empty() {
            lines.push("用法：/look with 对话中显示的完整称呼".into());
        } else {
            let recent: Vec<_> = scene
                .observations
                .iter()
                .rev()
                .map(|row| {
                    describe(
                        scene,
                        names,
                        &labels,
                        row,
                        readable_archive_paper,
                        Some(label),
                    )
                })
                .filter(|row| !row.is_empty())
                .take(RECENT_OBSERVATIONS)
                .collect();
            if recent.is_empty() {
                lines.push("没有匹配的对话。".into());
            } else {
                lines.push(format!("你听到此人说过、或你对其说过的话（最近至多 {RECENT_OBSERVATIONS} 次，含多人对话）："));
                lines.extend(recent.into_iter().rev());
            }
        }
        return lines.join("\n");
    }
    let rows = scene.observations[skip..]
        .iter()
        .map(|row| describe(scene, names, &labels, row, readable_archive_paper, None));
    if let HistoryDisplay::Find(query) = history {
        if query.is_empty() {
            lines.push("用法：/look find 关键词".into());
        } else {
            let mut matches = rows.filter(|row| row.contains(query)).peekable();
            if matches.peek().is_some() {
                lines.push("匹配的过往见闻（不代表现状）：".into());
                lines.extend(matches);
            } else {
                lines.push("没有匹配的见闻。".into());
            }
        }
    } else if !scene.observations.is_empty() {
        lines.push(
            if skip > 0 {
                "最近的经历（/look all 可查看更早的见闻）："
            } else {
                "此前的见闻："
            }
            .into(),
        );
        lines.extend(rows);
    }
    lines.join("\n")
}

impl ProductSession {
    pub(super) fn ordinary_offline_terminal(&self) -> bool {
        self.interactive_terminal && self.ordinary_offline_console()
    }

    fn ordinary_offline_console(&self) -> bool {
        matches!(self.mode, ProductRunMode::OfflineFixture)
            && !self.command_stream
            && !self.player_silent_control
            && self.meta.matched_study.is_none()
    }

    pub(super) fn ordinary_archive_paper(&self) -> bool {
        self.ordinary_offline_terminal() && self.fixture.world_id() == ARCHIVE_WORLD_ID
    }

    pub(super) fn scene(&self) -> Result<Scene> {
        self.scene_with_fork_discoveries(false)
    }

    fn scene_with_fork_discoveries(&self, include_fork_discoveries: bool) -> Result<Scene> {
        let mut scene = Scene::read(
            &self.runtime,
            &self.fixture,
            self.aside_receipts.as_ref(),
            include_fork_discoveries,
        )?;
        scene.pending |= self.cursor.pending_interpretation;
        Ok(scene)
    }

    pub(super) fn opening(&self, banner: &Value) -> Result<(String, bool)> {
        self.opening_text(banner, true)
    }

    pub(super) fn return_opening(&self, banner: &Value) -> Result<(String, bool)> {
        self.opening_text(banner, false)
    }

    fn pending_input_orientation(&self) -> Option<&'static str> {
        // The cursor records a hold, not the previous question or answer.
        // Do not reconstruct either from a transcript or an interpreter.
        (self.cursor.pending_interpretation && self.ordinary_offline_console())
            .then_some(INPUT_ORIENTATION)
    }

    fn opening_text(&self, banner: &Value, show_inherited_cue: bool) -> Result<(String, bool)> {
        let scene = self.scene()?;
        let mut lines = vec![match &self.mode {
            ProductRunMode::OfflineFixture => "离线模拟，不会联系外部模型。".into(),
            ProductRunMode::Live(_) => {
                format!("已配置的提供方：{}", inline(self.mode.model_label()))
            }
        }];
        if let Some(entry) = banner["entry"].as_str() {
            lines.push(inline(entry));
        }
        if show_inherited_cue && banner["entry"].is_string() {
            let recall = self.fixture.recall()?;
            if let Some(memory) = recall["history"]
                .as_array()
                .and_then(|rows| rows.iter().find(|r| r["kind"] == "relationship"))
                .and_then(|r| r["text"].as_str())
            {
                lines.push(format!("旧日关系（当时的记忆）：「{}」", inline(memory)));
            }
        }
        lines.push(context(
            &scene,
            self.fixture.player_vocabulary(),
            HistoryDisplay::Recent,
            self.ordinary_archive_paper(),
        ));
        if let Some(cue) = super::pacing::cold_return_speech_cue(self, &scene, RECENT_OBSERVATIONS)
        {
            lines.push(cue);
        }
        if self.cursor.paused {
            lines.push("已暂停。输入 /resume 恢复。".into());
        }
        if scene.pending {
            lines.push(PENDING.into());
            lines.extend(self.pending_input_orientation().map(str::to_owned));
        }
        lines.push("直接描述你的行动或话语。输入 /help 查看控制命令。".into());
        Ok((lines.join("\n"), scene.pending))
    }

    pub(super) fn scene_evidence(&self) -> Result<Value> {
        let scene = self.scene()?;
        let evidence = scene
            .observations
            .iter()
            .map(|o| {
                let facts =
                    o.details
                        .iter()
                        .filter_map(|detail| match detail {
                            Detail::Assertion(fact) => Some(&fact.fact_id),
                            Detail::Retraction { fact_id, .. }
                            | Detail::Delivery { fact_id, .. } => Some(fact_id),
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                json!({"event":o.receipt.event_id,"receipt":o.receipt.receipt_id,"facts":facts})
            })
            .collect::<Vec<_>>();
        Ok(
            json!({"evidence":evidence,"held":scene.held,"position":scene.location_receipt.map(|r|r.receipt_id)}),
        )
    }

    fn inspection_text(
        &self,
        scene: &Scene,
        history: HistoryDisplay<'_>,
        readable_archive_paper: bool,
    ) -> String {
        let mut text = context(
            scene,
            self.fixture.player_vocabulary(),
            history,
            readable_archive_paper,
        );
        if scene.pending {
            text.push_str(&format!("\n{PENDING}"));
        }
        text
    }

    pub(super) fn scene_frame(&self, stop: StepStop) -> Result<PlayerFrame> {
        let scene = self.scene()?;
        Ok(PlayerFrame {
            stop,
            text: self.inspection_text(&scene, HistoryDisplay::All, false),
            receipts: scene
                .observations
                .iter()
                .map(|o| o.receipt.receipt_id.clone())
                .collect(),
        })
    }

    pub(super) fn new_observations(&self, after: u64) -> Result<PlayerFrame> {
        let scene = self.scene()?;
        let names = self.fixture.player_vocabulary();
        let mut receipts = Vec::new();
        let mut lines = Vec::new();
        let labels = conversation_labels(&scene, names);
        for row in scene.observations.iter().filter(|row| row.seq > after) {
            lines.push(describe(&scene, names, &labels, row, false, None));
            receipts.push(row.receipt.receipt_id.clone());
        }
        let stop = if lines.is_empty() {
            lines.push(QUIET.into());
            if scene.pending {
                lines.push(PENDING.into());
            }
            StepStop::QuietBound
        } else {
            if scene.pending {
                lines.push(PENDING.into());
            }
            StepStop::Visible
        };
        Ok(PlayerFrame {
            stop,
            text: lines.join("\n"),
            receipts,
        })
    }

    pub(super) fn player_result(&self, output: &Value) -> Result<PlayerFrame> {
        let mut receipts = Vec::new();
        let mut lines = Vec::new();
        if output["player_action"] == "MODEL_PROPOSED" && output["mode"] == "OFFLINE_FIXTURE" {
            lines.push("离线模拟：".into());
        }
        if let Some(id) = output["event_id"].as_str() {
            let scene = self.scene()?;
            let names = self.fixture.player_vocabulary();
            let labels = conversation_labels(&scene, names);
            let arrived = scene
                .location_receipt
                .as_ref()
                .is_some_and(|r| r.event_id == id);
            let observations = scene
                .observations
                .iter()
                .filter(|o| o.receipt.event_id == id);
            for row in observations.clone() {
                receipts.push(row.receipt.receipt_id.clone());
                lines.push(describe(
                    &scene,
                    names,
                    &labels,
                    row,
                    self.ordinary_archive_paper(),
                    None,
                ));
                if arrived && let Some(desc) = &scene.description {
                    lines.push(inline(desc));
                }
            }
            if arrived && !receipts.is_empty() {
                // Use the same witnessed description that /look already
                // shows. A first arrival may have displayed it as discovery.
                if scene.description.is_none()
                    && let Some(desc) = &scene.witnessed_description
                    && !observations.flat_map(|row| &row.details).any(|detail| {
                        matches!(detail, Detail::Entity { label, description }
                            if scene.location.as_ref() == Some(label) && description == desc)
                    })
                {
                    lines.push(inline(desc));
                }
                if let Some(hint) = route_hint(&scene) {
                    lines.push(hint);
                }
            }
            if output["execution"]["status"] == "partial_replanned" {
                lines.push("只有部分行动完成。".into());
            }
        }
        if receipts.is_empty() {
            lines.push(unsettled(output));
            if self.cursor.pending_interpretation {
                lines.push(PENDING.into());
            }
        }
        Ok(PlayerFrame {
            stop: StepStop::Submitted,
            text: lines.join("\n"),
            receipts,
        })
    }

    fn ordinary_action_text(&self, out: &Value) -> Result<String> {
        let frame = self.player_result(out)?;
        if !frame.receipts.is_empty()
            || self.command_stream
            || self.player_silent_control
            || self.meta.matched_study.is_some()
            || !matches!(self.mode, ProductRunMode::OfflineFixture)
            || !is_rejected_exact_offline_route(out)
        {
            return Ok(frame.text);
        }
        // Use exactly the immediate route labels already offered by /look.
        // Neither the rejected target nor any possible further route is a receipt.
        let hint = route_hint(&self.scene()?).unwrap_or_else(|| "可用 /look 再看看周围。".into());
        let mut text = format!("这次没有走通。\n{hint}");
        if self.cursor.pending_interpretation {
            text.push('\n');
            text.push_str(PENDING);
        }
        Ok(text)
    }

    pub(super) fn ordinary_line(&self, input: &str, out: &Value) -> Result<String> {
        let command = input.split_whitespace().next().unwrap_or_default();
        let text = match command {
            "" => String::new(),
            "/step" if self.ordinary_offline_terminal() && out["stop"] == "Paused" => {
                "会话已暂停；本次没有推进。输入 /resume 恢复后，再试一次。".into()
            }
            "/step" | "/silent" => out["text"].as_str().unwrap_or(QUIET).to_owned(),
            "/wait" => {
                let mut frame =
                    self.new_observations(out["before_seq"].as_u64().unwrap_or(u64::MAX))?;
                frame.report_incomplete(out);
                frame.text
            }
            "/look" => {
                let history = HistoryDisplay::for_look(input, self.ordinary_offline_console());
                // Recovered discoveries belong in explicit historical inspection,
                // not in the current opening, receipt cursor, or recent cues.
                let scene = self.scene_with_fork_discoveries(matches!(
                    history,
                    HistoryDisplay::All | HistoryDisplay::Find(_) | HistoryDisplay::Page(_)
                ))?;
                let mut text = self.inspection_text(&scene, history, self.ordinary_archive_paper());
                if let Some(orientation) = self.pending_input_orientation() {
                    text.push('\n');
                    text.push_str(orientation);
                }
                text
            }
            "/recall" => render_recall(out),
            "/status" => format_status(out),
            "/evidence" => format!("观察依据：{out}"),
            "/pause" => "已暂停（paused）。".into(),
            "/resume" => {
                if self.scene()?.pending {
                    format!("已恢复（running）。{PENDING}")
                } else {
                    "已恢复（running）。".into()
                }
            }
            "/quit" => "已保存并退出。".into(),
            "/fork" if self.ordinary_offline_terminal()
                && out["status"] == "forked"
                && out["requires_new_live_approval"] == false =>
            {
                "已从这里另存一条分支。你仍在原存档。要打开分支，请先 /quit，再运行 realworld_demo visit 选 2，输入分支目录。".into()
            }
            "/fork" => "已从这里另存一条分支。".into(),
            "/help" => format!(
                "用自己的话描述行动。/say 只说话；/look 查看眼前和最近见闻；/look all 查看完整见闻；/look find 关键词 查找见闻原文；{}/recall 回想过往；/step 推进一步；/wait 推进一轮；运行时 /fork 新目录 另存分支，当前仍在原存档；/quit 退出。{} 诊断：/status /evidence。",
                if self.ordinary_offline_console() { "/look page [页码] 分页回顾见闻；/look with 完整称呼 回看最近对话；" } else { "" },
                super::pacing::HELP
            ),
            _ => self.ordinary_action_text(out)?,
        };
        // Acknowledge the explicit request, never a duration or a scheduled outcome.
        // Background frames and machine output do not use this renderer.
        if text == QUIET && self.meta.matched_study.is_none() && !self.player_silent_control {
            let request = match command {
                "/silent" => "你选择了沉默。",
                "/step" => "已收到单步请求。",
                "/wait" => "已收到等待一轮的请求。",
                _ => return Ok(text),
            };
            return Ok(format!("{request}{text}"));
        }
        Ok(text)
    }
}

fn is_rejected_exact_offline_route(out: &Value) -> bool {
    let intent = &out["intent"];
    let decision = &out["decision"];
    let record = &out["execution"];
    let execution = &record["execution"];
    let one_step = |value: &Value| value.as_array().is_some_and(|steps| steps.len() == 1);
    let hinted = &intent["exact_hint"]["steps"];
    let submitted = &record["intent"]["steps"];
    let results = &execution["step_results"];
    let action = &hinted[0]["action"];
    let Some(event) = out["event_id"].as_str() else {
        return false;
    };
    let Some(step) = submitted[0]["step_id"].as_str() else {
        return false;
    };
    out["mode"] == "OFFLINE_FIXTURE"
        && out["player_action"] == "MODEL_PROPOSED"
        && out["real_model_call"] == false
        && intent["conditions"] == json!([])
        && one_step(&intent["steps"])
        && intent["steps"][0]["action"] == *action
        && one_step(hinted)
        && hinted[0]["depends_on"] == json!([])
        && action["kind"] == "MOVE"
        && decision["kind"] == "act"
        && decision["action"] == *action
        && record["actor_id"] == "player"
        && record["event_id"] == event
        && one_step(submitted)
        && submitted[0]["action"] == *action
        && execution["status"] == "rejected"
        && one_step(results)
        && results[0]["event_id"] == event
        && results[0]["step_id"] == step
        && results[0]["status"] == "rejected"
        && results[0]["reason_code"] == "INVALID_ROUTE"
}

// Interpretations that never became events are not scenes. Attribute the
// question or ruling, and never read a proposed effect back as an action.
fn unsettled(out: &Value) -> String {
    let decision = &out["decision"];
    let authority = &out["authority"]["authority_status"];
    if out.get("model_failure").is_some() {
        return "这次未能完成判断，不能确认结果。".into();
    }
    let prompt = if out["player_action"] == "CLARIFY" {
        out["prompt"].as_str()
    } else if decision["kind"] == "clarify" {
        decision["text"].as_str()
    } else if authority == "clarify" {
        decision["proposal"]["safe_question"].as_str()
    } else {
        None
    };
    if let Some(text) = prompt {
        return format!("需要澄清：「{}」", inline(text));
    }
    if authority == "rejected"
        && decision["proposal"]["disposition"] == "reject"
        && let Some(reason) = decision["proposal"]["reasoning_summary"].as_str()
    {
        return format!("没有发生。判断给出的理由：「{}」", inline(reason));
    }
    if authority == "rejected" || out["execution"]["status"] == "rejected" {
        return "这次行动没有通过核验。".into();
    }
    if authority == "rejudge" {
        return "结果仍有疑问，未自动重试。".into();
    }
    if decision["kind"] == "idle" && out["mode"] == "OFFLINE_FIXTURE" {
        return "离线模拟无法判断这次尝试，世界没有因此改变。".into();
    }
    "没有可确认的新变化。".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Action;
    use crate::product_demo::{
        ProductWorldFixture, ResponseWindow, init_fixture, replay_session,
        role_tests::{act_as, life},
    };
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn cold_player_can_page_witnessed_history_without_changing_the_world() {
        let (root, mut s) = life("liv");
        for n in 1..=12 {
            let spoken = format!("Chart log entry {n:02}.");
            assert!(s.handle_line(&format!("/say {spoken}")).contains(&spoken));
        }
        s.quit().unwrap();
        drop(s);

        let mut cold = ProductSession::open(&root, None).unwrap();
        let before = cold.status().unwrap();
        let head = cold.runtime.projection().unwrap();
        let all = cold.handle_line("/look all");
        let observed: Vec<_> = all
            .split_once("此前的见闻：\n")
            .unwrap()
            .1
            .lines()
            .collect();
        let pages = observed.len().div_ceil(RECENT_OBSERVATIONS);
        assert!(pages >= 3, "{all}");
        let read = |s: &mut ProductSession, query: &str| {
            let (text, error, window) = s.handle_console_line(query);
            assert!(
                error.is_none() && matches!(window, ResponseWindow::Unchanged),
                "{text}"
            );
            text
        };
        for (i, expected) in observed.chunks(RECENT_OBSERVATIONS).enumerate() {
            let page = i + 1;
            let text = read(&mut cold, &format!("/look page {page}"));
            let heading = format!("过往见闻，第 {page}/{pages} 页（按发生顺序，不代表现状）：\n");
            let history = text
                .split_once(&heading)
                .unwrap_or_else(|| panic!("{text}"))
                .1;
            let rows: Vec<_> = history
                .lines()
                .take_while(|row| !row.starts_with("更早：") && !row.starts_with("更晚："))
                .collect();
            assert_eq!(rows, expected);
            assert_eq!(text.contains("更早："), i > 0);
            assert_eq!(text.contains("更晚："), page < pages);
            if page == pages {
                assert_eq!(read(&mut cold, "/look page"), text);
            }
        }
        for bad in ["0", "99999", "-1", "1 2", "x", "18446744073709551616"] {
            let response = read(&mut cold, &format!("/look page {bad}"));
            assert!(response.contains("用法：/look page"), "{response}");
            assert!(!response.contains("Chart log entry"), "{response}");
        }
        assert_eq!(cold.status().unwrap(), before);
        assert_eq!(cold.runtime.replay_offline().unwrap(), head);
        assert!(matches!(
            HistoryDisplay::for_look("/look page 1", false),
            HistoryDisplay::Recent
        ));
        let first = read(&mut cold, "/look page 1");
        cold.handle_line("/resume");
        cold.handle_line("/say One last entry.");
        assert!(read(&mut cold, "/look page").contains("One last entry."));
        let first_rows = |text: &str| -> Vec<String> {
            text.lines()
                .filter(|row| row.contains("Chart log entry"))
                .map(str::to_owned)
                .collect()
        };
        assert_eq!(
            first_rows(&read(&mut cold, "/look page 1")),
            first_rows(&first)
        );
        cold.quit().unwrap();
        drop(cold);
        assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn direct_and_guided_terminal_returns_cue_the_same_displaced_speech() {
        let (root, mut session) = life("liv");
        session.interactive_terminal = true;
        let words = "I will bring the spare chart after the bell.";
        let cue = format!("等待前你说过：「{words}」。");
        let openings = |s: &ProductSession| {
            let banner = s.banner();
            [
                s.opening(&banner).unwrap().0,
                s.return_opening(&banner).unwrap().0,
            ]
        };
        for text in openings(&session) {
            assert!(!text.contains(words), "{text}");
        }
        session.dispatch(&format!("/say {words}")).unwrap();
        for _ in 0..4 {
            session.dispatch("wait 1s").unwrap();
        }
        for text in openings(&session) {
            assert_eq!(text.matches(words).count(), 1, "{text}");
            assert!(!text.contains(&cue), "{text}");
        }
        session.dispatch("wait 1s").unwrap();
        session.quit().unwrap();
        drop(session);

        let mut cold = ProductSession::open(&root, None).unwrap();
        let head = cold.runtime.projection().unwrap();
        for text in openings(&cold) {
            assert!(!text.contains(words), "{text}");
        }
        cold.interactive_terminal = true;
        let [direct, guided] = openings(&cold);
        for text in [&direct, &guided] {
            assert_eq!(text.matches(&cue).count(), 1, "{text}");
            assert_eq!(text.matches(words).count(), 1, "{text}");
            assert!(text.contains("已暂停。输入 /resume 恢复。"), "{text}");
        }
        assert!(direct.contains("旧日关系（当时的记忆）"));
        assert!(!guided.contains("旧日关系（当时的记忆）"));
        assert_eq!(cold.runtime.replay_offline().unwrap(), head);
        drop(cold);
        assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_paper_visible_name_and_committed_inspection_survive_reopen() {
        let (root, mut session) = super::super::tests::test_session("held-paper");
        assert!(!session.ordinary_archive_paper());
        session.interactive_terminal = true;
        let raw = "随身纸条的interaction applied：inspect_note";
        let friendly = "你检查了随身纸条。";
        assert!(session.handle_line("/look").contains("你手里有随身纸条。"));
        let effect = session.handle_line("查看随身纸条");
        assert!(
            effect.contains(friendly) && !effect.contains(raw),
            "{effect}"
        );
        assert!(session.handle_line("/look all").contains(friendly));

        let frame = session.scene_frame(StepStop::Visible).unwrap();
        assert!(frame.text.contains(raw) && !frame.text.contains(friendly));
        session.quit().unwrap();
        drop(session);

        let mut cold = ProductSession::open(&root, None).unwrap();
        assert!(!cold.ordinary_archive_paper());
        assert!(cold.handle_line("/look all").contains(raw));
        cold.interactive_terminal = true;
        let (opening, _) = cold.return_opening(&cold.banner()).unwrap();
        assert!(opening.contains(friendly) && !opening.contains(raw));
        assert!(cold.handle_line("/look all").contains(friendly));
        cold.resume().unwrap();
        cold.command_stream = true;
        let seq = cold.runtime.projection().unwrap().seq;
        let machine = cold.dispatch("查看随身纸条").unwrap();
        assert!(machine["event_id"].is_null(), "{machine}");
        assert_eq!(cold.runtime.projection().unwrap().seq, seq);
        let legacy = cold.dispatch("查看纸条").unwrap();
        assert!(legacy["event_id"].is_string(), "{legacy}");
        assert_eq!(
            legacy["decision"]["action"]["affordance_id"],
            "inspect_note"
        );

        cold.command_stream = false;
        let handoff = cold.dispatch("把纸条交给林岑").unwrap();
        assert!(handoff["event_id"].is_string(), "{handoff}");
        assert!(!cold.handle_line("/look").contains("你手里有随身纸条。"));
        let before = cold.runtime.projection().unwrap().seq;
        let attempt = cold.dispatch("查看随身纸条").unwrap();
        assert!(attempt["event_id"].is_null(), "{attempt}");
        assert_eq!(cold.runtime.projection().unwrap().seq, before);
        cold.quit().unwrap();
        drop(cold);
        let replay = super::super::replay_session(&root).unwrap();
        assert_eq!(replay["replayed_seq"], before);
        assert_eq!(replay["live_posts"], 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn route_recovery_requires_the_single_exact_offline_move_and_its_ruling() {
        let movement = json!({"kind": "MOVE", "destination_id": "bell-loft"});
        let ruling = json!({
            "mode": "OFFLINE_FIXTURE",
            "player_action": "MODEL_PROPOSED",
            "real_model_call": false,
            "event_id": "event",
            "intent": {
                "conditions": [],
                "steps": [{"action": movement}],
                "exact_hint": {"steps": [{"action": movement, "depends_on": []}]},
            },
            "decision": {"kind": "act", "action": movement},
            "execution": {
                "actor_id": "player",
                "event_id": "event",
                "intent": {"steps": [{"step_id": "step", "action": movement}]},
                "execution": {
                    "status": "rejected",
                    "step_results": [{
                        "status": "rejected", "reason_code": "INVALID_ROUTE",
                        "event_id": "event", "step_id": "step",
                    }],
                },
            },
        });
        assert!(is_rejected_exact_offline_route(&ruling));
        for (path, value) in [
            ("/mode", json!("LIVE")),
            ("/real_model_call", json!(true)),
            ("/intent/conditions", json!(["if the door opens"])),
            ("/intent/exact_hint/steps", json!([])),
            ("/decision/action/destination_id", json!("other")),
            ("/execution/actor_id", json!("another")),
            ("/execution/event_id", json!("another-event")),
            ("/execution/execution/status", json!("partial_replanned")),
            (
                "/execution/execution/step_results/0/step_id",
                json!("another-step"),
            ),
            (
                "/execution/execution/step_results/0/status",
                json!("accepted"),
            ),
            (
                "/execution/execution/step_results/0/reason_code",
                json!("INVALID_MOVE_TARGET"),
            ),
        ] {
            let mut other = ruling.clone();
            *other.pointer_mut(path).unwrap() = value;
            assert!(!is_rejected_exact_offline_route(&other), "{path}");
        }
    }

    #[test]
    fn fork_success_orients_the_offline_terminal_without_naming_the_save() {
        let (root, mut session) = life("liv");
        let child = root.join("private crossing");
        let command = format!("/fork {}", child.display());
        let before = session.runtime.projection().unwrap();
        session.interactive_terminal = true;
        let (shown, error, window) = session.handle_console_line(&command);
        assert!(error.is_none() && matches!(window, ResponseWindow::Unchanged));
        assert!(
            shown.contains("你仍在原存档") && shown.contains("visit 选 2"),
            "{shown}"
        );
        assert!(!shown.contains("private crossing"));
        assert_eq!(session.runtime.projection().unwrap(), before);

        let (failed, error, _) = session.handle_console_line(&command);
        assert!(error.is_some() && !failed.contains("visit 选 2"));
        let legacy = "已从这里另存一条分支。";
        let fork = json!({"status": "forked", "requires_new_live_approval": false});
        let bound = json!({"status": "forked", "requires_new_live_approval": true});
        assert_eq!(session.ordinary_line(&command, &bound).unwrap(), legacy);
        session.player_silent_control = true;
        assert_eq!(session.ordinary_line(&command, &fork).unwrap(), legacy);
        session.player_silent_control = false;
        session.command_stream = true;
        assert_eq!(session.ordinary_line(&command, &fork).unwrap(), legacy);
        session.command_stream = false;
        session.interactive_terminal = false;
        assert_eq!(session.ordinary_line(&command, &fork).unwrap(), legacy);
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn find_matches_only_rendered_witnesses_on_a_paused_cold_fork() {
        let (root, mut parent) = life("liv");
        let whisper = |session: &mut ProductSession, to: &str, words: &str| {
            act_as(
                session,
                "kit",
                Action::Communicate {
                    recipient_ids: vec![to.into()],
                    channel: "whisper".into(),
                    speech_text: words.into(),
                },
            );
        };
        whisper(&mut parent, "noor", "The bell  tolls in private.");
        whisper(&mut parent, "player", "The bell  tolls twice.");
        for _ in 0..2 {
            parent.player_speech("The bell  tolls once.").unwrap();
        }
        for i in 1..=5 {
            parent.player_speech(&format!("Later {i}.")).unwrap();
        }
        let branch = root.join("crossing");
        parent.fork(branch.to_str().unwrap()).unwrap();
        parent
            .player_speech("The bell  tolls on the parent only.")
            .unwrap();
        drop(parent);
        let mut child = ProductSession::open(&branch, None).unwrap();
        whisper(&mut child, "player", "Coming?");
        child.pause().unwrap();
        drop(child);

        let mut cold = ProductSession::open(&branch, None).unwrap();
        let head = cold.runtime.projection().unwrap();
        let before = cold.status().unwrap();
        let full = cold.handle_line("/look all");
        let recent = cold.handle_line("/look");
        let phrase = "bell  tolls";
        assert!(!recent.contains(phrase), "{recent}");
        let expected: Vec<_> = full.lines().filter(|l| l.contains(phrase)).collect();
        assert_eq!(expected.len(), 3, "{full}");
        assert!(expected[0].contains("Kit低声对你说"));
        assert_eq!(expected[1], expected[2]);
        let (found, error, window) = cold.handle_console_line("/look  find   bell  tolls");
        assert!(error.is_none() && matches!(window, ResponseWindow::Unchanged));
        assert!(
            found.contains("是否回应") && !found.contains("Later"),
            "{found}"
        );
        assert_eq!(
            found
                .lines()
                .filter(|l| l.contains(phrase))
                .collect::<Vec<_>>(),
            expected
        );
        assert!(!found.contains("open-event-") && !found.contains("receipt"));
        let miss = cold.handle_line("/look find absent");
        assert!(
            miss.contains("没有匹配") && miss.contains("是否回应"),
            "{miss}"
        );
        for hidden in [
            "private",
            "parent only",
            "Willow Bank",
            "open-event-",
            "receipt",
            "bell tolls",
            "Bell  tolls",
        ] {
            assert_eq!(cold.handle_line(&format!("/look find {hidden}")), miss);
        }
        assert!(cold.handle_line("/look find").contains("/look find 关键词"));
        assert_eq!(cold.handle_line("/look all"), full);
        assert_eq!(cold.handle_line("/look"), recent);
        assert_eq!(cold.status().unwrap(), before);
        assert_eq!(cold.runtime.replay_offline().unwrap(), head);
        drop(cold);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cold_conversation_recovers_exchanges_not_name_mentions() {
        let (root, mut parent) = life("liv");
        for i in 1..=5 {
            parent
                .dispatch(&format!("/whisper Kit | Crossing {i}"))
                .unwrap();
        }
        parent
            .dispatch(r#"/aside "Noor" "Kit" | At the bell."#)
            .unwrap();
        let branch = root.join("crossing");
        parent.fork(branch.to_str().unwrap()).unwrap();
        parent.dispatch("/whisper Kit | Parent only.").unwrap();
        drop(parent);
        let mut child = ProductSession::open(&branch, None).unwrap();
        for recipient in ["player", "noor"] {
            act_as(
                &mut child,
                "kit",
                Action::Communicate {
                    recipient_ids: vec![recipient.into()],
                    channel: "whisper".into(),
                    speech_text: format!("For {recipient} only."),
                },
            );
        }
        for _ in 0..6 {
            child.dispatch("/whisper Noor | Has Kit left?").unwrap();
        }
        child.dispatch("go Bell Loft").unwrap();
        child.pause().unwrap();
        drop(child);

        let mut cold = ProductSession::open(&branch, None).unwrap();
        let before = cold.status().unwrap();
        let head = cold.runtime.projection().unwrap();
        let recent = cold.handle_line("/look");
        assert!(!recent.contains("At the bell."));
        let mentions = cold.handle_line("/look find Kit");
        assert_eq!(mentions.matches("Has Kit left?").count(), 6);
        let (with, error, window) = cold.handle_console_line("/look  with  Kit");
        assert!(error.is_none() && matches!(window, ResponseWindow::Unchanged));
        let lines: Vec<_> = with.lines().filter(|line| line.contains("：「")).collect();
        assert_eq!(
            lines,
            [
                "你对Kit低声说：「Crossing 3」",
                "你对Kit低声说：「Crossing 4」",
                "你对Kit低声说：「Crossing 5」",
                "你对Noor、Kit低声说：「At the bell.」",
                "Kit低声对你说：「For player only.」",
            ],
            "{with}"
        );
        assert!(with.contains("Bell Loft"));
        assert!(cold.handle_line("/look with").contains("用法"));
        let absent = cold.handle_line("/look with absent");
        assert!(absent.contains("没有匹配") && !absent.contains("Has Kit left?"));
        for label in ["kit", "Ki", "player", "At the bell.", "open-event-"] {
            assert_eq!(cold.handle_line(&format!("/look with {label}")), absent);
        }
        assert_eq!(cold.handle_line("/look find Kit"), mentions);
        assert_eq!(cold.handle_line("/look"), recent);
        assert_eq!(cold.status().unwrap(), before);
        assert_eq!(cold.runtime.replay_offline().unwrap(), head);
        drop(cold);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn final_namesake_labels_stay_distinct_in_heard_and_authored_speech() {
        let root = std::env::temp_dir().join(format!(
            "realworld-namesakes-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&root).unwrap();
        let source = root.join("origin.json");
        let save = root.join("life");
        let mut origin: Value =
            serde_json::from_str(include_str!("../../../docs/examples/messenger.json")).unwrap();
        for actor in origin["actors"].as_array_mut().unwrap() {
            let role = match actor["id"].as_str().unwrap() {
                "boatman" | "porter" => "Engineer",
                "host" => "Engineer 1",
                _ => continue,
            };
            actor["name"] = json!("Ira");
            actor["role"] = json!(role);
            actor["location"] = json!("landing");
        }
        fs::write(&source, origin.to_string()).unwrap();
        init_fixture(
            &save,
            ProductWorldFixture::reviewed_entry(&source, None).unwrap(),
        )
        .unwrap();
        fs::remove_file(source).unwrap();
        let mut session = ProductSession::open(&save, None).unwrap();
        let before = session.runtime.projection().unwrap();
        let spoken = [
            (
                "boatman",
                "speech",
                "First report.",
                "Ira（Engineer 2）说：「First report.」",
            ),
            (
                "host",
                "whisper",
                "Second report.",
                "Ira（Engineer 1）低声对你说：「Second report.」",
            ),
            (
                "porter",
                "speech",
                "Third report.",
                "Ira（Engineer 3）说：「Third report.」",
            ),
        ];
        for (actor, channel, words, _) in spoken {
            act_as(
                &mut session,
                actor,
                Action::Communicate {
                    recipient_ids: vec!["player".into()],
                    channel: channel.into(),
                    speech_text: words.into(),
                },
            );
        }
        let frame = session.new_observations(before.seq).unwrap();
        assert_eq!(frame.receipts.len(), 3);
        let heard: Vec<_> = frame
            .text
            .lines()
            .filter(|line| line.contains("report."))
            .collect();
        assert_eq!(heard, spoken.map(|(_, _, _, line)| line), "{}", frame.text);

        let player_line = session.handle_line("/say I will check the ferry.");
        let audience = player_line
            .strip_prefix("你对")
            .and_then(|line| line.strip_suffix("说：「I will check the ferry.」"))
            .unwrap();
        let mut actual: Vec<_> = audience.split('、').collect();
        actual.sort_unstable();
        assert_eq!(
            actual,
            [
                "Ira（Engineer 1）",
                "Ira（Engineer 2）",
                "Ira（Engineer 3）"
            ]
        );
        let after = session.runtime.projection().unwrap();
        assert_eq!(after.current_facts, before.current_facts);
        let utterance = after
            .utterances
            .values()
            .find(|u| u.exact_text == "I will check the ferry.")
            .unwrap();
        assert_eq!(utterance.speaker_ref, "player");
        let mut listeners = utterance.listener_refs.clone();
        listeners.sort_unstable();
        assert_eq!(listeners, ["boatman", "host", "porter"]);
        drop(session);

        let mut cold = ProductSession::open(&save, None).unwrap();
        let look = cold.handle_line("/look");
        let found = cold.handle_line("/look find Second report.");
        assert!(found.lines().any(|line| line == heard[1]), "{found}");
        assert!(!found.contains("First report.") && !found.contains("Third report."));
        let precise = cold.handle_line("/look with Ira（Engineer 1）");
        assert!(
            precise.contains(heard[1]) && precise.contains(&player_line),
            "{precise}"
        );
        assert!(!precise.contains(heard[0]) && !precise.contains(heard[2]));
        assert_eq!(
            cold.handle_line("/look with Ira"),
            cold.handle_line("/look with unknown")
        );
        for line in heard.into_iter().chain([player_line.as_str()]) {
            assert!(look.lines().any(|row| row == line), "{look}");
        }
        assert_eq!(cold.runtime.replay_offline().unwrap(), after);
        drop(cold);
        fs::remove_dir_all(root).unwrap();
    }
}
