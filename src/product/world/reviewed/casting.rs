//! One boundary from logical roles to Open addresses. Nothing downstream
//! accepts the original name or role ID as a second principal.
use super::{Actor, Definition, ProductWorldFixture, ReviewedWorld, invalid};
use crate::product_world::RoleOption;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Casting {
    pub(super) playable: Vec<String>,
    pub(super) selected: Option<String>,
}

impl ReviewedWorld {
    pub(super) fn validate_cast(&self, cast: &Casting) -> Result<()> {
        let mut ids = BTreeSet::new();
        if cast.playable.is_empty()
            || cast.playable.len() > self.actors.len()
            || cast
                .playable
                .iter()
                .any(|id| !ids.insert(id) || !self.actors.iter().any(|a| a.id == *id))
            || cast.selected.as_ref().is_some_and(|id| !ids.contains(id))
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// Check every offered start before an author publishes a choice.
    pub(super) fn validate_entry(&self) -> Result<()> {
        let Some(cast) = &self.casting else {
            return self.pack().map(|_| ());
        };
        self.validate()?;
        if cast.selected.is_some() {
            return Err(invalid());
        }
        let bytes = self.canonical()?;
        for role in &cast.playable {
            let mut world: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            world.select(Some(role))?;
            ProductWorldFixture::compile_reviewed(world)?;
        }
        Ok(())
    }

    fn select(&mut self, choice: Option<&str>) -> Result<()> {
        match (&mut self.casting, choice) {
            (None, None) => Ok(()),
            (Some(cast), Some(role)) if cast.selected.is_none() => {
                cast.selected = Some(role.to_owned());
                Ok(())
            }
            _ => Err(invalid()),
        }
    }

    /// Validate references *before* rewriting. In particular, a stray
    /// private:player or owner=player must not gain authority by binding.
    /// Return the withheld literal for the final disclosure check.
    pub(super) fn bind_role(&mut self) -> Result<Option<String>> {
        let Some(cast) = &self.casting else {
            return Ok(None);
        };
        self.validate()?;
        let role = cast.selected.as_deref().ok_or_else(invalid)?;
        self.bound_origin = Some(self.canonical()?);
        let actor = self
            .actors
            .iter_mut()
            .find(|a| a.id == role)
            .ok_or_else(invalid)?;
        actor.id = "player".into();
        let profile = actor.profile.take().ok_or_else(invalid)?;
        for statement in &mut self.material {
            if statement.scope.strip_prefix("private:") == Some(role) {
                statement.scope = "private:player".into();
            }
            if statement.attributed_to.as_deref() == Some(role) {
                statement.attributed_to = Some("player".into());
            }
        }
        for unit in &mut self.index.as_mut().ok_or_else(invalid)?.units {
            if unit.owner == role {
                unit.owner = "player".into();
            }
        }
        Ok(profile.secret)
    }

    fn options(&self) -> Result<Vec<RoleOption<'_>>> {
        let cast = self.casting.as_ref().ok_or_else(invalid)?;
        self.validate_entry()?;
        cast.playable
            .iter()
            .map(|id| {
                let actor = self.actor(id).ok_or_else(invalid)?;
                Ok(RoleOption {
                    id,
                    name: &actor.name,
                    role: &actor.role,
                })
            })
            .collect()
    }

    fn actor(&self, id: &str) -> Option<&Actor> {
        self.actors.iter().find(|a| a.id == id)
    }
}

impl ProductWorldFixture {
    pub(crate) fn reviewed_entry(path: &Path, choice: Option<&str>) -> Result<Self> {
        let mut world = ReviewedWorld::read(path)?;
        world.select(choice)?;
        Self::compile_reviewed(world)
    }

    pub(crate) fn role_options(path: &Path) -> Result<Value> {
        let world = ReviewedWorld::read(path)?;
        Ok(json!(world.options()?))
    }

    /// Bind the choice against the very same validated material shown to
    /// the player. A path change while reading the menu cannot switch lives.
    pub(crate) fn choose_entry(
        path: &Path,
        choose: impl FnOnce(&str, &str, &[RoleOption<'_>]) -> Result<usize>,
    ) -> Result<Self> {
        let mut world = ReviewedWorld::read(path)?;
        let options = world.options()?;
        let entry = &world.index.as_ref().ok_or_else(invalid)?.entry_id;
        let index = choose(&world.world_id, entry, &options)?;
        let id = options
            .get(index)
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?
            .id
            .to_owned();
        world.select(Some(&id))?;
        Self::compile_reviewed(world)
    }

    pub(crate) fn player_role(&self) -> Option<Value> {
        let Definition::Reviewed(world) = &self.definition else {
            return None;
        };
        let id = world.casting.as_ref()?.selected.as_ref()?;
        let actor = world.actor("player")?;
        Some(json!({"id":id,"name":actor.name,"role":actor.role}))
    }

    /// Source-time recollections, never the current projection or the
    /// discarded NPC profile. Do not infer what the player believes.
    pub(crate) fn recall(&self) -> Result<Value> {
        let Definition::Reviewed(world) = &self.definition else {
            return Err(Error::new("UNSUPPORTED"));
        };
        let role = self
            .player_role()
            .ok_or_else(|| Error::new("UNSUPPORTED"))?;
        let index = world.index.as_ref().ok_or_else(invalid)?;
        let mut history = Vec::new();
        for (m, p) in world.material.iter().zip(&index.evidence) {
            if m.scope != "private:player" {
                continue;
            }
            let speaker = m.attributed_to.as_deref().and_then(|id| world.actor(id));
            history.push(json!({
                "kind":m.kind, "text":m.text, "via":p.via,
                "effective_ms":m.effective_ms, "learned_ms":p.learned_ms,
                "speaker":speaker.map(|a| &a.name), "assertion":m.id
            }));
        }
        Ok(json!({"role":role, "origin_ms":world.origin_ms, "history":history}))
    }
}
