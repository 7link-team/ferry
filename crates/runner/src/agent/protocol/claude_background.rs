use ferry_protocol::agent::{Background, BackgroundState, Event};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Tasks(BTreeMap<String, Task>);

struct Task {
    run: Option<String>,
    kind: String,
    tool: Option<String>,
    parent: Option<String>,
    state: BackgroundState,
    missing_from_roster: bool,
}

impl Task {
    fn new(frame: &Value, kind: &str) -> Self {
        Self {
            run: id(&frame["run_id"]).map(str::to_owned),
            kind: kind.into(),
            tool: None,
            parent: id(&frame["parent_task_id"]).map(str::to_owned),
            state: BackgroundState::Running,
            missing_from_roster: false,
        }
    }

    fn matches(&self, frame: &Value) -> bool {
        id(&frame["run_id"]).is_none_or(|run| self.run.as_deref().is_none_or(|known| known == run))
    }
}

fn id(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256)
}

fn kind(frame: &Value) -> Option<&str> {
    frame["task_type"]
        .as_str()
        .filter(|value| matches!(*value, "local_bash" | "local_agent"))
}

impl Tasks {
    pub(super) fn running(&self) -> bool {
        self.0
            .values()
            .any(|task| task.state == BackgroundState::Running)
    }

    pub(super) fn running_count(&self) -> usize {
        self.0
            .values()
            .filter(|task| task.state == BackgroundState::Running)
            .count()
    }

    pub(super) fn stop(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        for task in self.0.values_mut() {
            if task.state == BackgroundState::Running {
                task.state = BackgroundState::Stopped;
                if let Some(event) = activity(task, None) {
                    events.push(event);
                }
            }
        }
        events
    }

    pub(super) fn observe(&mut self, frame: &Value, events: &mut Vec<Event>) {
        let subtype = frame["subtype"].as_str().unwrap_or_default();
        if subtype == "background_tasks_changed" {
            if let Some(roster) = frame["tasks"].as_array() {
                self.roster(roster, events);
            }
            return;
        }
        let Some(key) = id(&frame["task_id"]) else {
            return;
        };
        let status = match subtype {
            "task_started" if frame["is_backgrounded"] == true => {
                let Some(kind) = kind(frame) else { return };
                self.0
                    .entry(key.into())
                    .or_insert_with(|| Task::new(frame, kind));
                None
            }
            "task_updated" => Some(&frame["patch"]["status"]),
            "task_notification" => Some(&frame["status"]),
            _ => return,
        };
        let terminal = match status.and_then(Value::as_str) {
            Some("completed") => Some(BackgroundState::Finished),
            Some("failed") => Some(BackgroundState::Failed),
            Some("stopped" | "killed" | "cancelled") => Some(BackgroundState::Stopped),
            _ => None,
        };
        let parent = self
            .parent_tool(key)
            .or_else(|| self.0.get(id(&frame["parent_task_id"])?)?.tool.clone());
        let Some(task) = self.0.get_mut(key).filter(|task| task.matches(frame)) else {
            return;
        };
        if task.run.is_none() {
            task.run = id(&frame["run_id"]).map(str::to_owned);
        }
        if task.parent.is_none() {
            task.parent = id(&frame["parent_task_id"]).map(str::to_owned);
        }
        let mut changed = false;
        if let Some(tool) = id(&frame["tool_use_id"]) {
            match task.tool.as_deref() {
                Some(known) if known != tool => return,
                None => {
                    task.tool = Some(tool.into());
                    changed = true;
                }
                _ => {}
            }
        }
        if let Some(state) = terminal
            && (task.state == BackgroundState::Running || task.missing_from_roster)
        {
            task.state = state;
            task.missing_from_roster = false;
            changed = true;
        }
        if changed {
            events.extend(activity(task, parent));
        }
    }

    // The full roster can restore a task, even after a terminal notification.
    fn roster(&mut self, roster: &[Value], events: &mut Vec<Event>) {
        let mut present = BTreeSet::new();
        for frame in roster {
            let (Some(key), Some(kind)) = (id(&frame["task_id"]), kind(frame)) else {
                continue;
            };
            if frame["is_backgrounded"] == false || !present.insert(key) {
                continue;
            }
            let parent = self.parent_tool(key);
            let task = self
                .0
                .entry(key.into())
                .or_insert_with(|| Task::new(frame, kind));
            let same_run = task.matches(frame) && task.kind == kind;
            let mut changed = !same_run || task.state != BackgroundState::Running;
            if !same_run {
                if task.state == BackgroundState::Running {
                    task.state = BackgroundState::Stopped;
                    events.extend(activity(task, parent.clone()));
                }
                *task = Task::new(frame, kind);
            }
            if task.tool.is_none()
                && let Some(tool) = id(&frame["tool_use_id"])
            {
                task.tool = Some(tool.into());
                changed = true;
            }
            task.state = BackgroundState::Running;
            task.missing_from_roster = false;
            if changed {
                events.extend(activity(task, parent));
            }
        }
        let missing: Vec<_> = self
            .0
            .iter()
            .filter(|(key, task)| {
                !present.contains(key.as_str()) && task.state == BackgroundState::Running
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in missing {
            let parent = self.parent_tool(&key);
            let task = self.0.get_mut(&key).unwrap();
            task.state = BackgroundState::Stopped;
            task.missing_from_roster = true;
            events.extend(activity(task, parent));
        }
    }

    fn parent_tool(&self, key: &str) -> Option<String> {
        let parent = self.0.get(key)?.parent.as_deref()?;
        self.0.get(parent)?.tool.clone()
    }
}

fn activity(task: &Task, parent_item_id: Option<String>) -> Option<Event> {
    Some(Event::Tool {
        item_id: task.tool.clone()?,
        name: String::new(),
        state: "finished".into(),
        background: Some(Background { state: task.state }),
        input: None,
        parent_item_id,
        duration_ms: None,
        output: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_background_late_news_cannot_revive_terminal_tasks_but_roster_can() {
        let mut tasks = Tasks::default();
        let mut events = Vec::new();
        let started = json!({"subtype":"task_started","task_id":"task","run_id":"first",
            "task_type":"local_bash","tool_use_id":"tool","is_backgrounded":true});
        let failed = json!({"subtype":"task_updated","task_id":"task","run_id":"first",
            "patch":{"status":"failed"}});
        for frame in [&started, &failed, &started, &failed] {
            tasks.observe(frame, &mut events);
        }
        assert!(!tasks.running());
        assert_eq!(events.len(), 2);
        tasks.observe(
            &json!({"subtype":"task_updated","task_id":"task","run_id":"first",
            "patch":{"status":"running"}}),
            &mut events,
        );
        assert!(!tasks.running());
        assert_eq!(events.len(), 2);
        tasks.observe(
            &json!({"subtype":"background_tasks_changed",
            "tasks":[{"task_id":"task","task_type":"local_bash","run_id":"first"}]}),
            &mut events,
        );
        assert!(tasks.running());
        assert!(matches!(
            events.last(),
            Some(Event::Tool {
                background: Some(Background {
                    state: BackgroundState::Running
                }),
                ..
            })
        ));
        assert!(matches!(
            &tasks.stop()[..],
            [Event::Tool {
                background: Some(Background {
                    state: BackgroundState::Stopped
                }),
                ..
            }]
        ));
    }
}
