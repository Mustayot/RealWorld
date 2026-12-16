//! Select and validate product world fixtures and derive their packs and public material.

#[derive(serde::Serialize)]
pub(crate) struct RoleOption<'a> {
    pub(crate) id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) role: &'a str,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum EditionChoice {
    Select(usize),
    Back,
    Cancel,
}

mod archive;
pub(crate) mod edition;
mod reviewed;
use reviewed::ReviewedWorld;
pub(crate) use reviewed::creator;
#[cfg(test)]
mod reviewed_source;
mod seed;
mod snowbound_inn;

pub use archive::{
    ARCHIVE_CABINET_ID, ARCHIVE_KEY_ID, ARCHIVE_UNLOCK_AFFORDANCE, ARCHIVE_WORLD_ID,
    PRODUCT_LOCATION_IDS, PRODUCT_NPC_IDS, PRODUCT_WORLD_ID, SEALED_RECORD_ID,
};
pub(crate) use archive::{ARCHIVE_PAPER_ID, ARCHIVE_PAPER_INSPECTION};
pub use seed::{ProductSeedSummary, seed_open_runtime};
pub use snowbound_inn::{MOUNTAIN_INN_WORLD_ID, SNOWBOUND_INN_WORLD_ID};

use crate::{
    Error, OpenAcceptedEvent, OpenRuntime, ResearchWorldPack, Result, WorldPackSnapshot, WorldRule,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub static PRODUCT_WORLD_IDS: &[&str] = &[PRODUCT_WORLD_ID, MOUNTAIN_INN_WORLD_ID];
pub const PRODUCT_SEED_MODE: &str = "SEED/NOT_LIVE";
pub const PRODUCT_UNSUPPORTED: &[&str] = &[
    "OPEN_BLOCKED: cabinet registration authorization and archive record access",
    "UNSUPPORTED: authority-level location checks for cabinet unlock",
];

const SEED_ACTOR: &str = "product-seed";

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    test,
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
struct ObjectSpec {
    id: &'static str,
    kind: &'static str,
    name: &'static str,
    profile: &'static str,
    seed_profile: &'static str,
    entity_rule_text: Option<&'static str>,
    location: Option<&'static str>,
    initial_owner: Option<&'static str>,
    owner_rule_text: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    test,
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
struct EnvironmentSpec {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    initial_state: &'static str,
    change_rule: &'static str,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    test,
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
struct ConflictSpec {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    sides: &'static str,
    stakes: &'static str,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    test,
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
struct SemanticRuleSpec {
    id: &'static str,
    text: &'static str,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    test,
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
struct AffordanceSpec {
    target_id: &'static str,
    affordance_id: &'static str,
    text: &'static str,
    owner: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    test,
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
struct InitialFactSpec {
    key: &'static str,
    source_ref: &'static str,
    subject: &'static str,
    predicate: &'static str,
    object_kind: &'static str,
    object_value: &'static str,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    test,
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
struct AdditionalRuleSpec {
    rule_ref: &'static str,
    text: &'static str,
    owner: Option<&'static str>,
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(serde::Serialize))]
struct InteractionShortcut {
    target_id: &'static str,
    affordance_id: &'static str,
    phrases: &'static [&'static str],
}

#[cfg_attr(test, derive(serde::Serialize))]
struct PlayerVocabularySpec {
    location_aliases: &'static [(&'static str, &'static [&'static str])],
    investigations: &'static [InteractionShortcut],
    interactions: &'static [InteractionShortcut],
    transfer_items: &'static [(&'static str, &'static [&'static str])],
    transfer_recipients: &'static [&'static str],
}

#[cfg_attr(test, derive(serde::Serialize))]
struct WorldDefinition {
    world_id: &'static str,
    revision: &'static str,
    seed_actor: &'static str,
    seed_ref: &'static str,
    seed_mode: &'static str,
    npc_ids: &'static [&'static str],
    location_ids: &'static [&'static str],
    locations: &'static [(&'static str, &'static str, &'static str)],
    routes: &'static [(&'static str, &'static str)],
    actors: &'static [(&'static str, &'static str, &'static str, &'static str)],
    profiles: &'static [(
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    )],
    objects: &'static [ObjectSpec],
    environments: &'static [EnvironmentSpec],
    conflicts: &'static [ConflictSpec],
    semantic_rules: &'static [SemanticRuleSpec],
    affordances: &'static [AffordanceSpec],
    affordance_rule_order: &'static [(&'static str, &'static str)],
    initial_facts: &'static [InitialFactSpec],
    entity_rule_ids: &'static [&'static str],
    additional_rules: &'static [AdditionalRuleSpec],
    extended_material: bool,
    player_vocabulary: PlayerVocabularySpec,
}

static WORLD_DEFINITIONS: &[&WorldDefinition] = &[&archive::DEFINITION, &snowbound_inn::DEFINITION];

/// Use the same destination key at admission and lookup. This applies to
/// provisional move hints only; the original utterance remains untouched.
fn location_term(text: &str) -> &str {
    text.trim().trim_end_matches(['。', '！', '!'])
}

/// Read-only names and supported input shortcuts for one selected product world.
#[derive(Clone, Copy)]
pub(crate) struct PlayerVocabulary<'a> {
    definition: &'a Definition,
    offline_reviewed_transfer: bool,
    witnessed_received_item: Option<&'a str>,
    offline_held_archive_paper: bool,
}

impl<'a> PlayerVocabulary<'a> {
    #[cfg(test)]
    pub(crate) fn location_names(self) -> impl Iterator<Item = &'a str> {
        let names: Vec<_> = match self.definition {
            Definition::Builtin(d) => d.locations.iter().map(|&(_, name, _)| name).collect(),
            Definition::Reviewed(w) => w.locations.iter().map(|l| l.name.as_str()).collect(),
        };
        names.into_iter()
    }

    pub(crate) fn location_name(self, id: &str) -> Option<&'a str> {
        match self.definition {
            Definition::Builtin(d) => d
                .locations
                .iter()
                .find_map(|&(key, name, _)| (key == id).then_some(name)),
            Definition::Reviewed(w) => w
                .locations
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.name.as_str()),
        }
    }

    /// Only public names and the occupied role's own original unit labels.
    /// A later delivery does not reveal another role's private description.
    pub(crate) fn item_name(self, id: &str) -> Option<&'a str> {
        match self.definition {
            Definition::Builtin(d) => d.objects.iter().find(|o| o.id == id).map(|o| o.name),
            Definition::Reviewed(w) => w
                .units()
                .iter()
                .find(|u| u.id == id && u.owner == "player")
                .map(|u| u.description.as_str()),
        }
    }

    pub(crate) fn actor_name(self, id: &str) -> Option<&'a str> {
        match self.definition {
            Definition::Builtin(d) => d
                .actors
                .iter()
                .find_map(|&(key, name, _, _)| (key == id).then_some(name)),
            Definition::Reviewed(w) => w
                .actors
                .iter()
                .find(|a| a.id == id)
                .map(|a| a.name.as_str()),
        }
    }

    /// The occupation carried by the public cast, never the private profile.
    pub(crate) fn public_actor_role(self, id: &str) -> Option<&'a str> {
        match self.definition {
            Definition::Builtin(d) => d
                .actors
                .iter()
                .find_map(|&(key, _, role, _)| (key == id).then_some(role)),
            Definition::Reviewed(w) => w
                .actors
                .iter()
                .find(|a| a.id == id)
                .map(|a| a.role.as_str()),
        }
    }

    pub(crate) fn location_id(self, text: &str) -> Option<&'a str> {
        let text = location_term(text);
        match self.definition {
            Definition::Builtin(d) => d
                .locations
                .iter()
                .find_map(|&(id, name, _)| (text == id || text == name).then_some(id))
                .or_else(|| {
                    d.player_vocabulary
                        .location_aliases
                        .iter()
                        .find_map(|&(id, aliases)| aliases.contains(&text).then_some(id))
                }),
            Definition::Reviewed(w) => w
                .locations
                .iter()
                .find(|l| {
                    l.id == text
                        || location_term(&l.name) == text
                        || l.aliases.iter().any(|alias| location_term(alias) == text)
                })
                .map(|l| l.id.as_str()),
        }
    }

    fn shortcuts(self) -> Option<&'static PlayerVocabularySpec> {
        match self.definition {
            Definition::Builtin(d) => Some(&d.player_vocabulary),
            Definition::Reviewed(_) => None,
        }
    }

    pub(crate) fn investigation(self, text: &str) -> Option<(&'static str, &'static str)> {
        let shortcuts = self.shortcuts()?.investigations;
        if self.offline_held_archive_paper && self.item_name(ARCHIVE_PAPER_ID) == Some(text) {
            return shortcuts.iter().find_map(|entry| {
                (entry.target_id == ARCHIVE_PAPER_ID
                    && entry.affordance_id == ARCHIVE_PAPER_INSPECTION)
                    .then_some((entry.target_id, entry.affordance_id))
            });
        }
        find_interaction(shortcuts, text)
    }

    pub(crate) fn with_offline_held_archive_paper(mut self) -> Self {
        self.offline_held_archive_paper = true;
        self
    }

    pub(crate) fn interaction(self, text: &str) -> Option<(&'static str, &'static str)> {
        find_interaction(self.shortcuts()?.interactions, text)
    }

    pub(crate) fn reviewed_transfer_match(self, input: &str) -> Option<(&'a str, &'a str)> {
        let input = input.trim();
        let input = input.strip_prefix("请").unwrap_or(input);
        let (item, recipient) = input.split_once("交给")?;
        self.reviewed_transfer(item, recipient)
    }

    pub(crate) fn reviewed_transfer_label(self, input: &str) -> Option<&str> {
        let Definition::Reviewed(_) = self.definition else {
            return None;
        };
        let input = input.trim();
        let input = input.strip_prefix("请").unwrap_or(input);
        let (item, target) = input.split_once("交给")?;
        let label = item.trim().strip_prefix('把')?.trim();
        (!label.is_empty() && !target.trim().is_empty()).then_some(label)
    }

    pub(crate) fn with_offline_reviewed_transfer(mut self, received: Option<&'a str>) -> Self {
        self.offline_reviewed_transfer = true;
        self.witnessed_received_item = received;
        self
    }

    fn reviewed_transfer(self, item: &str, recipient: &str) -> Option<(&'a str, &'a str)> {
        let Definition::Reviewed(world) = self.definition else {
            return None;
        };
        let item = item.trim().strip_prefix('把')?.trim();
        // Only original labels available to the occupied role, plus the exact
        // identifier it already sees on a witnessed item in its own custody.
        // Receipt-based input never reads another role's original unit label.
        let mut items = world
            .units()
            .iter()
            .filter(|unit| unit.owner == "player" && unit.description == item)
            .map(|unit| unit.id.as_str())
            .chain(self.witnessed_received_item.filter(|id| *id == item));
        let unit = items.next()?;
        if items.next().is_some() {
            return None;
        }
        // Display names only; a namesake is not an identity or a target.
        let mut people = world.actors.iter().filter(|a| a.name == recipient.trim());
        let person = people.next()?;
        if person.id == "player" || people.next().is_some() {
            return None;
        }
        Some((unit, &person.id))
    }

    pub(crate) fn transfer(self, item: &str, recipient: &str) -> Option<(&'a str, &'a str)> {
        if self.offline_reviewed_transfer {
            return self.reviewed_transfer(item, recipient);
        }
        let item = item.trim();
        let item = item.strip_prefix('把').unwrap_or(item);
        let item = self
            .shortcuts()?
            .transfer_items
            .iter()
            .find_map(|&(id, phrases)| {
                phrases.iter().any(|phrase| item == *phrase).then_some(id)
            })?;
        let recipient = self
            .shortcuts()?
            .transfer_recipients
            .iter()
            .copied()
            .find(|id| {
                recipient.trim() == *id
                    || self
                        .actor_name(id)
                        .is_some_and(|name| recipient.trim() == name)
            })?;
        Some((item, recipient))
    }
}

fn find_interaction(
    shortcuts: &[InteractionShortcut],
    text: &str,
) -> Option<(&'static str, &'static str)> {
    // Match in definition order to preserve the precedence of existing phrases.
    shortcuts.iter().find_map(|shortcut| {
        shortcut
            .phrases
            .iter()
            .any(|phrase| text == *phrase)
            .then_some((shortcut.target_id, shortcut.affordance_id))
    })
}

enum Definition {
    Builtin(&'static WorldDefinition),
    Reviewed(Box<ReviewedWorld>),
}

pub struct ProductWorldFixture {
    definition: Definition,
    research_pack: ResearchWorldPack,
}

impl ProductWorldFixture {
    pub fn new() -> Result<Self> {
        Self::for_world_id(PRODUCT_WORLD_ID)
    }

    /// Select a product fixture by its stable world identifier.
    pub fn for_world_id(world_id: &str) -> Result<Self> {
        let definition = WORLD_DEFINITIONS
            .iter()
            .copied()
            .find(|definition| definition.world_id == world_id)
            .ok_or_else(|| Error::new("UNKNOWN_PRODUCT_WORLD"))?;
        let research_pack = build_research_pack(definition)?;
        let fixture = Self {
            definition: Definition::Builtin(definition),
            research_pack,
        };
        fixture.validate()?;
        Ok(fixture)
    }

    /// Alias for callers that prefer constructor-style naming.
    pub fn new_for_world_id(world_id: &str) -> Result<Self> {
        Self::for_world_id(world_id)
    }

    pub fn world_id(&self) -> &str {
        &self.research_pack.pack.world_id
    }

    #[cfg(test)]
    fn builtin(&self) -> &'static WorldDefinition {
        let Definition::Builtin(d) = self.definition else {
            panic!("expected built-in data")
        };
        d
    }

    pub(crate) fn player_vocabulary(&self) -> PlayerVocabulary<'_> {
        PlayerVocabulary {
            definition: &self.definition,
            offline_reviewed_transfer: false,
            witnessed_received_item: None,
            offline_held_archive_paper: false,
        }
    }

    pub fn npc_ids(&self) -> Vec<&str> {
        self.research_pack
            .npc_ids
            .iter()
            .map(String::as_str)
            .collect()
    }

    pub fn location_ids(&self) -> Vec<&str> {
        self.research_pack
            .location_ids
            .iter()
            .map(String::as_str)
            .collect()
    }

    pub fn routes(&self) -> Vec<(&str, &str)> {
        match &self.definition {
            Definition::Builtin(d) => d.routes.to_vec(),
            Definition::Reviewed(w) => w
                .routes
                .iter()
                .map(|(from, to)| (from.as_str(), to.as_str()))
                .collect(),
        }
    }

    pub fn is_actor(&self, id: &str) -> bool {
        id == "player" || self.research_pack.npc_ids.iter().any(|a| a == id)
    }

    /// Callers must already be operating under the matching actor context.
    pub fn npc_profile(&self, actor_id: &str) -> Option<Value> {
        match &self.definition {
            Definition::Builtin(d) => profile_for_definition(d, actor_id),
            Definition::Reviewed(w) => w.profile(actor_id),
        }
    }

    pub fn public_material(&self) -> Value {
        match &self.definition {
            Definition::Builtin(d) => public_material_for(d),
            Definition::Reviewed(w) => w.public_material(),
        }
    }

    pub(crate) fn unsupported(&self) -> &'static [&'static str] {
        match &self.definition {
            Definition::Builtin(_) => PRODUCT_UNSUPPORTED,
            Definition::Reviewed(_) => {
                &["UNSUPPORTED: source extraction and semantic verification"]
            }
        }
    }

    pub fn is_seed_event(&self, event: &OpenAcceptedEvent) -> bool {
        event.world_id == self.world_id()
            && event
                .normalized_changes
                .iter()
                .any(|change| change.op_key.starts_with("product-seed-"))
    }

    pub fn open_pack(&self) -> &WorldPackSnapshot {
        &self.research_pack.pack
    }

    pub fn research_pack(&self) -> &ResearchWorldPack {
        &self.research_pack
    }

    pub fn validate(&self) -> Result<()> {
        let definition = match &self.definition {
            Definition::Reviewed(_) => return self.research_pack.validate_for_ledger(),
            Definition::Builtin(d) => *d,
        };
        self.research_pack.validate()?;
        let mut ids = BTreeSet::new();
        let unique_ids = definition
            .location_ids
            .iter()
            .copied()
            .chain(definition.actors.iter().map(|(id, _, _, _)| *id))
            .chain(definition.objects.iter().map(|object| object.id))
            .chain(
                definition
                    .environments
                    .iter()
                    .map(|environment| environment.id),
            )
            .all(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
                    && ids.insert(id)
            });
        let mut location_terms = BTreeSet::new();
        let valid_location_terms = definition.locations.iter().all(|&(id, name, _)| {
            definition.location_ids.contains(&id)
                && !name.is_empty()
                && location_terms.insert(id)
                && location_terms.insert(name)
        }) && definition.player_vocabulary.location_aliases.iter().all(
            |&(id, aliases)| {
                definition.location_ids.contains(&id)
                    && aliases
                        .iter()
                        .all(|alias| !alias.is_empty() && location_terms.insert(alias))
            },
        );
        let valid_actor_shape = definition.actors.len() == definition.npc_ids.len() + 1
            && definition
                .actors
                .iter()
                .any(|(id, _, _, _)| *id == "player")
            && definition.npc_ids.iter().all(|id| {
                definition
                    .actors
                    .iter()
                    .any(|(actor_id, _, _, _)| actor_id == id)
            });
        let valid_positions = definition
            .actors
            .iter()
            .all(|(_, _, _, location)| definition.location_ids.contains(location));
        let valid_routes = definition.routes.iter().all(|&(from, to)| {
            from != to
                && definition.location_ids.contains(&from)
                && definition.location_ids.contains(&to)
                && definition.routes.contains(&(to, from))
        });
        let valid_object_locations = definition.objects.iter().all(|object| {
            object
                .location
                .is_none_or(|location| definition.location_ids.contains(&location))
        });
        let valid_owners = definition.objects.iter().all(|object| {
            object.initial_owner.is_none_or(|owner| {
                owner == "player" || definition.npc_ids.iter().any(|actor_id| *actor_id == owner)
            })
        });
        let profile_ids: BTreeSet<&str> = definition
            .profiles
            .iter()
            .map(|(id, _, _, _, _)| *id)
            .collect();
        let npc_ids: BTreeSet<&str> = definition.npc_ids.iter().copied().collect();
        let valid_profiles = profile_ids == npc_ids;
        let known_ids = ids.clone();
        let valid_facts = definition.initial_facts.iter().all(|fact| {
            (fact.object_kind == "ref" || fact.object_kind == "text")
                && !fact.source_ref.is_empty()
                && known_ids.contains(fact.subject)
                && (fact.object_kind == "text" || known_ids.contains(fact.object_value))
        });
        let valid_affordances = definition
            .affordances
            .iter()
            .all(|affordance| known_ids.contains(affordance.target_id));
        let mut refs = BTreeSet::new();
        let unique_rules = self
            .open_pack()
            .rules
            .iter()
            .all(|rule| refs.insert(rule.rule_ref.as_str()));
        let valid_owner_rules = definition.objects.iter().all(|object| {
            object.initial_owner.is_none_or(|_| {
                let prefix = format!("owner:{}:", object.id);
                refs.iter()
                    .filter(|reference| reference.starts_with(&prefix))
                    .count()
                    == 1
            })
        });
        let valid_fact_sources = definition
            .initial_facts
            .iter()
            .all(|fact| refs.contains(fact.source_ref));
        if self.open_pack().world_id != definition.world_id
            || !valid_actor_shape
            || !valid_location_terms
            || definition.locations.len() != definition.location_ids.len()
            || !unique_ids
            || !valid_positions
            || !valid_routes
            || !valid_object_locations
            || !valid_owners
            || !valid_profiles
            || !valid_facts
            || !valid_affordances
            || !unique_rules
            || !valid_owner_rules
            || !valid_fact_sources
        {
            return Err(Error::new("INVALID_PRODUCT_FIXTURE"));
        }
        Ok(())
    }

    pub(crate) fn check_runtime(&self, runtime: &OpenRuntime) -> Result<crate::OpenProjection> {
        let projection = runtime.projection()?;
        self.check_projection(&projection)?;
        Ok(projection)
    }

    pub(crate) fn check_projection(&self, projection: &crate::OpenProjection) -> Result<()> {
        if projection.world_id != self.world_id()
            || projection.pack_digest != self.open_pack().digest
        {
            return Err(Error::new("INVALID_PRODUCT_FIXTURE"));
        }
        Ok(())
    }
}

pub fn available_product_world_ids() -> &'static [&'static str] {
    PRODUCT_WORLD_IDS
}

pub fn fixture_for_world_id(world_id: &str) -> Result<ProductWorldFixture> {
    ProductWorldFixture::for_world_id(world_id)
}

fn build_research_pack(definition: &'static WorldDefinition) -> Result<ResearchWorldPack> {
    let mut rules = vec![scoped_rule(
        definition.seed_actor,
        definition.seed_ref,
        definition.seed_mode,
    )];
    for &(id, name, description) in definition.locations {
        rules.push(WorldRule::public(
            format!("entity:location:{id}"),
            format!("{name}。{description}"),
        ));
    }
    for &(from, to) in definition.routes {
        rules.push(WorldRule::public(
            format!("route:{from}:{to}"),
            format!("{from} 可通往 {to}。"),
        ));
    }
    for &(id, name, role, location) in definition.actors {
        rules.push(WorldRule::public(
            format!("entity:actor:{id}"),
            format!("{name}（{role}）"),
        ));
        rules.push(scoped_rule(
            id,
            format!("position:{id}:{location}"),
            "SEED/NOT_LIVE 初始位置。当前位置以持久收据为准。",
        ));
    }
    for &(actor, goal, knowledge, disposition, secret) in definition.profiles {
        for (field, text) in [
            ("product-goal", goal),
            ("private-knowledge", knowledge),
            ("disposition", disposition),
        ] {
            rules.push(scoped_rule(actor, format!("private:{actor}:{field}"), text));
        }
        if !secret.is_empty() {
            rules.push(scoped_rule(
                actor,
                format!("private:{actor}:secret"),
                secret,
            ));
        }
    }
    for object in definition.objects {
        if object.kind == "resource" {
            rules.push(WorldRule::public(
                format!("resource:{}", object.id),
                format!("{}；{}", object.name, object.profile),
            ));
        }
        if let Some(owner) = object.initial_owner {
            let text = object
                .owner_rule_text
                .unwrap_or("SEED/NOT_LIVE 初始登记保管；交接必须有依据。");
            rules.push(scoped_rule(
                owner,
                format!("owner:{}:{}", object.id, owner),
                text,
            ));
        }
    }
    for object_id in definition.entity_rule_ids {
        if let Some(object) = definition
            .objects
            .iter()
            .find(|object| object.id == *object_id)
            && let Some(text) = object.entity_rule_text
        {
            append_scoped_rule(
                &mut rules,
                Some(definition.seed_actor),
                format!("entity:{}:{}", object.kind, object.id),
                text,
            );
        }
    }
    for environment in definition.environments {
        rules.push(WorldRule::public(
            format!("environment:{}", environment.id),
            format!(
                "{}：{} 初始状态为“{}”。{}",
                environment.name,
                environment.description,
                environment.initial_state,
                environment.change_rule
            ),
        ));
    }
    for conflict in definition.conflicts {
        rules.push(WorldRule::public(
            format!("conflict:{}", conflict.id),
            format!(
                "{}：{} 参与方：{}；赌注：{}。",
                conflict.title, conflict.description, conflict.sides, conflict.stakes
            ),
        ));
    }
    for semantic_rule in definition.semantic_rules {
        rules.push(WorldRule::public(
            format!("semantic:{}", semantic_rule.id),
            semantic_rule.text,
        ));
    }
    for rule in definition.additional_rules {
        append_scoped_rule(&mut rules, rule.owner, rule.rule_ref, rule.text);
    }
    for &(target_id, affordance_id) in definition.affordance_rule_order {
        if let Some(affordance) = definition.affordances.iter().find(|affordance| {
            affordance.target_id == target_id && affordance.affordance_id == affordance_id
        }) {
            append_scoped_rule(
                &mut rules,
                affordance.owner,
                format!("affordance:{target_id}:{affordance_id}"),
                affordance.text,
            );
        }
    }
    let pack = WorldPackSnapshot::new(definition.world_id, definition.revision, rules)?;
    Ok(ResearchWorldPack::from_pack(
        pack,
        definition.npc_ids.iter().copied(),
        definition.location_ids.iter().copied(),
    ))
}

fn append_scoped_rule(
    rules: &mut Vec<WorldRule>,
    owner: Option<&str>,
    rule_ref: impl Into<String>,
    text: &str,
) {
    let rule = match owner {
        Some(owner) => scoped_rule(owner, rule_ref, text),
        None => WorldRule::public(rule_ref, text),
    };
    rules.push(rule);
}

fn scoped_rule(owner: &str, rule_ref: impl Into<String>, text: &str) -> WorldRule {
    WorldRule {
        rule_ref: rule_ref.into(),
        text: text.into(),
        access_scope: format!("private:{owner}"),
        formal_constraint: None,
    }
}

pub(crate) fn is_product_actor(id: &str) -> bool {
    id == "player" || PRODUCT_NPC_IDS.contains(&id)
}

/// The profile is private actor material.  Callers must already be operating
/// under the matching actor context; the product entry point never includes a
/// different NPC's profile in another actor's decision request.
pub(crate) fn npc_profile(actor_id: &str) -> Option<Value> {
    profile_for_definition(&archive::DEFINITION, actor_id)
}

pub(crate) fn public_material() -> Value {
    public_material_for(&archive::DEFINITION)
}

pub fn is_product_seed_event(event: &OpenAcceptedEvent) -> bool {
    event.world_id == archive::DEFINITION.world_id
        && event
            .normalized_changes
            .iter()
            .any(|change| change.op_key.starts_with("product-seed-"))
}

fn profile_for_definition(definition: &WorldDefinition, actor_id: &str) -> Option<Value> {
    definition
        .profiles
        .iter()
        .find(|(id, _, _, _, _)| *id == actor_id)
        .map(|(_, goal, knowledge, disposition, _)| {
            json!({
                "initial_goal": goal,
                "initial_knowledge": knowledge,
                "disposition": disposition,
            })
        })
}

fn public_material_for(definition: &WorldDefinition) -> Value {
    let locations: Vec<Value> = definition
        .locations
        .iter()
        .map(|(id, name, description)| json!({"id": id, "name": name, "description": description}))
        .collect();
    let actors: Vec<Value> = definition
        .actors
        .iter()
        .map(|(id, name, role, _)| json!({"id": id, "name": name, "role": role}))
        .collect();
    let routes: Vec<Value> = definition
        .routes
        .iter()
        .map(|(from, to)| json!({"from": from, "to": to}))
        .collect();
    let objects: Vec<Value> = definition
        .objects
        .iter()
        .map(|object| json!({"id": object.id, "kind": object.kind, "name": object.name}))
        .collect();
    let affordances: Vec<Value> = definition
        .affordances
        .iter()
        .map(|affordance| {
            json!({
                "target_id": affordance.target_id,
                "affordance_id": affordance.affordance_id,
            })
        })
        .collect();
    let mut material = json!({
        "locations": locations,
        "actors": actors,
        "routes": routes,
        "objects": objects,
        "affordances": affordances,
    });
    if definition.extended_material {
        material["world_id"] = json!(definition.world_id);
        material["resources"] = json!(
            definition
                .objects
                .iter()
                .filter(|object| object.kind == "resource")
                .map(|object| {
                    json!({
                        "id": object.id,
                        "name": object.name,
                        "description": object.profile,
                        "location": object.location,
                        "mutable": true,
                    })
                })
                .collect::<Vec<_>>()
        );
        material["environment"] = json!(
            definition
                .environments
                .iter()
                .map(|environment| {
                    json!({
                        "id": environment.id,
                        "name": environment.name,
                        "description": environment.description,
                        "initial_state": environment.initial_state,
                        "change_rule": environment.change_rule,
                        "mutable": true,
                    })
                })
                .collect::<Vec<_>>()
        );
        material["conflicts"] = json!(
            definition
                .conflicts
                .iter()
                .map(|conflict| {
                    json!({
                        "id": conflict.id,
                        "title": conflict.title,
                        "description": conflict.description,
                        "sides": conflict.sides,
                        "stakes": conflict.stakes,
                    })
                })
                .collect::<Vec<_>>()
        );
        material["semantic_rules"] = json!(
            definition
                .semantic_rules
                .iter()
                .map(|rule| json!({"id": rule.id, "text": rule.text}))
                .collect::<Vec<_>>()
        );
    }
    material
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_id_selects_a_distinct_snowbound_inn_fixture() {
        let archive = ProductWorldFixture::new().unwrap();
        let inn = ProductWorldFixture::for_world_id(MOUNTAIN_INN_WORLD_ID).unwrap();

        assert_eq!(archive.world_id(), PRODUCT_WORLD_ID);
        assert_eq!(inn.world_id(), MOUNTAIN_INN_WORLD_ID);
        assert_ne!(archive.open_pack().digest, inn.open_pack().digest);
        assert!(available_product_world_ids().contains(&MOUNTAIN_INN_WORLD_ID));
        assert_eq!(
            fixture_for_world_id(MOUNTAIN_INN_WORLD_ID)
                .unwrap()
                .world_id(),
            MOUNTAIN_INN_WORLD_ID
        );

        let material = inn.public_material();
        assert!(
            material["actors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|actor| actor["name"] == "裴照" && actor["role"] == "旅店掌柜")
        );
        assert!(material["resources"].as_array().unwrap().len() >= 4);
        assert!(material["environment"].as_array().unwrap().len() >= 3);
        assert!(material["conflicts"].as_array().unwrap().len() >= 2);
        assert!(material["semantic_rules"].as_array().unwrap().len() >= 3);
        assert!(inn.open_pack().rules.iter().any(
            |rule| rule.rule_ref.starts_with("private:") && rule.rule_ref.ends_with(":secret")
        ));
        assert!(
            inn.open_pack()
                .rules
                .iter()
                .any(|rule| rule.rule_ref.starts_with("conflict:"))
        );
    }

    #[test]
    fn every_registered_fixture_passes_data_validation() {
        for world_id in available_product_world_ids() {
            let fixture = ProductWorldFixture::for_world_id(world_id).unwrap();
            fixture.validate().unwrap();
            assert_eq!(fixture.research_pack().npc_ids.len(), 5);
            assert_eq!(fixture.research_pack().location_ids.len(), 3);
        }

        let error = match ProductWorldFixture::for_world_id("missing-product-world") {
            Ok(_) => panic!("unknown world id unexpectedly selected a fixture"),
            Err(error) => error,
        };
        assert_eq!(error.code(), "UNKNOWN_PRODUCT_WORLD");
    }

    #[test]
    fn snowbound_fixture_seeds_and_reads_through_the_generic_product_view() {
        let fixture = ProductWorldFixture::for_world_id(MOUNTAIN_INN_WORLD_ID).unwrap();
        let mut runtime =
            OpenRuntime::new_in_memory_with_branch(fixture.open_pack().clone(), "branch-snowbound")
                .unwrap();

        let summary = seed_open_runtime(&mut runtime, &fixture).unwrap();
        assert_eq!(summary.world_id, MOUNTAIN_INN_WORLD_ID);
        assert_eq!(runtime.events().unwrap().len(), 7);

        let projection = runtime.projection().unwrap();
        assert!(projection.current_facts.values().any(|fact| {
            fact.predicate == "environment_state" && fact.object.value == "暴雪仍在增强"
        }));
        assert!(projection.current_facts.values().any(|fact| {
            fact.predicate == "ownership_transferred" && fact.subject_ref == "coal-sack"
        }));

        let player = crate::product_view::read_product_player(&runtime, &fixture).unwrap();
        assert_eq!(player.location_id.as_deref(), Some("loc-inn"));
        assert!(
            player
                .reachable_location_ids
                .contains(&"loc-snowpass".to_owned())
        );
        assert!(player.public_material["environment"].is_array());
    }
}
