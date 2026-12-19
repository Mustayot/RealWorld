//! Bounded interpretation of free-form player input and comparison of the
//! requested steps with the authority's recorded execution.

use crate::product_world::PlayerVocabulary;
use crate::{Action, ActionIntent, ActionStep, Error, Result};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(super) enum PlayerInput {
    Action {
        label: &'static str,
        intent: ActionIntent,
    },
    Clarify {
        prompt: String,
    },
    Model(PlayerIntentEnvelope),
}

pub(super) fn classify(vocabulary: PlayerVocabulary, text: &str) -> Result<PlayerInput> {
    let plan = parse_bounded_player_intent(vocabulary, text)?;
    // An exact duration is a clock control. Vocabulary matches are only hints.
    if let Some(rest) = wait_argument(text.trim()) {
        if let Some(duration_ms) = parse_duration_ms(rest) {
            return Ok(PlayerInput::Action {
                label: "WAIT",
                intent: player_action_intent(text.trim(), "WAIT", Action::Wait { duration_ms })?,
            });
        }
        if rest.split(" then ").all(duration_shaped) && plan.steps.len() == 1 {
            return Ok(PlayerInput::Clarify {
                prompt: "请给出有效的等待时长（整数，可用毫秒、秒、分钟或小时，最多一小时）。"
                    .into(),
            });
        }
    }
    Ok(PlayerInput::Model(plan))
}

// Only the full literal form; a closing quote followed by another clause
// must go through the unchanged ordinary interpreter instead.
pub(super) fn quoted_exit_label(input: &str) -> Option<&str> {
    let rest = input
        .trim()
        .strip_prefix("go ")
        .or_else(|| input.trim().strip_prefix("去"))?
        .trim();
    let name = rest
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| rest.strip_prefix('“').and_then(|s| s.strip_suffix('”')))?;
    (!name.trim().is_empty()
        && !name.contains(['"', '“', '”'])
        && !name.chars().any(char::is_control))
    .then_some(name)
}

pub(super) fn unique_quoted_exit<'a>(
    label: &str,
    exits: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<&'a str> {
    let mut matches = exits
        .into_iter()
        .filter_map(|(id, name)| (name == label).then_some(id));
    matches.next().filter(|_| matches.next().is_none())
}

/// After the ordinary console verified a unique currently offered public exit,
/// give the existing offline interpreter just one exact provisional MOVE hint.
pub(super) fn verified_literal_exit(
    original: &str,
    destination_id: &str,
) -> Result<PlayerIntentEnvelope> {
    if original.is_empty() || original.len() > 4096 {
        return Err(Error::new("LIMIT_REACHED"));
    }
    let action = Action::Move {
        destination_id: destination_id.into(),
    };
    let hint = player_action_intent(original, "MOVE", action.clone())?;
    let step = hint
        .steps
        .first()
        .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
    Ok(PlayerIntentEnvelope {
        original_text: original.into(),
        goal: Some(original.into()),
        conditions: Vec::new(),
        steps: vec![PlayerIntentStep {
            step_id: step.step_id.clone(),
            text: original.into(),
            target: Some(destination_id.into()),
            condition: None,
            action: Some(action),
        }],
        action_intent: Some(hint.clone()),
        exact_hint: Some(hint),
    })
}

enum RecognizedInput {
    NaturalLanguage,
    Action { label: &'static str, action: Action },
}

#[derive(Debug, Clone, Serialize)]
struct PlayerIntentStep {
    step_id: String,
    text: String,
    target: Option<String>,
    condition: Option<String>,
    action: Option<Action>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct PlayerIntentEnvelope {
    original_text: String,
    goal: Option<String>,
    conditions: Vec<String>,
    steps: Vec<PlayerIntentStep>,
    action_intent: Option<ActionIntent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exact_hint: Option<ActionIntent>,
}

fn parse_bounded_player_intent(
    vocabulary: PlayerVocabulary,
    input: &str,
) -> Result<PlayerIntentEnvelope> {
    if input.is_empty() || input.len() > 4096 {
        return Err(Error::new("LIMIT_REACHED"));
    }
    let digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(format!("player-intent:{input}").as_bytes()))
    );
    let clauses = split_player_intent_clauses(input);
    let mut conditions = Vec::new();
    let mut steps = Vec::new();
    for (index, raw_clause) in clauses.into_iter().enumerate() {
        let raw_clause = raw_clause.trim();
        if raw_clause.is_empty() {
            continue;
        }
        let conditional = player_clause_is_conditional(raw_clause);
        if conditional {
            conditions.push(raw_clause.to_owned());
        }
        let clause = normalize_player_clause(raw_clause);
        let action_clause = conditional_action_clause(&clause).unwrap_or_else(|| clause.clone());
        let action = match recognize_input(vocabulary, &action_clause) {
            RecognizedInput::Action { action, .. } => {
                action.validate()?;
                Some(action)
            }
            RecognizedInput::NaturalLanguage => None,
        };
        // Preserve every clause, including a conditional step whose action
        // cannot yet be executed.  The typed fast path is only a
        // convenience; it must never erase the requested action or its
        // condition from the model-facing plan.
        steps.push(PlayerIntentStep {
            step_id: format!("product-player-plan-step-{}-{index}", &digest[..32]),
            text: raw_clause.to_owned(),
            target: action
                .as_ref()
                .and_then(player_action_target)
                .or_else(|| player_clause_target(&action_clause))
                .or_else(|| player_clause_target(&clause)),
            condition: conditional.then(|| raw_clause.to_owned()),
            action,
        });
    }

    // The typed hint covers only the contiguous, unconditional prefix.
    // An unresolved or conditional clause may be a prerequisite for later
    // actions. Do not silently skip it or invent a dependency: the model
    // receives the complete plan and the authority adjudicates its response.
    let mut action_steps: Vec<ActionStep> = Vec::new();
    for step in &steps {
        let Some(action) = step.action.as_ref().filter(|_| step.condition.is_none()) else {
            break;
        };
        let depends_on = action_steps
            .last()
            .map(|previous| vec![previous.step_id.clone()])
            .unwrap_or_default();
        action_steps.push(ActionStep {
            step_id: step.step_id.clone(),
            depends_on,
            action: action.clone(),
        });
    }
    // The aggregate is optional. An oversized prefix must neither reject
    // the original attempt nor masquerade as a complete, truncated hint.
    let action_intent = if action_steps.is_empty() || action_steps.len() > ActionIntent::MAX_STEPS {
        None
    } else {
        Some(ActionIntent::with_id(
            format!("product-player-intent-{}", &digest[..32]),
            action_steps,
        )?)
    };

    let full = input.trim();
    let exact_hint = match recognize_input(vocabulary, full.strip_prefix("请").unwrap_or(full)) {
        RecognizedInput::Action { label, action } if steps.len() == 1 && conditions.is_empty() => {
            Some(player_action_intent(full, label, action)?)
        }
        _ => None,
    };
    Ok(PlayerIntentEnvelope {
        exact_hint,
        original_text: input.to_owned(),
        goal: bounded_player_goal(input),
        conditions,
        steps,
        action_intent,
    })
}

fn split_player_intent_clauses(input: &str) -> Vec<String> {
    let mut clauses = vec![input.to_owned()];
    for separator in ["然后", "接着", "并且", "以及", "；", ";", "。", "，", ","] {
        let mut next = Vec::new();
        for clause in clauses {
            let mut rest = clause.as_str();
            while let Some(index) = rest.find(separator) {
                let before = rest[..index].trim();
                if !before.is_empty() {
                    next.push(before.to_owned());
                }
                rest = &rest[index + separator.len()..];
            }
            if !rest.trim().is_empty() {
                next.push(rest.trim().to_owned());
            }
        }
        clauses = next;
    }
    clauses
}

fn normalize_player_clause(input: &str) -> String {
    let mut clause = input.trim();
    for _ in 0..4 {
        let Some(rest) = [
            "我想",
            "我希望",
            "希望",
            "计划",
            "打算",
            "请先",
            "请",
            "同时",
            "先",
            "然后",
            "接着",
            "并且",
            "以及",
            "再",
        ]
        .iter()
        .find_map(|prefix| clause.strip_prefix(prefix)) else {
            break;
        };
        clause = rest.trim_start();
    }
    clause.to_owned()
}

fn player_clause_is_conditional(clause: &str) -> bool {
    [
        "如果",
        "若",
        "只有",
        "除非",
        "否则",
        "一旦",
        "再决定",
        "确认后",
        "才",
    ]
    .iter()
    .any(|marker| clause.contains(marker))
        || (clause.contains('等') && !is_imperative_wait_clause(clause))
}

// 等 and 等待 can introduce a duration ("等4秒") or a prerequisite
// ("等他回来再去阅览室"). Only the duration form can bypass model routing.
fn is_imperative_wait_clause(clause: &str) -> bool {
    let normalized = normalize_player_clause(clause);
    let Some(rest) = wait_argument(&normalized) else {
        return false;
    };
    let rest = rest.trim();
    !["后", "再", "就", "直到", "才", "然后"]
        .iter()
        .any(|marker| rest.contains(marker))
        && (rest.is_empty()
            || rest.starts_with(|c: char| {
                c.is_ascii_digit() || "+-.零一二两三四五六七八九十半".contains(c)
            }))
}

fn wait_argument(input: &str) -> Option<&str> {
    if let Some(rest) = input.strip_prefix("wait") {
        return (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(rest);
    }
    strip_any_prefix(input, &["等待", "等", "休息"])
}

fn conditional_action_clause(clause: &str) -> Option<String> {
    if !player_clause_is_conditional(clause) {
        return None;
    }
    ["再", "则", "就", "便", "才"]
        .iter()
        .filter_map(|marker| clause.find(marker).map(|index| (index, marker.len())))
        .max_by_key(|(index, _)| *index)
        .and_then(|(index, marker_len)| {
            let action = clause[index + marker_len..].trim();
            (!action.is_empty()).then(|| action.to_owned())
        })
}

fn player_clause_target(clause: &str) -> Option<String> {
    [
        "前往", "走到", "进入", "去", "到", "查看", "检查", "调查", "翻看", "阅读", "查阅", "打开",
        "解锁", "交给", "询问", "告诉",
    ]
    .iter()
    .find_map(|cue| {
        clause.find(cue).and_then(|index| {
            let target = clause[index + cue.len()..]
                .trim()
                .trim_matches(|character: char| {
                    matches!(character, '。' | '！' | '!' | '？' | '?' | '，' | ',')
                });
            (!target.is_empty()).then(|| target.to_owned())
        })
    })
}

fn player_action_target(action: &Action) -> Option<String> {
    match action {
        Action::Move { destination_id } => Some(destination_id.clone()),
        Action::Transfer {
            item_id,
            to_actor_id,
        } => Some(format!("{item_id}->{to_actor_id}")),
        Action::Communicate { recipient_ids, .. } => recipient_ids.first().cloned(),
        Action::Interact { target_id, .. } => Some(target_id.clone()),
        Action::Wait { .. } | Action::Clarify { .. } | Action::Unknown => None,
    }
}

fn bounded_player_goal(input: &str) -> Option<String> {
    let goal = input
        .split_once(['；', ';'])
        .map(|(first, _)| first)
        .unwrap_or(input)
        .trim();
    (!goal.is_empty()).then(|| goal.to_owned())
}

fn recognize_input(vocabulary: PlayerVocabulary, input: &str) -> RecognizedInput {
    let input = input.trim();
    if input.is_empty() {
        return RecognizedInput::NaturalLanguage;
    }

    if let Some(rest) =
        strip_any_prefix(input, &["去", "前往", "走到", "到", "进入", "go ", "move "])
    {
        let Some(destination_id) = vocabulary.location_id(rest) else {
            return RecognizedInput::NaturalLanguage;
        };
        return RecognizedInput::Action {
            label: "MOVE",
            action: Action::Move {
                destination_id: destination_id.into(),
            },
        };
    }

    if let Some(rest) = wait_argument(input) {
        let Some(duration_ms) = parse_duration_ms(rest) else {
            return RecognizedInput::NaturalLanguage;
        };
        return RecognizedInput::Action {
            label: "WAIT",
            action: Action::Wait { duration_ms },
        };
    }

    if let Some(label) = inspection_label(input) {
        let Some((target_id, affordance_id)) = vocabulary.investigation(label) else {
            return RecognizedInput::NaturalLanguage;
        };
        return RecognizedInput::Action {
            label: "INVESTIGATE",
            action: Action::Interact {
                target_id: target_id.into(),
                affordance_id: affordance_id.into(),
                arguments: BTreeMap::new(),
            },
        };
    }

    if let Some((target_id, affordance_id)) = vocabulary.interaction(input) {
        return RecognizedInput::Action {
            label: "INTERACT",
            action: Action::Interact {
                target_id: target_id.into(),
                affordance_id: affordance_id.into(),
                arguments: BTreeMap::new(),
            },
        };
    }

    if let Some((item, recipient)) = input.split_once("交给") {
        let Some((item_id, to_actor_id)) = vocabulary.transfer(item, recipient) else {
            return RecognizedInput::NaturalLanguage;
        };
        return RecognizedInput::Action {
            label: "TRANSFER",
            action: Action::Transfer {
                item_id: item_id.into(),
                to_actor_id: to_actor_id.into(),
            },
        };
    }

    RecognizedInput::NaturalLanguage
}

pub(super) fn inspection_label(input: &str) -> Option<&str> {
    strip_any_prefix(input, &["调查", "查看", "检查", "翻看", "阅读", "inspect "]).map(str::trim)
}

fn strip_any_prefix<'a>(input: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|prefix| input.strip_prefix(prefix))
}

// Clarify malformed clock controls only if the *whole* argument looks
// like a duration (or a sequence of durations). Trailing prose is not a
// parse error, even when the first token is an exact number of seconds.
fn duration_shaped(argument: &str) -> bool {
    let trimmed = argument.trim();
    let unit = trimmed.trim_start_matches(|c: char| c.is_ascii_digit() || "+-.".contains(c));
    let number = &trimmed[..trimmed.len() - unit.len()];
    let unit = unit.trim();
    number.bytes().any(|c| c.is_ascii_digit())
        && (duration_multiplier(unit).is_some() || unit.bytes().all(|c| c.is_ascii_alphabetic()))
}

// A slash command should not mistake an otherwise valid exact duration for
// permission to advance an entire NPC round. Do not make it a new clock verb.
pub(super) fn is_exact_duration(text: &str) -> bool {
    !text.trim().is_empty() && parse_duration_ms(text).is_some()
}

fn parse_duration_ms(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(30_000);
    }
    let end = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let amount = trimmed[..end].parse::<u64>().ok()?;
    amount
        .checked_mul(duration_multiplier(trimmed[end..].trim())?)
        .filter(|duration| (1..=3_600_000).contains(duration))
}

fn duration_multiplier(unit: &str) -> Option<u64> {
    Some(match unit {
        "ms" | "millisecond" | "milliseconds" | "毫秒" => 1,
        "" | "s" | "sec" | "secs" | "second" | "seconds" | "秒" | "秒钟" => 1_000,
        "m" | "min" | "mins" | "minute" | "minutes" | "分" | "分钟" => 60_000,
        "h" | "hr" | "hrs" | "hour" | "hours" | "时" | "小时" => 3_600_000,
        _ => return None,
    })
}

fn player_action_intent(input: &str, label: &str, action: Action) -> Result<ActionIntent> {
    let digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(
            format!("player:{label}:{input}").as_bytes()
        ))
    );
    ActionIntent::with_id(
        format!("product-player-intent-{}", &digest[..32]),
        vec![ActionStep {
            step_id: format!("product-player-step-{}", &digest[..32]),
            depends_on: Vec::new(),
            action,
        }],
    )
}

/// Parser IDs identify the action template, not a new occurrence. The Open
/// writer allocates the occurrence durably; retries retain the bound intent.
pub(super) fn bind_typed_occurrence(
    session_id: &str,
    occurrence: &str,
    template: ActionIntent,
) -> Result<ActionIntent> {
    let [mut step]: [ActionStep; 1] = template
        .steps
        .try_into()
        .map_err(|_| Error::new("INVALID_SCHEMA"))?;
    if !step.depends_on.is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let identity = super::digest_json(&("typed-player-occurrence/1", session_id, occurrence))?;
    let key = &identity["sha256:".len()..];
    step.step_id = format!("product-player-step-{key}");
    ActionIntent::with_id(format!("product-player-intent-{key}"), vec![step])
}

pub(super) fn typed_execution_summary(intent: &ActionIntent, execution: Option<&Value>) -> Value {
    let requested_steps = intent
        .steps
        .iter()
        .map(|step| {
            json!({
                "step_id": step.step_id,
                "text": Value::Null,
                "status": Value::Null,
                "action": step.action,
            })
        })
        .collect::<Vec<_>>();
    player_execution_summary_with_requested_steps(requested_steps, execution)
}

impl PlayerIntentEnvelope {
    pub(super) fn original_text(&self) -> &str {
        &self.original_text
    }

    pub(super) fn execution_summary(&self, execution: Option<&Value>) -> Value {
        let requested_steps = self
            .steps
            .iter()
            .map(|step| {
                json!({
                    "step_id": step.step_id,
                    "text": step.text,
                    "target": step.target,
                    "condition": step.condition,
                    "status": Value::Null,
                    "action": step.action,
                })
            })
            .collect::<Vec<_>>();
        let mut requested_steps = requested_steps;
        // A model-generated single-action intent has host-minted step IDs. Correlate
        // a uniquely matching *first unconditional request* to the stored action
        // and committed result, not to model prose or a coincidentally equal target.
        // Never move past an unresolved prerequisite or consume one result twice.
        if let Some(committed_id) = correlated_player_step(&requested_steps, execution) {
            requested_steps[0]["committed_step_id"] = json!(committed_id);
        }
        player_execution_summary_with_requested_steps(requested_steps, execution)
    }
}

fn correlated_player_step<'a>(requested: &[Value], record: Option<&'a Value>) -> Option<&'a str> {
    let first = requested.first()?;
    let record = record?;
    let event_id = record["event_id"].as_str().filter(|id| !id.is_empty())?;
    let intent_id = record["intent_id"].as_str()?;
    let [step] = record["intent"]["steps"].as_array()?.as_slice() else {
        return None;
    };
    let [result] = record["execution"]["step_results"].as_array()?.as_slice() else {
        return None;
    };
    let actual_id = step["step_id"].as_str()?;
    (record["actor_id"] == "player"
        && record["intent"]["intent_id"].as_str() == Some(intent_id)
        && !first["action"].is_null()
        && first["condition"].is_null()
        && first["action"] == step["action"]
        && !requested[1..]
            .iter()
            .any(|other| other["action"] == first["action"])
        && result["event_id"].as_str() == Some(event_id)
        && result["step_id"].as_str() == Some(actual_id)
        && result["status"] == "accepted")
        .then_some(actual_id)
}

fn player_execution_summary_with_requested_steps(
    requested_steps: Vec<Value>,
    execution: Option<&Value>,
) -> Value {
    let mut completed = Vec::new();
    let mut unfinished = Vec::new();
    let execution_detail = execution.map(|value| value.get("execution").unwrap_or(value));
    let actual_results = execution_detail
        .and_then(|value| value["step_results"].as_array())
        .cloned()
        .unwrap_or_default();
    let actual_ids = actual_results
        .iter()
        .filter_map(|result| result["step_id"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if !actual_results.is_empty() {
        for result in &actual_results {
            let status = result["status"].as_str().unwrap_or("unknown");
            if status == "accepted" || status == "executed" {
                completed.push(result.clone());
            } else {
                unfinished.push(result.clone());
            }
        }
    }
    let execution_status = execution_detail
        .and_then(|value| value["status"].as_str())
        .or_else(|| execution.and_then(|value| value["status"].as_str()))
        .unwrap_or("not_recorded");
    let mut requested_plan_complete = true;
    let mut requested_plan_steps = Vec::new();
    for mut requested in requested_steps {
        let step_id = requested["step_id"].as_str().unwrap_or("").to_owned();
        let actual = actual_results.iter().find(|result| {
            result["step_id"].as_str()
                == Some(requested["committed_step_id"].as_str().unwrap_or(&step_id))
        });
        let status = actual
            .and_then(|result| result["status"].as_str())
            .unwrap_or(if actual_results.is_empty() {
                "not_recorded"
            } else {
                "not_attempted"
            });
        requested["status"] = json!(status);
        requested_plan_steps.push(requested.clone());
        if !matches!(status, "accepted" | "executed") {
            requested_plan_complete = false;
            // The authority result is already represented above when it has
            // the same step id.  Only append a missing requested step here;
            // a model-generated intent must not make an unexecuted player
            // clause appear completed.
            if !actual_ids.contains(step_id.as_str()) {
                unfinished.push(json!({
                    "step_id": step_id,
                    "status": status,
                    "source": "requested_player_plan",
                    "action": requested["action"],
                    "text": requested["text"],
                    "target": requested["target"],
                    "condition": requested["condition"],
                }));
            }
        }
    }
    json!({
        "status": execution_status,
        "completed_steps": completed,
        "unfinished_steps": unfinished,
        "partial_failure": !unfinished.is_empty() && !completed.is_empty(),
        "requested_plan_steps": requested_plan_steps,
        "requested_plan_complete": requested_plan_complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product_world::ProductWorldFixture;

    #[test]
    fn a_literal_exit_is_a_single_quoted_exact_and_unique_public_label() {
        let input = "go \"Bell Loft, East\"";
        assert_eq!(quoted_exit_label(input), Some("Bell Loft, East"));
        assert_eq!(
            quoted_exit_label("去“Bell Loft, East”"),
            Some("Bell Loft, East")
        );
        for bad in [
            "go Bell Loft, East",
            "go \"Bell Loft, East",
            "go \"Bell Loft, East\"; wait 1ms",
            "go \"Bell Loft, East\", wait 1ms",
            "go \"\"",
            "go \"Bell Loft\nEast\"",
        ] {
            assert_eq!(quoted_exit_label(bad), None, "{bad}");
        }
        let visible = [("place-1", "South Pier"), ("place-2", "Bell Loft, East")];
        assert_eq!(
            unique_quoted_exit("Bell Loft, East", visible),
            Some("place-2")
        );
        assert_eq!(unique_quoted_exit("place-2", visible), None);
        assert_eq!(unique_quoted_exit("Cove, West", visible), None);
        assert_eq!(
            unique_quoted_exit(
                "Bell Loft, East",
                [("p2", "Bell Loft, East"), ("p3", "Bell Loft, East")]
            ),
            None
        );
        let p = verified_literal_exit(input, "place-2").unwrap();
        assert_eq!(p.original_text(), input);
        assert!(p.conditions.is_empty());
        assert_eq!(p.steps.len(), 1);
        let h = p.exact_hint.unwrap();
        assert_eq!(h.steps.len(), 1);
        assert_eq!(
            h.steps[0].action,
            Action::Move {
                destination_id: "place-2".into()
            }
        );
    }

    fn classify_archive(text: &str) -> Result<PlayerInput> {
        classify(
            ProductWorldFixture::new().unwrap().player_vocabulary(),
            text,
        )
    }

    const ARCHIVE_LOCATIONS: &[(&str, &[&str])] = &[
        ("loc-commons", &["门厅", "入口", "大厅", "commons"]),
        ("loc-mirror", &["阅览室", "镜厅", "mirror"]),
        ("loc-archive", &["档案室", "档案库", "archive"]),
    ];
    const INN_LOCATIONS: &[(&str, &[&str])] = &[
        (
            "loc-snowpass",
            &["霜脊山口", "雪口", "山口", "雪岭", "snowpass"],
        ),
        (
            "loc-inn",
            &["回声岭旅店", "旅店", "山间旅店", "客栈", "inn"],
        ),
        ("loc-stable", &["风口马厩", "马厩", "牲口棚", "stable"]),
    ];

    #[test]
    fn location_vocabulary_is_selected_by_fixture() {
        use crate::product_world::{MOUNTAIN_INN_WORLD_ID, PRODUCT_WORLD_ID};
        for (world, local, foreign) in [
            (PRODUCT_WORLD_ID, ARCHIVE_LOCATIONS, INN_LOCATIONS),
            (MOUNTAIN_INN_WORLD_ID, INN_LOCATIONS, ARCHIVE_LOCATIONS),
        ] {
            let fixture = ProductWorldFixture::for_world_id(world).unwrap();
            let vocabulary = fixture.player_vocabulary();
            assert_eq!(
                vocabulary.location_names().collect::<Vec<_>>(),
                local.iter().map(|(_, terms)| terms[0]).collect::<Vec<_>>()
            );
            for &(id, terms) in local {
                for term in terms.iter().copied().chain([id]) {
                    let input = format!("去{term}！");
                    let get_intent = || {
                        let PlayerInput::Model(plan) = classify(vocabulary, &input).unwrap() else {
                            panic!("{world}: expected a direct move for {input}");
                        };
                        plan.exact_hint.unwrap()
                    };
                    let intent = get_intent();
                    assert_eq!(intent.steps.len(), 1);
                    assert_eq!(
                        intent.steps[0].action,
                        Action::Move {
                            destination_id: id.into()
                        }
                    );
                    assert_eq!(
                        serde_json::to_vec(&intent).unwrap(),
                        serde_json::to_vec(&get_intent()).unwrap()
                    );
                }
            }

            let foreign_terms = foreign
                .iter()
                .flat_map(|&(id, terms)| terms.iter().copied().chain([id]));
            for term in foreign_terms.chain(["nowhere"]) {
                let input = format!("go {term}");
                assert!(
                    matches!(
                        classify(vocabulary, &input).unwrap(),
                        PlayerInput::Model(plan) if plan.exact_hint.is_none()
                    ),
                    "{world}: {input}"
                );
            }
        }
    }

    #[test]
    fn archive_shortcuts_keep_their_intent_ids_and_action_fields() {
        let cases = [
            (
                "查看纸条",
                "INVESTIGATE",
                "09222f17995a0763e422bb42eaa248f7",
                json!({
                    "kind": "INTERACT", "target_id": "note-paper", "affordance_id": "inspect_note", "arguments": {}
                }),
            ),
            (
                "打开档案柜",
                "INTERACT",
                "bfb7fa4f78ff27e351ebcedd43456e8d",
                json!({
                    "kind": "INTERACT", "target_id": "archive-cabinet", "affordance_id": "use_lawful_key_on_established_lock", "arguments": {}
                }),
            ),
            (
                "把纸条交给林岑",
                "TRANSFER",
                "1dbe56e234b3fdd8b3a1b3cda42ca512",
                json!({
                    "kind": "TRANSFER", "item_id": "note-paper", "to_actor_id": "npc-a"
                }),
            ),
        ];
        for (input, _label, digest, action) in cases {
            let PlayerInput::Model(plan) = classify_archive(input).unwrap() else {
                panic!("expected a direct action for {input}");
            };
            let intent = plan.exact_hint.unwrap();
            assert_eq!(intent.intent_id, format!("product-player-intent-{digest}"));
            assert_eq!(
                json!(intent.steps),
                json!([{
                    "step_id": format!("product-player-step-{digest}"), "depends_on": [], "action": action
                }])
            );
        }
    }

    #[test]
    fn archive_shortcuts_keep_their_existing_aliases() {
        let archive_fixture = ProductWorldFixture::new().unwrap();
        let archive = archive_fixture.player_vocabulary();
        for (target_id, affordance_id, inputs) in [
            (
                "note-paper",
                "inspect_note",
                &["查看纸条", "inspect note-paper", "inspect note"][..],
            ),
            (
                "archive-cabinet",
                "inspect",
                &["查看档案柜", "调查柜子", "inspect cabinet"][..],
            ),
            (
                "sealed-record",
                "inspect",
                &["查看封存档案", "inspect sealed-record", "inspect record"][..],
            ),
            (
                "archive-cabinet",
                "use_lawful_key_on_established_lock",
                &[
                    "打开档案柜",
                    "打开柜子",
                    "解锁档案柜",
                    "用钥匙打开",
                    "unlock cabinet",
                ][..],
            ),
        ] {
            for input in inputs {
                let PlayerInput::Model(plan) = classify(archive, input).unwrap() else {
                    panic!("expected interaction for {input}");
                };
                assert_eq!(
                    plan.exact_hint.unwrap().steps[0].action,
                    Action::Interact {
                        target_id: target_id.into(),
                        affordance_id: affordance_id.into(),
                        arguments: BTreeMap::new()
                    }
                );
            }
        }
        for (actor_id, name) in [("npc-a", "林岑"), ("npc-b", "顾衡"), ("npc-c", "唐沐")] {
            for recipient in [actor_id, name] {
                for (item, item_id) in [("钥匙", "archive-key"), ("纸条", "note-paper")] {
                    let input = format!("把{item}交给{recipient}");
                    let PlayerInput::Model(plan) = classify(archive, &input).unwrap() else {
                        panic!("expected transfer for {input}");
                    };
                    let intent = plan.exact_hint.unwrap();
                    assert_eq!(
                        intent.steps[0].action,
                        Action::Transfer {
                            item_id: item_id.into(),
                            to_actor_id: actor_id.into()
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn archive_shortcuts_do_not_cross_worlds() {
        use crate::product_world::MOUNTAIN_INN_WORLD_ID;
        let archive_fixture = ProductWorldFixture::new().unwrap();
        let archive = archive_fixture.player_vocabulary();
        let inn_fixture = ProductWorldFixture::for_world_id(MOUNTAIN_INN_WORLD_ID).unwrap();
        let inn = inn_fixture.player_vocabulary();
        for (vocabulary, inputs) in [
            (
                archive,
                &[
                    "查看旅客登记簿",
                    "把纸条交给裴照",
                    "把废矿铜钥交给林岑",
                    "把纸条交给许澄",
                ][..],
            ),
            (
                inn,
                &[
                    "查看封存档案",
                    "查看纸条",
                    "检查旅客登记簿",
                    "把纸条交给npc-a",
                    "把纸条交给裴照",
                    "把炉煤袋交给裴照",
                ][..],
            ),
        ] {
            for input in inputs {
                let PlayerInput::Model(plan) = classify(vocabulary, input).unwrap() else {
                    panic!("missing vocabulary should not prevent interpretation: {input}");
                };
                assert!(plan.exact_hint.is_none());
                assert_eq!(plan.original_text(), *input);
            }
        }
        let PlayerInput::Model(plan) = classify(inn, "打开档案柜").unwrap() else {
            panic!("an archive-only interaction must follow normal model routing in the inn");
        };
        assert_eq!(plan.original_text(), "打开档案柜");
        assert!(plan.steps[0].action.is_none());
    }

    #[test]
    fn model_plan_uses_the_same_world_vocabulary_without_dropping_clauses() {
        use crate::product_world::MOUNTAIN_INN_WORLD_ID;
        let inn_fixture = ProductWorldFixture::for_world_id(MOUNTAIN_INN_WORLD_ID).unwrap();
        let inn = inn_fixture.player_vocabulary();
        let text = "请去风口马厩，然后如果下雪就去回声岭旅店，接着去档案室";
        let PlayerInput::Model(plan) = classify(inn, text).unwrap() else {
            panic!("expected model routing for the whole plan");
        };
        assert_eq!(plan.original_text(), text);
        assert_eq!(plan.conditions, ["如果下雪就去回声岭旅店"]);
        assert_eq!(
            plan.steps
                .iter()
                .map(|step| step.text.as_str())
                .collect::<Vec<_>>(),
            ["请去风口马厩", "如果下雪就去回声岭旅店", "去档案室"]
        );
        assert_eq!(plan.steps[0].target.as_deref(), Some("loc-stable"));
        assert_eq!(plan.steps[1].target.as_deref(), Some("loc-inn"));
        assert_eq!(plan.steps[2].target.as_deref(), Some("档案室"));
        assert!(plan.steps[2].action.is_none());
    }

    #[test]
    fn direct_input_uses_original_text_and_preserves_action_identity() {
        let PlayerInput::Model(plan) = classify_archive("go mirror").unwrap() else {
            panic!("expected a direct move");
        };
        let intent = plan.exact_hint.unwrap();
        assert_eq!(
            intent.intent_id,
            "product-player-intent-282324267c7f3112f3a92d2c6777d5db"
        );
        assert_eq!(
            intent.steps[0].step_id,
            "product-player-step-282324267c7f3112f3a92d2c6777d5db"
        );
        assert!(matches!(
            classify_archive("go nowhere").unwrap(),
            PlayerInput::Model(plan) if plan.exact_hint.is_none()
        ));

        let PlayerInput::Model(plan) = classify_archive("请去门厅").unwrap() else {
            panic!("normalizing a plan clause must not enable direct execution");
        };
        assert_eq!(plan.original_text(), "请去门厅");
        assert_eq!(plan.steps[0].target.as_deref(), Some("loc-commons"));
    }

    #[test]
    fn compound_plan_keeps_conditional_steps_when_reporting_partial_execution() {
        let PlayerInput::Model(plan) =
            classify_archive("查看纸条，然后如果看见门就去门厅").unwrap()
        else {
            panic!("expected the whole request to go to the model");
        };
        assert_eq!(plan.conditions, ["如果看见门就去门厅"]);
        assert_eq!(plan.steps.len(), 2);
        let result = json!({"execution": {"step_results": [
            {"step_id": plan.steps[0].step_id, "status": "accepted"}
        ]}});
        let summary = plan.execution_summary(Some(&result));
        assert_eq!(summary["partial_failure"], true);
        assert_eq!(summary["requested_plan_complete"], false);
        assert_eq!(
            summary["unfinished_steps"][0]["step_id"],
            plan.steps[1].step_id
        );
        assert_eq!(summary["unfinished_steps"][0]["status"], "not_attempted");
        assert_eq!(
            summary["unfinished_steps"][0]["condition"],
            plan.conditions[0]
        );
    }

    #[test]
    fn bounded_hint_preserves_actual_step_ids_for_unconditional_plan() {
        let PlayerInput::Model(plan) =
            classify_archive("去门厅，然后查看纸条，然后去阅览室").unwrap()
        else {
            panic!("expected model routing for the compound plan");
        };
        let hint = plan
            .action_intent
            .as_ref()
            .expect("unconditional typed hint");
        assert_eq!(hint.steps.len(), 3);
        for (index, step) in hint.steps.iter().enumerate() {
            assert_eq!(step.step_id, plan.steps[index].step_id);
            assert_eq!(Some(&step.action), plan.steps[index].action.as_ref());
            let expected = if index == 0 {
                Vec::new()
            } else {
                vec![plan.steps[index - 1].step_id.clone()]
            };
            assert_eq!(step.depends_on, expected);
        }
    }

    #[test]
    fn mixed_plan_does_not_skip_unresolved_or_conditional_predecessors() {
        for (input, prefix_len, barrier_index, conditional) in [
            ("观察天气，然后去门厅，然后查看纸条", 0, 0, false),
            ("去门厅，然后观察天气，然后查看纸条", 1, 1, false),
            ("去门厅，然后去不存在的地点，然后查看纸条", 1, 1, false),
            ("如果下雪就去阅览室，然后去门厅，然后查看纸条", 0, 0, true),
            ("去门厅，然后如果下雪就去阅览室，然后查看纸条", 1, 1, true),
            ("去门厅，然后查看纸条，然后观察天气", 2, 2, false),
        ] {
            let PlayerInput::Model(plan) = classify_archive(input).unwrap() else {
                panic!("expected model routing for {input}");
            };
            assert_eq!(plan.original_text(), input);
            assert_eq!(plan.steps.len(), 3, "{input}");
            assert_eq!(
                plan.steps
                    .iter()
                    .map(|step| step.text.as_str())
                    .collect::<Vec<_>>(),
                input.split("，然后").collect::<Vec<_>>(),
                "{input}"
            );
            let barrier = &plan.steps[barrier_index];
            assert_eq!(barrier.condition.is_some(), conditional, "{input}");
            assert_eq!(barrier.action.is_some(), conditional, "{input}");
            if conditional {
                assert_eq!(plan.conditions, [barrier.text.clone()]);
            } else {
                assert!(plan.conditions.is_empty(), "{input}");
            }
            if barrier_index < 2 {
                assert!(plan.steps[2].action.is_some(), "{input}");
            }
            if prefix_len == 0 {
                assert!(plan.action_intent.is_none(), "{input}");
            } else {
                let hint = plan.action_intent.as_ref().expect("typed prefix");
                assert_eq!(hint.steps.len(), prefix_len, "{input}");
                for (index, step) in hint.steps.iter().enumerate() {
                    assert_eq!(step.step_id, plan.steps[index].step_id, "{input}");
                    assert_eq!(Some(&step.action), plan.steps[index].action.as_ref());
                    let expected = if index == 0 {
                        Vec::new()
                    } else {
                        vec![hint.steps[index - 1].step_id.clone()]
                    };
                    assert_eq!(step.depends_on, expected, "{input}");
                }
            }
            let summary = plan.execution_summary(None);
            assert_eq!(summary["requested_plan_complete"], false);
            assert_eq!(summary["completed_steps"], json!([]));
            assert_eq!(summary["unfinished_steps"].as_array().unwrap().len(), 3);
        }
    }

    #[test]
    fn input_limit_counts_utf8_bytes_before_dispatch() {
        for text in [String::new(), "é".repeat(2049)] {
            assert!(
                matches!(classify_archive(&text), Err(error) if error.code() == "LIMIT_REACHED")
            );
        }
        assert!(matches!(
            classify_archive(&"é".repeat(2048)).unwrap(),
            PlayerInput::Model(_)
        ));
    }
}
