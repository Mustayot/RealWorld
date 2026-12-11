//! Deterministic due-task frontier and fairness guard.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchTask {
    pub task_id: String,
    pub actor_id: String,
    pub due_sim_time_ms: u64,
    pub earliest_effect_ms: u64,
    pub decision_barrier_ms: Option<u64>,
    pub dependency_ids: Vec<String>,
    pub impact: String,
    pub interruptible: bool,
    pub status: String,
}

impl ResearchTask {
    pub fn validate(&self) -> Result<()> {
        if self.task_id.is_empty()
            || self.actor_id.is_empty()
            || self.earliest_effect_ms > self.due_sim_time_ms
            || self.dependency_ids.len() > 32
            || !matches!(
                self.impact.as_str(),
                "minor" | "important" | "urgent" | "GLOBAL_UNKNOWN"
            )
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self
            .decision_barrier_ms
            .is_some_and(|barrier| barrier < self.earliest_effect_ms)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if !matches!(
            self.status.as_str(),
            "pending" | "ready" | "completed" | "cancelled"
        ) || self.dependency_ids.iter().any(|dep| dep == &self.task_id)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct ResearchScheduler {
    tasks: BTreeMap<String, ResearchTask>,
    service_order: VecDeque<String>,
    zero_duration_rounds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchSchedulerState {
    pub service_order: Vec<String>,
    pub zero_duration_rounds: u32,
}

impl ResearchScheduler {
    pub fn from_tasks(tasks: impl IntoIterator<Item = ResearchTask>) -> Result<Self> {
        let mut scheduler = Self::default();
        for task in tasks {
            task.validate()?;
            if scheduler
                .tasks
                .insert(task.task_id.clone(), task.clone())
                .is_some()
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            scheduler.service_order.push_back(task.task_id);
        }
        scheduler.validate_graph()?;
        Ok(scheduler)
    }

    pub fn from_tasks_with_state(
        tasks: impl IntoIterator<Item = ResearchTask>,
        state: ResearchSchedulerState,
    ) -> Result<Self> {
        let mut scheduler = Self::from_tasks(tasks)?;
        let known: BTreeSet<String> = scheduler.tasks.keys().cloned().collect();
        let persisted: BTreeSet<String> = state.service_order.iter().cloned().collect();
        if state.service_order.len() != persisted.len()
            || persisted != known
            || state.service_order.iter().any(String::is_empty)
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        scheduler.service_order = state.service_order.into_iter().collect();
        scheduler.zero_duration_rounds = state.zero_duration_rounds;
        Ok(scheduler)
    }

    pub fn state(&self) -> ResearchSchedulerState {
        ResearchSchedulerState {
            service_order: self.service_order.iter().cloned().collect(),
            zero_duration_rounds: self.zero_duration_rounds,
        }
    }

    pub fn add(&mut self, task: ResearchTask) -> Result<()> {
        task.validate()?;
        if self.tasks.contains_key(&task.task_id) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let id = task.task_id.clone();
        self.tasks.insert(id.clone(), task);
        if let Err(error) = self.validate_graph() {
            self.tasks.remove(&id);
            return Err(error);
        }
        self.service_order.push_back(id);
        Ok(())
    }
    pub fn mark(&mut self, task_id: &str, status: &str) -> Result<()> {
        let task = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        task.status = status.into();
        Ok(())
    }
    pub fn due(&self, now: u64) -> Vec<ResearchTask> {
        self.tasks
            .values()
            .filter(|task| self.is_executable(task, now))
            .cloned()
            .collect()
    }

    pub fn next_due_time(&self, now: u64) -> Option<u64> {
        self.tasks
            .values()
            .filter(|task| self.dependencies_ready(task))
            .filter(|task| matches!(task.status.as_str(), "pending" | "ready"))
            .map(|task| self.effective_due(task).max(now))
            .min()
    }
    pub fn fair_frontier(&mut self, now: u64, actors: &[String]) -> Result<Vec<ResearchTask>> {
        let due = self.due(now);
        let actor_set: BTreeSet<&str> = actors.iter().map(String::as_str).collect();
        let mut result = Vec::new();
        let order = self.service_order.iter().cloned().collect::<Vec<_>>();
        for task_id in order {
            if result.len() >= actors.len().min(5) {
                break;
            }
            if let Some(task) = due.iter().find(|task| {
                task.task_id == task_id
                    && actor_set.contains(task.actor_id.as_str())
                    && !result
                        .iter()
                        .any(|item: &ResearchTask| item.actor_id == task.actor_id)
            }) {
                result.push(task.clone());
            }
        }
        if !result.is_empty() && !self.service_order.is_empty() {
            // One frontier is one service opportunity.  Scanning the queue to
            // find one task per actor must not consume a full queue rotation;
            // the durable queue therefore advances by exactly one cursor step.
            self.service_order.rotate_left(1);
        }
        if result.is_empty() && !due.is_empty() {
            self.zero_duration_rounds = self.zero_duration_rounds.saturating_add(1);
        } else if !result.is_empty() {
            self.zero_duration_rounds = 0;
        }
        if self.zero_duration_rounds > 32 {
            return Err(Error::new("FAIRNESS_STALL"));
        }
        Ok(result)
    }
    pub fn tasks(&self) -> Vec<ResearchTask> {
        self.tasks.values().cloned().collect()
    }

    fn effective_due(&self, task: &ResearchTask) -> u64 {
        task.due_sim_time_ms
            .max(task.decision_barrier_ms.unwrap_or(task.due_sim_time_ms))
            .max(task.earliest_effect_ms)
    }

    fn dependencies_ready(&self, task: &ResearchTask) -> bool {
        task.dependency_ids.iter().all(|dependency_id| {
            self.tasks
                .get(dependency_id)
                .is_some_and(|dependency| dependency.status == "completed")
        })
    }

    fn is_executable(&self, task: &ResearchTask, now: u64) -> bool {
        matches!(task.status.as_str(), "pending" | "ready")
            && self.dependencies_ready(task)
            && self.effective_due(task) <= now
    }

    fn validate_graph(&self) -> Result<()> {
        for task in self.tasks.values() {
            if task
                .dependency_ids
                .iter()
                .any(|dependency_id| !self.tasks.contains_key(dependency_id))
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
        }
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        for task_id in self.tasks.keys() {
            self.visit(task_id, &mut visiting, &mut visited)?;
        }
        Ok(())
    }

    fn visit(
        &self,
        task_id: &str,
        visiting: &mut BTreeSet<String>,
        visited: &mut BTreeSet<String>,
    ) -> Result<()> {
        if visited.contains(task_id) {
            return Ok(());
        }
        if !visiting.insert(task_id.into()) {
            return Err(Error::new("DEPENDENCY_CYCLE"));
        }
        let task = self
            .tasks
            .get(task_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        for dependency_id in &task.dependency_ids {
            self.visit(dependency_id, visiting, visited)?;
        }
        visiting.remove(task_id);
        visited.insert(task_id.into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ResearchScheduler, ResearchTask};

    fn task(id: &str, due: u64) -> ResearchTask {
        ResearchTask {
            task_id: id.into(),
            actor_id: format!("actor-{id}"),
            due_sim_time_ms: due,
            earliest_effect_ms: due,
            decision_barrier_ms: None,
            dependency_ids: Vec::new(),
            impact: "minor".into(),
            interruptible: true,
            status: "pending".into(),
        }
    }

    #[test]
    fn rejected_insert_leaves_original_task_and_service_order_unchanged() {
        let mut scheduler = ResearchScheduler::default();
        scheduler.add(task("prerequisite", 30)).unwrap();
        let mut original = task("work", 40);
        original.dependency_ids.push("prerequisite".into());
        scheduler.add(original.clone()).unwrap();
        let tasks = scheduler.tasks();
        let state = scheduler.state();
        let mut replacement = task("work", 12);
        replacement.impact = "urgent".into();
        replacement.status = "ready".into();
        assert_eq!(
            scheduler.add(replacement).unwrap_err().code(),
            "INVALID_SCHEMA"
        );
        assert_eq!(scheduler.tasks(), tasks);
        assert_eq!(scheduler.state(), state);
        assert_eq!(scheduler.next_due_time(0), Some(30));
        assert!(
            scheduler
                .fair_frontier(12, &["actor-work".into()])
                .unwrap()
                .is_empty()
        );
        assert!(scheduler.due(40).iter().all(|t| t.task_id != "work"));

        let mut missing = task("missing-dependency", 10);
        missing.dependency_ids.push("unknown".into());
        assert_eq!(
            scheduler.add(missing).unwrap_err().code(),
            "INVALID_REFERENCE"
        );
        assert_eq!(scheduler.tasks(), tasks);
        assert_eq!(scheduler.state(), state);
        scheduler.mark("prerequisite", "completed").unwrap();
        assert_eq!(
            scheduler.fair_frontier(40, &["actor-work".into()]).unwrap(),
            vec![original]
        );
    }
}
