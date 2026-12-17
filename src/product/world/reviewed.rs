//! Owned, reviewed origins. Neither authoring files nor aliases participate
//! in cold resolution: only the canonical copy bound to this save does.
use super::{
    Definition, PRODUCT_SEED_MODE, ProductWorldFixture, ResearchWorldPack, SEED_ACTOR,
    WorldPackSnapshot, WorldRule, scoped_rule,
};
use crate::{Error, Result, canonical_json, research_domain::PRODUCT_PACK_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};

mod casting;
mod history;
mod interpretation;
use casting::Casting;
pub(crate) use interpretation::creator;

const DOCUMENT: &str = "reviewed-world.json";
const MAX_BYTES: u64 = 65_536;
pub(super) const SEED_SOURCE: &str = "product:reviewed:SEED/NOT_LIVE";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReviewedWorld {
    schema_version: String,
    world_id: String,
    origin_ms: u64,
    source_sha256: String,
    pub(super) locations: Vec<Location>,
    pub(super) actors: Vec<Actor>,
    pub(super) routes: Vec<(String, String)>,
    material: Vec<Statement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<IndexedOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    casting: Option<Casting>,
    // Only populated by the trusted binder. Save the original logical IDs,
    // never export the runtime-addressed copy as a new authored document.
    #[serde(skip)]
    bound_origin: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexedOrigin {
    entry_id: String,
    review_sha256: String,
    evidence: Vec<Provenance>,
    units: Vec<Unit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    history_coverage: Vec<history::Coverage>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Provenance {
    assertion: String,
    slot: String,
    line: usize,
    revealed_ms: u64,
    learned_ms: Option<u64>,
    via: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Unit {
    pub(super) id: String,
    pub(super) description: String,
    pub(super) owner: String,
    basis: String,
    deadline: Option<Deadline>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Deadline {
    law: String,
    through_ms: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Location {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) aliases: Vec<String>,
    pub(super) description: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Actor {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) role: String,
    pub(super) location: String,
    profile: Option<Profile>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    goal: String,
    knowledge: String,
    disposition: String,
    secret: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Statement {
    id: String,
    kind: String,
    text: String,
    scope: String,
    effective_ms: u64,
    attributed_to: Option<String>,
}

fn invalid() -> Error {
    Error::new("INVALID_PRODUCT_FIXTURE")
}

fn valid_id(id: &str) -> bool {
    id.len() <= 48
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !matches!(id, SEED_ACTOR | "author" | "verifier" | "system")
        && !id.starts_with("entity-")
        && !id.starts_with("player-")
}

fn contains_text(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(text) => text.contains(needle),
        Value::Array(values) => values.iter().any(|v| contains_text(v, needle)),
        Value::Object(map) => map.values().any(|v| contains_text(v, needle)),
        _ => false,
    }
}

fn check_text(text: &str) -> Result<()> {
    if text.len() > 1024 {
        return Err(Error::new("LIMIT_REACHED"));
    }
    if text.is_empty() || text.trim() != text || text.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(())
}

fn digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl ReviewedWorld {
    pub(super) fn units(&self) -> &[Unit] {
        self.index.as_ref().map_or(&[], |index| &index.units)
    }

    fn validate_index(&self, index: &IndexedOrigin) -> Result<()> {
        if !valid_id(&index.entry_id)
            || !digest(&index.review_sha256)
            || index.evidence.len() != self.material.len()
        {
            return Err(invalid());
        }
        let mut slots = BTreeSet::new();
        for (p, m) in index.evidence.iter().zip(&self.material) {
            if p.assertion != m.id || !valid_id(&p.slot) || !slots.insert(&p.slot) || p.line == 0 {
                return Err(invalid());
            }
            match (&p.via, p.learned_ms) {
                (None, None) if m.scope == "hidden" => {}
                (Some(text), Some(time))
                    if m.scope != "hidden" && (m.effective_ms..=self.origin_ms).contains(&time) =>
                {
                    check_text(text)?
                }
                _ => return Err(invalid()),
            }
        }
        let mut bases = BTreeSet::new();
        for unit in &index.units {
            check_text(&unit.description)?;
            if !self.actors.iter().any(|a| a.id == unit.owner)
                || !bases.insert(&unit.basis)
                || !self.material.iter().any(|m| {
                    m.id == unit.basis
                        && m.kind == "fact"
                        && (m.scope == "public" || m.scope == format!("private:{}", unit.owner))
                })
                || unit.deadline.as_ref().is_some_and(|d| {
                    !self
                        .material
                        .iter()
                        .any(|m| m.id == d.law && m.kind == "law")
                })
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn canonical(&self) -> Result<Vec<u8>> {
        let document = serde_json::to_value(self).map_err(|_| invalid())?;
        let bytes = canonical_json(&document)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::new("LIMIT_REACHED"));
        }
        Ok(bytes)
    }

    fn validate(&self) -> Result<()> {
        match (self.schema_version.as_str(), &self.index, &self.casting) {
            ("realworld.reviewed-world/1", None, None) => {}
            ("realworld.reviewed-world/2", Some(index), None)
                if index.history_coverage.is_empty() =>
            {
                self.validate_index(index)?
            }
            ("realworld.reviewed-world/3", Some(index), Some(cast))
                if index.history_coverage.is_empty() =>
            {
                self.validate_index(index)?;
                self.validate_cast(cast)?;
            }
            ("realworld.reviewed-world/4", Some(index), Some(cast)) => {
                self.validate_index(index)?;
                self.validate_cast(cast)?;
                if index.history_coverage.is_empty() {
                    return Err(invalid());
                }
                history::validate(&index.history_coverage, &self.actors, self.origin_ms)?;
            }
            _ => return Err(invalid()),
        }
        if !self.world_id.starts_with("reviewed-")
            || !valid_id(&self.world_id)
            || self.world_id == "reviewed-"
            || !digest(&self.source_sha256)
        {
            return Err(invalid());
        }
        // OpenProposal accepts 32 changes. Each actor needs creation and activation.
        if self.locations.is_empty()
            || self.actors.len() < 2
            || self.locations.len() + 2 * self.actors.len() + self.units().len() > 32
            || self.material.len() > 32
            || self.routes.len() > 64
        {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let mut ids = BTreeSet::new();
        let mut terms = BTreeSet::new();
        for l in &self.locations {
            if !valid_id(&l.id) || l.id == "player" || !ids.insert(&l.id) {
                return Err(invalid());
            }
            check_text(&l.description)?;
            for term in [&l.id, &l.name].into_iter().chain(&l.aliases) {
                check_text(term)?;
                let key = super::location_term(term);
                if key.is_empty() || key.trim_end() != key || !terms.insert(key) {
                    return Err(invalid());
                }
            }
        }
        let place = |id: &str| self.locations.iter().any(|l| l.id == id);
        let mut edges = BTreeSet::new();
        for (from, to) in &self.routes {
            if !place(from) || !place(to) || from == to || !edges.insert((from, to)) {
                return Err(invalid());
            }
        }
        let actor = |id: &str| self.actors.iter().any(|a| a.id == id);
        if actor("player") != self.casting.is_none() {
            return Err(invalid());
        }
        for a in &self.actors {
            if !valid_id(&a.id)
                || !ids.insert(&a.id)
                || !place(&a.location)
                || a.profile.is_some() == (a.id == "player")
            {
                return Err(invalid());
            }
            check_text(&a.name)?;
            check_text(&a.role)?;
            if let Some(p) = &a.profile {
                for text in [&p.goal, &p.knowledge, &p.disposition]
                    .into_iter()
                    .chain(&p.secret)
                {
                    check_text(text)?;
                }
            }
        }
        for unit in self.units() {
            if !valid_id(&unit.id) || unit.id == "player" || !ids.insert(&unit.id) {
                return Err(invalid());
            }
        }
        for m in &self.material {
            if !valid_id(&m.id)
                || m.id == "player"
                || !ids.insert(&m.id)
                || !(matches!(m.kind.as_str(), "law" | "fact" | "rumor" | "unknown")
                    || self.index.is_some()
                        && matches!(m.kind.as_str(), "relationship" | "plan" | "belief"))
                || m.effective_ms > self.origin_ms
                || (m.scope != "public"
                    && !(self.index.is_some() && m.scope == "hidden")
                    && !m.scope.strip_prefix("private:").is_some_and(actor))
                || (m.kind == "rumor") != m.attributed_to.is_some()
                || m.attributed_to.as_deref().is_some_and(|id| !actor(id))
            {
                return Err(invalid());
            }
            check_text(&m.text)?;
        }
        Ok(())
    }

    pub(super) fn profile(&self, actor_id: &str) -> Option<Value> {
        let p = self
            .actors
            .iter()
            .find(|a| a.id == actor_id)?
            .profile
            .as_ref()?;
        Some(
            json!({"initial_goal": p.goal, "initial_knowledge": p.knowledge, "disposition": p.disposition}),
        )
    }

    pub(super) fn public_material(&self) -> Value {
        let actors: Vec<_> = self
            .actors
            .iter()
            .map(|a| json!({"id":a.id,"name":a.name,"role":a.role}))
            .collect();
        let routes: Vec<_> = self
            .routes
            .iter()
            .map(|(from, to)| json!({"from":from,"to":to}))
            .collect();
        let statements: Vec<_> = self
            .material
            .iter()
            .filter(|m| m.scope == "public")
            .collect();
        json!({"world_id": self.world_id, "locations":self.locations, "actors":actors,
          "routes": routes, "objects": [], "affordances": [], "material": statements})
    }

    // One 1 ms seed wait for the world, then one for each actor. This is
    // the clock at the first playable instant, inherited unchanged by forks.
    fn simulation_origin_ms(&self) -> u64 {
        self.actors.len() as u64 + 1
    }

    fn pack(&self) -> Result<ResearchWorldPack> {
        let revision = if let Some(bytes) = &self.bound_origin {
            format!(
                "reviewed-v3-{:x}",
                base16ct::HexDisplay(&Sha256::digest(bytes))
            )
        } else {
            self.validate()?;
            if self.casting.is_some() {
                return Err(invalid());
            }
            format!(
                "reviewed-v{}-{:x}",
                if self.index.is_some() { 2 } else { 1 },
                base16ct::HexDisplay(&Sha256::digest(self.canonical()?))
            )
        };
        let mut origin = format!(
            "origin_ms={}; source_sha256={}",
            self.origin_ms, self.source_sha256
        );
        if self.index.is_some() {
            origin.push_str(&format!(
                "; simulation_origin_ms={}; source time = origin_ms + (sim_time_ms - simulation_origin_ms)",
                self.simulation_origin_ms()
            ));
        }
        let mut rules = vec![
            scoped_rule(SEED_ACTOR, SEED_SOURCE, PRODUCT_SEED_MODE),
            WorldRule::public("reviewed:origin", origin),
        ];
        for l in &self.locations {
            rules.push(WorldRule::public(
                format!("entity:location:{}", l.id),
                format!("{}。{}", l.name, l.description),
            ));
        }
        for (from, to) in &self.routes {
            rules.push(WorldRule::public(
                format!("route:{from}:{to}"),
                format!("{from} -> {to}"),
            ));
        }
        for a in &self.actors {
            let id = &a.id;
            rules.push(WorldRule::public(
                format!("entity:actor:{id}"),
                format!("{}（{}）", a.name, a.role),
            ));
            rules.push(scoped_rule(
                id,
                format!("position:{id}:{}", a.location),
                PRODUCT_SEED_MODE,
            ));
            if id == "player" && self.casting.is_some() {
                rules.push(scoped_rule(id, "reviewed:inherited-context",
                    "Role history describes previous circumstances, not a choice, belief, obligation to comply or limit on attempts. Only the player's input supplies voluntary intent."));
            }
            if let Some(p) = &a.profile {
                for (field, text) in [
                    ("product-goal", &p.goal),
                    ("private-knowledge", &p.knowledge),
                    ("disposition", &p.disposition),
                ]
                .into_iter()
                .chain(p.secret.as_ref().map(|s| ("secret", s)))
                {
                    rules.push(scoped_rule(id, format!("private:{id}:{field}"), text));
                }
            }
        }
        for unit in self.units() {
            rules.push(scoped_rule(
                &unit.owner,
                format!("owner:{}:{}", unit.id, unit.owner),
                &format!("Initial custody from {}: {}", unit.basis, unit.description),
            ));
            if let Some(d) = &unit.deadline {
                // Only host admission sees this precision annotation. Actors get the
                // governing prose solely through its own reviewed knowledge scope.
                let elapsed = match d.through_ms.checked_sub(self.origin_ms) {
                    Some(delta) => delta
                        .checked_add(self.simulation_origin_ms())
                        .ok_or_else(|| Error::new("OVERFLOW"))?,
                    None => 0, // expired before the first playable instant
                };
                rules.push(scoped_rule(
                    SEED_ACTOR,
                    format!("custody-through:{}:{elapsed}", unit.id),
                    &d.law,
                ));
            }
        }
        for (i, m) in self.material.iter().enumerate() {
            let scope = if m.scope == "hidden" {
                format!("private:{SEED_ACTOR}")
            } else {
                m.scope.clone()
            };
            if let Some(index) = &self.index
                && let (Some(via), Some(time)) =
                    (&index.evidence[i].via, index.evidence[i].learned_ms)
            {
                rules.push(WorldRule {
                    rule_ref: format!("reviewed:learned:{}:at-ms:{time}", m.id),
                    text: via.clone(),
                    access_scope: scope.clone(),
                    formal_constraint: None,
                });
            }
            let mut key = format!(
                "reviewed:{}:{}:effective-ms:{}",
                m.kind, m.id, m.effective_ms
            );
            if let Some(speaker) = &m.attributed_to {
                key.push_str(&format!(":attributed-to:{speaker}"));
            }
            rules.push(WorldRule {
                rule_ref: key,
                text: m.text.clone(),
                access_scope: scope,
                formal_constraint: None,
            });
        }
        // Literal disclosure guard, not a semantic privacy classifier.
        let public = self.public_material();
        for r in &rules {
            if (r.rule_ref.ends_with(":secret") || r.rule_ref.starts_with("reviewed:"))
                && r.access_scope != "public"
                && (contains_text(&public, &r.text)
                    || rules.iter().any(|other| {
                        other.access_scope != r.access_scope && other.text.contains(&r.text)
                    }))
            {
                return Err(invalid());
            }
        }
        let pack = ResearchWorldPack {
            version: PRODUCT_PACK_VERSION.into(),
            pack: WorldPackSnapshot::new(&self.world_id, revision, rules)?,
            npc_ids: self
                .actors
                .iter()
                .filter(|a| a.id != "player")
                .map(|a| a.id.clone())
                .collect(),
            location_ids: self.locations.iter().map(|l| l.id.clone()).collect(),
        };
        pack.validate_for_ledger()?;
        Ok(pack)
    }
}

impl ReviewedWorld {
    fn read(path: &Path) -> Result<Self> {
        let mut input = Vec::new();
        File::open(path)
            .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut input))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if input.len() as u64 > MAX_BYTES {
            return Err(Error::new("LIMIT_REACHED"));
        }
        serde_json::from_slice(&input).map_err(|_| invalid())
    }
}

impl ProductWorldFixture {
    pub(crate) fn from_reviewed(path: &Path) -> Result<Self> {
        Self::compile_reviewed(ReviewedWorld::read(path)?)
    }

    fn compile_reviewed(mut world: ReviewedWorld) -> Result<Self> {
        let withheld_secret = world.bind_role()?;
        let research_pack = world.pack()?;
        if let Some(secret) = withheld_secret
            && (contains_text(&world.public_material(), &secret)
                || research_pack
                    .pack
                    .rules
                    .iter()
                    .any(|rule| rule.text.contains(&secret)))
        {
            return Err(invalid());
        }
        Ok(Self {
            definition: Definition::Reviewed(Box::new(world)),
            research_pack,
        })
    }

    pub(crate) fn resolve(root: &Path, world_id: &str, digest: &str) -> Result<Self> {
        let fixture = if world_id.starts_with("reviewed-") {
            Self::from_reviewed(&root.join(DOCUMENT))?
        } else {
            Self::for_world_id(world_id)?
        };
        if fixture.world_id() != world_id || fixture.open_pack().digest != digest {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        Ok(fixture)
    }

    pub(crate) fn save_origin(&self, root: &Path) -> Result<()> {
        if let Definition::Reviewed(world) = &self.definition {
            let origin = match &world.bound_origin {
                Some(bytes) => bytes,
                None => &world.canonical()?,
            };
            std::fs::write(root.join(DOCUMENT), origin).map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        OpenRuntime,
        product_world::{seed, seed_open_runtime},
    };

    fn example() -> ReviewedWorld {
        serde_json::from_str(include_str!("../../../docs/examples/reflection.json")).unwrap()
    }

    #[test]
    fn reviewed_seed_reopens_a_committed_prefix_and_ignores_display_names() {
        let root = std::env::temp_dir().join(format!(
            "reviewed-seed-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&root).unwrap();
        let world = example();
        let pack = world.pack().unwrap();
        assert!(pack.validate().is_err(), "not a frozen research pack");
        let mut reordered = pack.clone();
        reordered.location_ids.reverse();
        assert!(reordered.validate_for_ledger().is_err());
        let f = ProductWorldFixture {
            definition: Definition::Reviewed(Box::new(world)),
            research_pack: pack,
        };
        f.save_origin(&root).unwrap();
        let db = root.join("world.sqlite");
        let mut runtime = OpenRuntime::create(&db, f.open_pack().clone()).unwrap();
        seed::commit_first_reviewed(&mut runtime, &f).unwrap();
        let prefix = runtime.events().unwrap();
        let digest = f.open_pack().digest.clone();
        drop((runtime, f));

        let f = ProductWorldFixture::resolve(&root, "reviewed-harbor", &digest).unwrap();
        let mut runtime = OpenRuntime::open(&db, f.open_pack().clone()).unwrap();
        let seed = seed_open_runtime(&mut runtime, &f).unwrap();
        assert_eq!(seed.event_ids.len(), 3);
        assert_eq!(seed.model_events, 0);
        assert!(runtime.events().unwrap().starts_with(&prefix));
        let state = runtime.projection().unwrap();
        let id = f.canonical_location(&state, "yard").unwrap();
        assert_eq!(f.player_vocabulary().location_id("workshop"), Some("yard"));
        assert_eq!(
            seed_open_runtime(&mut runtime, &f).unwrap().event_ids,
            seed.event_ids
        );
        drop(runtime);

        let mut renamed = example();
        renamed.locations[1].aliases = vec!["loft".into()];
        renamed.locations[1].name = "Loft".into();
        renamed.actors[1].name = "May".into();
        let renamed_pack = renamed.pack().unwrap();
        assert_ne!(renamed_pack.pack.digest, digest);
        let other = ProductWorldFixture {
            definition: Definition::Reviewed(Box::new(renamed)),
            research_pack: renamed_pack,
        };
        let mut runtime = OpenRuntime::new_in_memory(other.open_pack().clone()).unwrap();
        seed_open_runtime(&mut runtime, &other).unwrap();
        assert_eq!(
            other.canonical_location(&runtime.projection().unwrap(), "yard"),
            Some(id)
        );
        assert_eq!(other.player_vocabulary().location_id("loft"), Some("yard"));
        assert_eq!(other.player_vocabulary().location_id("workshop"), None);
        let law = |world: &ProductWorldFixture| {
            world
                .open_pack()
                .rules
                .iter()
                .find(|r| r.rule_ref.starts_with("reviewed:law:"))
                .unwrap()
                .clone()
        };
        assert_eq!(law(&f), law(&other));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_invalid_material_before_seeding() {
        let input = serde_json::to_value(example()).unwrap();
        for (path, value) in [
            ("/schema_version", json!("other/1")),
            ("/world_id", json!("product-demo-archive-v1")),
            ("/source_sha256", json!("unverified")),
            ("/locations/1/id", json!("quay")),
            ("/locations/1/aliases/0", json!("pier")),
            (
                "/locations/0/description",
                json!("The coral crate was switched."),
            ),
            ("/actors/1/id", json!("author")),
            ("/actors/1/id", json!("player")),
            ("/actors/1/location", json!("missing")),
            ("/actors/1/profile", Value::Null),
            ("/routes/0/1", json!("missing")),
            ("/material/1/effective_ms", json!(501)),
            ("/material/2/attributed_to", json!("missing")),
            ("/material/2/attributed_to", Value::Null),
            ("/material/2/scope", json!("private:author")),
            ("/material/2/scope", json!("private:unbound")),
            (
                "/material/0/text",
                json!("A lantern crossed the channel alone."),
            ),
        ] {
            let mut bad = input.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(
                serde_json::from_value::<ReviewedWorld>(bad)
                    .unwrap()
                    .pack()
                    .is_err(),
                "{path}"
            );
        }
        let mut over = example();
        over.actors
            .resize_with(16, || example().actors.pop().unwrap());
        assert_eq!(over.pack().unwrap_err().code(), "LIMIT_REACHED");
    }
}
