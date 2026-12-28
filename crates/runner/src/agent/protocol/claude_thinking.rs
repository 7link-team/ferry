//! Show the lifecycle of Claude's main-stream thinking without exposing raw deltas.
use super::thinking_event;
use ferry_protocol::agent::Event;
use serde_json::Value;
use std::collections::HashSet;

const MAX_LIFECYCLE_FRAMES: usize = 4096;

#[derive(Default)]
pub(super) struct Thinking {
    seen: HashSet<String>,
    messages: HashSet<String>,
    current: Option<Message>,
}

struct Message {
    id: String,
    index: Option<u64>,
    previewed: bool,
    preview: Option<Preview>,
}

struct Preview {
    id: String,
    running: bool,
}

impl Preview {
    fn settle(&mut self, events: &mut Vec<Event>) {
        if std::mem::take(&mut self.running) {
            events.push(thinking_event(self.id.clone(), "finished", "", None));
        }
    }
}

fn identity(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 256)
}

impl Thinking {
    pub(super) fn observe(&mut self, frame: &Value, next: &mut u64, events: &mut Vec<Event>) {
        let block = &frame["event"];
        let kind = block["type"].as_str();
        if !matches!(
            kind,
            Some("message_start" | "message_stop" | "content_block_start" | "content_block_stop")
        ) {
            return;
        }
        let Some(uuid) = identity(&frame["uuid"]) else {
            return;
        };
        if self.seen.len() + 1 >= MAX_LIFECYCLE_FRAMES || !self.seen.insert(uuid.into()) {
            return;
        }
        if kind == Some("message_start") {
            self.finish(events);
            self.current = identity(&block["message"]["id"])
                .filter(|id| self.messages.insert((*id).into()))
                .map(|id| Message {
                    id: id.into(),
                    index: None,
                    previewed: false,
                    preview: None,
                });
            return;
        }
        if kind == Some("message_stop") {
            self.finish(events);
            return;
        }
        let Some((message, index)) = self.current.as_mut().zip(block["index"].as_u64()) else {
            return;
        };
        if kind == Some("content_block_stop") {
            if message.index == Some(index)
                && let Some(preview) = &mut message.preview
            {
                preview.settle(events);
            }
            return;
        }
        if message.index.is_some_and(|last| index <= last) {
            return;
        }
        message.index = Some(index);
        if let Some(mut preview) = message.preview.take() {
            preview.settle(events);
        }
        if !message.previewed && block["content_block"]["type"] == "thinking" {
            message.previewed = true;
            *next += 1;
            let item_id = format!("{}:thinking:{next}", message.id);
            events.push(thinking_event(item_id.clone(), "running", "", None));
            message.preview = Some(Preview {
                id: item_id,
                running: true,
            });
        }
    }

    /// The recorded SDK stream sends a singleton assistant envelope for the
    /// open thinking block before its stop marker. Other shapes use the whole-frame path.
    pub(super) fn complete(&mut self, frame: &Value, events: &mut Vec<Event>) -> bool {
        let Some(uuid) = identity(&frame["uuid"]) else {
            return false;
        };
        if self.seen.contains(uuid) {
            return true;
        }
        let Some(message) = self.current.as_mut() else {
            return false;
        };
        if Some(message.id.as_str()) != identity(&frame["message"]["id"]) {
            return false;
        }
        let Some(content) = frame["message"]["content"].as_array() else {
            return false;
        };
        let [thought] = content.as_slice() else {
            return false;
        };
        if thought["type"] != "thinking" {
            return false;
        }
        let Some(preview) = message.preview.take() else {
            return false;
        };
        if self.seen.len() < MAX_LIFECYCLE_FRAMES {
            self.seen.insert(uuid.into());
        }
        let text = thought["thinking"].as_str().unwrap_or_default();
        events.push(thinking_event(preview.id, "finished", text, None));
        true
    }

    pub(super) fn finish(&mut self, events: &mut Vec<Event>) {
        if let Some(mut preview) = self.current.take().and_then(|message| message.preview) {
            preview.settle(events);
        }
    }
}
