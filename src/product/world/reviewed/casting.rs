//! One boundary from logical roles to Open addresses. Nothing downstream
//! accepts the original name or role ID as a second principal.
use super::{Actor, Definition, ProductWorldFixture, ReviewedWorld, invalid};
use crate::product_world::edition::{MAX_ORIGINS, read_origin_count};
use crate::product_world::{EditionChoice, RoleOption};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{ErrorKind, Read},
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Casting {
    pub(super) playable: Vec<String>,
    pub(super) selected: Option<String>,
}

/// Only player-facing labels already offered by the subsequent role menu.
/// A start preview cannot carry a role identity, position, or source material.
pub(crate) struct EditionStart<'a> {
    pub(crate) origin_ms: u64,
    pub(crate) offered_roles: Vec<(&'a str, &'a str)>,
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
        self.offered_roles(cast)
    }

    // The caller has already validated the whole cast against this origin.
    fn offered_roles<'a>(&'a self, cast: &'a Casting) -> Result<Vec<RoleOption<'a>>> {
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

    fn edition_start(&self, preview_roles: bool) -> Result<EditionStart<'_>> {
        Ok(EditionStart {
            origin_ms: self.origin_ms,
            offered_roles: if preview_roles {
                self.offered_roles(self.casting.as_ref().ok_or_else(invalid)?)?
                    .into_iter()
                    .map(|role| (role.name, role.role))
                    .collect()
            } else {
                Vec::new()
            },
        })
    }

    fn actor(&self, id: &str) -> Option<&Actor> {
        self.actors.iter().find(|a| a.id == id)
    }
}

/// Read through the verified handle and retain the result for selection.
fn read_edition_origin(path: &Path, listed: &fs::Metadata) -> Result<ReviewedWorld> {
    let storage = |_: std::io::Error| Error::new("STORAGE_ERROR");
    if path.canonicalize().map_err(storage)? != path {
        return Err(invalid());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(storage)?;
    let opened = file.metadata().map_err(storage)?;
    if !opened.is_file() || path.canonicalize().map_err(storage)? != path {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (opened.dev(), opened.ino()) != (listed.dev(), listed.ino()) {
            return Err(invalid());
        }
    }
    #[cfg(not(unix))]
    if opened.len() != listed.len() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(super::MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    if bytes.len() as u64 > super::MAX_BYTES {
        return Err(Error::new("LIMIT_REACHED"));
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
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
        choose: impl FnOnce(&str, &str, &[RoleOption<'_>]) -> Result<EditionChoice>,
    ) -> Result<Option<Self>> {
        Self::choose_world(ReviewedWorld::read(path)?, choose)
    }

    /// The public synthetic example ships inside the executable; use the same
    /// cast validation and role binding as a reviewed document opened by path.
    pub(crate) fn choose_included_ferry(
        choose: impl FnOnce(&str, &str, &[RoleOption<'_>]) -> Result<EditionChoice>,
    ) -> Result<Option<Self>> {
        let world =
            serde_json::from_slice(include_bytes!("../../../../docs/examples/ferry-dawn.json"))
                .map_err(|_| invalid())?;
        Self::choose_world(world, choose)
    }

    /// Read only the fixed filenames emitted by the private creator. The
    /// picker can show authored start times and offered public role labels,
    /// never an unoffered actor, source material, or a running clock.
    pub(crate) fn choose_edition(
        directory: &Path,
        preview_roles: bool,
        mut choose_start: impl FnMut(&[EditionStart<'_>]) -> Result<EditionChoice>,
        mut choose_role: impl FnMut(&str, &str, &[RoleOption<'_>]) -> Result<EditionChoice>,
    ) -> Result<Option<Self>> {
        let storage = |_: std::io::Error| Error::new("STORAGE_ERROR");
        if !fs::symlink_metadata(directory).map_err(storage)?.is_dir() {
            return Err(invalid());
        }
        let directory = directory.canonicalize().map_err(storage)?;
        let expected_count = read_origin_count(&directory)?;
        let mut worlds: Vec<ReviewedWorld> = Vec::new();
        let mut world_ids = BTreeSet::new();
        let mut gap = false;
        for ordinal in 1..=MAX_ORIGINS {
            let first = ordinal == 1;
            let name = if first {
                "origin.json".to_owned()
            } else {
                format!("origin-{ordinal}.json")
            };
            let path = directory.join(name);
            let listed = match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    gap = true;
                    continue;
                }
                Err(error) => return Err(storage(error)),
                Ok(metadata) if !gap && metadata.is_file() => metadata,
                Ok(_) => return Err(invalid()),
            };
            let world = read_edition_origin(&path, &listed)?;
            let entry = if first {
                "start".to_owned()
            } else {
                format!("start-{ordinal}")
            };
            if world.casting.is_none()
                || world
                    .index
                    .as_ref()
                    .is_none_or(|index| index.entry_id != entry)
                || !world_ids.insert(world.world_id.clone())
                || worlds.last().is_some_and(|prior| {
                    prior.origin_ms >= world.origin_ms || prior.source_sha256 != world.source_sha256
                })
            {
                return Err(invalid());
            }
            world.validate_entry()?;
            worlds.push(world);
        }
        if let Some(expected) = expected_count {
            if worlds.len() < expected {
                return Err(Error::new("INCOMPLETE_EDITION"));
            }
            if worlds.len() != expected {
                return Err(invalid());
            }
        } else if worlds.is_empty() {
            return Err(invalid());
        }
        let starts = worlds
            .iter()
            .map(|world| world.edition_start(preview_roles))
            .collect::<Result<Vec<_>>>()?;
        // Every menu attempt uses these exact validated worlds. Going back
        // cannot turn a mid-selection filesystem change into a different life.
        let (world_index, role_id) = loop {
            let index = match choose_start(&starts)? {
                EditionChoice::Select(index) => index,
                EditionChoice::Cancel => return Ok(None),
                EditionChoice::Back => return Err(invalid()),
            };
            let world = worlds.get(index).ok_or_else(invalid)?;
            let options = world.options()?;
            let entry = &world.index.as_ref().ok_or_else(invalid)?.entry_id;
            match choose_role(&world.world_id, entry, &options)? {
                EditionChoice::Select(role) => {
                    break (index, options.get(role).ok_or_else(invalid)?.id.to_owned());
                }
                EditionChoice::Back => continue,
                EditionChoice::Cancel => return Ok(None),
            }
        };
        let mut world = worlds.into_iter().nth(world_index).ok_or_else(invalid)?;
        world.select(Some(&role_id))?;
        Self::compile_reviewed(world).map(Some)
    }

    fn choose_world(
        mut world: ReviewedWorld,
        choose: impl FnOnce(&str, &str, &[RoleOption<'_>]) -> Result<EditionChoice>,
    ) -> Result<Option<Self>> {
        let options = world.options()?;
        let entry = &world.index.as_ref().ok_or_else(invalid)?.entry_id;
        let index = match choose(&world.world_id, entry, &options)? {
            EditionChoice::Select(index) => index,
            EditionChoice::Cancel => return Ok(None),
            EditionChoice::Back => return Err(invalid()),
        };
        let id = options
            .get(index)
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?
            .id
            .to_owned();
        world.select(Some(&id))?;
        Self::compile_reviewed(world).map(Some)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edition_preview_is_only_the_same_public_labels_as_the_offered_role_menu() {
        let mut world: ReviewedWorld =
            serde_json::from_str(include_str!("../../../../docs/examples/ferry-dawn.json"))
                .unwrap();
        world.casting.as_mut().unwrap().playable = vec!["noor".into()];
        world.validate_entry().unwrap();
        let preview = world.edition_start(true).unwrap();
        assert_eq!(preview.origin_ms, 100);
        assert_eq!(preview.offered_roles, [("Noor", "apprentice")]);
        let options = world.options().unwrap();
        assert_eq!(
            preview.offered_roles,
            options
                .iter()
                .map(|role| (role.name, role.role))
                .collect::<Vec<_>>()
        );
        assert!(world.edition_start(false).unwrap().offered_roles.is_empty());
    }
}
