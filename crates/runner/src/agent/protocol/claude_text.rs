use ferry_protocol::agent::Event;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct TextBlocks {
    active: Option<Message>,
    started: HashSet<String>,
    items: HashMap<(Option<String>, String), Items>,
}

#[derive(Default)]
struct Items {
    completed: usize,
    previewed: bool,
}

struct Message {
    id: String,
    index: Option<u64>,
    text: bool,
    await_stop: bool,
    seen: HashSet<String>,
    leading: Option<String>,
}

fn item_id(message: &str, ordinal: usize) -> String {
    if ordinal == 0 {
        message.into()
    } else {
        format!("{message}:text:{}", ordinal + 1)
    }
}

// MIT, Copyright (c) 2026 Lovecast Inc.
// A whitespace-only block can end without an assistant frame. Wait for
// visible text before creating an item, and bound the pending indentation.
fn visible_text(leading: &mut Option<String>, text: &str) -> Option<String> {
    let Some(blank) = leading else {
        return Some(text.into());
    };
    const MAX_INDENT_BYTES: usize = 256;
    if text.trim().is_empty() {
        if blank.len() + text.len() <= MAX_INDENT_BYTES {
            blank.push_str(text);
        }
        return None;
    }
    let mut joined = leading.take().unwrap_or_default();
    joined.push_str(text);
    Some(joined)
}

impl TextBlocks {
    /// Claude sends one main-thread block at a time. Missing starts disable
    /// previews for that block; the complete assistant frame still supplies it.
    pub(super) fn partial(&mut self, frame: &Value) -> Option<Event> {
        let event = &frame["event"];
        let kind = event["type"].as_str()?;
        if kind == "message_start" {
            let id = event["message"]["id"]
                .as_str()
                .filter(|id| !id.is_empty())?;
            if self.started.insert(id.into()) {
                self.active = Some(Message {
                    id: id.into(),
                    index: None,
                    text: false,
                    await_stop: false,
                    seen: HashSet::new(),
                    leading: None,
                });
            }
            return None;
        }
        if kind == "message_stop" {
            self.active = None;
            return None;
        }
        let active = self.active.as_mut()?;
        let index = event["index"].as_u64()?;
        let text = match kind {
            "content_block_start"
                if !active.await_stop && active.index.is_none_or(|last| index > last) =>
            {
                active.index = Some(index);
                active.seen.clear();
                active.text = event["content_block"]["type"] == "text";
                active.leading = active.text.then(String::new);
                event["content_block"]["text"].as_str()
            }
            "content_block_delta"
                if active.index == Some(index) && event["delta"]["type"] == "text_delta" =>
            {
                event["delta"]["text"].as_str()
            }
            "content_block_stop" if active.index.is_none_or(|last| index >= last) => {
                active.index = Some(index);
                active.text = false;
                active.await_stop = false;
                return None;
            }
            _ => return None,
        }?;
        if !active.text || text.is_empty() {
            return None;
        }
        let uuid = frame["uuid"].as_str().filter(|uuid| !uuid.is_empty())?;
        if !active.seen.insert(uuid.into()) {
            return None;
        }
        let text = visible_text(&mut active.leading, text)?;
        let items = self.items.entry((None, active.id.clone())).or_default();
        items.previewed = true;
        Some(Event::Text {
            item_id: item_id(&active.id, items.completed),
            parent_item_id: None,
            text,
            replace: false,
        })
    }

    pub(super) fn complete(
        &mut self,
        message: &str,
        parent: Option<String>,
        text: &str,
    ) -> Option<Event> {
        if parent.is_none() {
            self.started.insert(message.into());
            if let Some(active) = &mut self.active {
                if active.id == message {
                    // The final arrives before the stop. When the start was
                    // lost, wait for the stop to identify the finished index.
                    active.await_stop = !active.text;
                    active.text = false;
                } else {
                    self.active = None;
                }
            }
        }
        let items = self
            .items
            .entry((parent.clone(), message.into()))
            .or_default();
        if text.is_empty() && !items.previewed {
            return None;
        }
        let item_id = item_id(message, items.completed);
        items.completed += 1;
        items.previewed = false;
        Some(Event::Text {
            item_id,
            parent_item_id: parent,
            text: text.into(),
            replace: true,
        })
    }
}
