//! Named multi-server workspaces: durable intent only. Each is a name and a tree of whole Rex
//! tabs, each tab named by its host's endpoint, session and window. Runtime slot IDs, measured
//! rectangles, focus and resolved windows are rebuilt from this on every launch.
use crate::slots::{MAX_SLOTS, SlotId, SlotTree, SplitAxis};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
};

pub const MAX_WORKSPACES: usize = 9;
pub const MAX_NAME_CHARS: usize = 40;
const MAX_ID_CHARS: usize = 64;
const MIN_RATIO: f32 = 0.15;
const MAX_RATIO: f32 = 0.85;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWorkspace {
    pub id: String,
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_layout"
    )]
    pub layout: Option<SavedLayout>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedSide {
    Right,
    Down,
}

impl SavedSide {
    pub fn axis(self) -> SplitAxis {
        match self {
            Self::Right => SplitAxis::Horizontal,
            Self::Down => SplitAxis::Vertical,
        }
    }

    pub fn of(axis: SplitAxis) -> Self {
        match axis {
            SplitAxis::Horizontal => Self::Right,
            SplitAxis::Vertical => Self::Down,
        }
    }
}

fn half() -> f32 {
    0.5
}

/// A split of two parts, or one slot. `first` is left of or above `second`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SavedLayout {
    Split {
        split: SavedSide,
        #[serde(default = "half")]
        ratio: f32,
        first: Box<SavedLayout>,
        second: Box<SavedLayout>,
    },
    Slot(SavedSlot),
}

/// One slot's tab. A blank endpoint or session is a vacant slot, written `{}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SavedSlot {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

impl SavedSlot {
    pub fn is_vacant(&self) -> bool {
        self.endpoint.trim().is_empty() || self.session.trim().is_empty()
    }

    fn target(&self) -> (String, String, Option<String>) {
        (
            self.endpoint.clone(),
            self.session.clone(),
            self.window.clone(),
        )
    }
}

/// Splits keep a ratio of three decimals between 0.15 and 0.85, so a save whose divider did
/// not move writes the same bytes.
pub fn quantize(ratio: f32) -> f32 {
    if !ratio.is_finite() {
        return 0.5;
    }
    (ratio.clamp(MIN_RATIO, MAX_RATIO) * 1000.).round() / 1000.
}

impl SavedLayout {
    /// The slots, left to right and top to bottom as the tree nests them.
    pub fn slots(&self) -> Vec<&SavedSlot> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect<'a>(&'a self, out: &mut Vec<&'a SavedSlot>) {
        match self {
            Self::Slot(slot) => out.push(slot),
            Self::Split { first, second, .. } => {
                first.collect(out);
                second.collect(out);
            }
        }
    }

    /// How many slots show a tab.
    pub fn bound(&self) -> usize {
        self.slots().iter().filter(|s| !s.is_vacant()).count()
    }

    pub fn contains(&self, endpoint: &str, session: &str, window: Option<&str>) -> bool {
        self.slots().iter().any(|s| {
            !s.is_vacant()
                && s.endpoint == endpoint
                && s.session == session
                && (window.is_none() || s.window.as_deref() == window)
        })
    }

    /// The runtime tree, its slots numbered from `start` in order. A split takes the ID of
    /// the first slot of its second part, as a split made at runtime takes its new slot's.
    pub fn to_tree(&self, start: u64) -> (SlotTree, Vec<(SlotId, SavedSlot)>) {
        let mut slots = Vec::new();
        let tree = self.build(start, &mut slots);
        (tree, slots)
    }

    fn build(&self, start: u64, out: &mut Vec<(SlotId, SavedSlot)>) -> SlotTree {
        match self {
            Self::Slot(slot) => {
                let id = SlotId(start + out.len() as u64);
                out.push((id, slot.clone()));
                SlotTree::Leaf(id)
            }
            Self::Split {
                split,
                ratio,
                first,
                second,
            } => {
                let first = first.build(start, out);
                let id = start + out.len() as u64;
                let second = second.build(start, out);
                SlotTree::Split {
                    id,
                    axis: split.axis(),
                    ratio: quantize(*ratio),
                    first: Box::new(first),
                    second: Box::new(second),
                }
            }
        }
    }

    /// The saved form of a runtime tree, each slot as `slot` describes it.
    pub fn from_tree(tree: &SlotTree, slot: &impl Fn(SlotId) -> SavedSlot) -> Self {
        match tree {
            SlotTree::Leaf(id) => Self::Slot(slot(*id)),
            SlotTree::Split {
                axis,
                ratio,
                first,
                second,
                ..
            } => Self::Split {
                split: SavedSide::of(*axis),
                ratio: quantize(*ratio),
                first: Box::new(Self::from_tree(first, slot)),
                second: Box::new(Self::from_tree(second, slot)),
            },
        }
    }

    /// The layout without the slots `drop` names, each emptied split giving its place to the
    /// other part. None when nothing is left.
    pub fn without(self, drop: &impl Fn(&SavedSlot) -> bool) -> Option<Self> {
        match self {
            Self::Slot(slot) => (!drop(&slot)).then_some(Self::Slot(slot)),
            Self::Split {
                split,
                ratio,
                first,
                second,
            } => match (first.without(drop), second.without(drop)) {
                (Some(first), Some(second)) => Some(Self::Split {
                    split,
                    ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (Some(one), None) | (None, Some(one)) => Some(one),
                (None, None) => None,
            },
        }
    }

    /// Every slot on `old` now names `new`, for a host whose endpoint was edited.
    pub fn rename_endpoint(&mut self, old: &str, new: &str) {
        match self {
            Self::Slot(slot) => {
                if slot.endpoint == old {
                    slot.endpoint = new.to_owned();
                }
            }
            Self::Split { first, second, .. } => {
                first.rename_endpoint(old, new);
                second.rename_endpoint(old, new);
            }
        }
    }

    /// Appends `slot` to the right of the last slot, when there is room for it.
    pub fn append(self, slot: SavedSlot) -> Result<Self, Self> {
        if self.slots().len() >= MAX_SLOTS {
            return Err(self);
        }
        Ok(self.append_last(slot))
    }

    fn append_last(self, slot: SavedSlot) -> Self {
        match self {
            Self::Slot(last) => Self::Split {
                split: SavedSide::Right,
                ratio: 0.5,
                first: Box::new(Self::Slot(last)),
                second: Box::new(Self::Slot(slot)),
            },
            Self::Split {
                split,
                ratio,
                first,
                second,
            } => Self::Split {
                split,
                ratio,
                first,
                second: Box::new(second.append_last(slot)),
            },
        }
    }
}

impl SavedWorkspace {
    pub fn slot_count(&self) -> usize {
        self.layout.as_ref().map_or(0, SavedLayout::bound)
    }
}

/// `workspaces` as the file has it: anything but a list reads as none, and an item that is
/// not a workspace is skipped, so a hand edit never stops `workspace.json` from loading.
pub fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<SavedWorkspace>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(items) => items
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect(),
        _ => Vec::new(),
    })
}

/// A layout this version cannot read is an empty workspace, not a lost one.
fn lenient_layout<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SavedLayout>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

/// `last_workspace` as the file has it: anything but a string reads as none.
pub fn lenient_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(id) => Some(id),
        _ => None,
    })
}

/// A name as a person can read it in one line: no control characters, single spaces, at most
/// [`MAX_NAME_CHARS`]; blank is `Workspace`.
pub fn clean_name(name: &str) -> String {
    let words: Vec<String> = name
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .map(|w| w.chars().filter(|c| !c.is_control()).collect())
        .collect();
    let name: String = words.join(" ").chars().take(MAX_NAME_CHARS).collect();
    let name = name.trim().to_owned();
    if name.is_empty() {
        "Workspace".to_owned()
    } else {
        name
    }
}

fn clean_id(id: &str) -> Option<String> {
    let id = id.trim();
    (!id.is_empty() && id.chars().count() <= MAX_ID_CHARS).then(|| id.to_owned())
}

/// The layout with only what a launch can use: slots on saved hosts, at most four, each tab
/// once, vacant slots kept where tabs are, ratios in range. None when no slot shows a tab.
pub fn clean_layout(layout: SavedLayout, endpoints: &HashSet<&str>) -> Option<SavedLayout> {
    let mut seen = HashSet::new();
    let mut count = 0;
    let layout = clean_part(layout, endpoints, &mut seen, &mut count)?;
    (layout.bound() > 0).then_some(layout)
}

fn clean_part(
    layout: SavedLayout,
    endpoints: &HashSet<&str>,
    seen: &mut HashSet<(String, String, Option<String>)>,
    count: &mut usize,
) -> Option<SavedLayout> {
    match layout {
        SavedLayout::Slot(slot) => {
            if *count >= MAX_SLOTS {
                return None;
            }
            let slot = if slot.is_vacant() {
                SavedSlot::default()
            } else if !endpoints.contains(slot.endpoint.as_str()) || !seen.insert(slot.target()) {
                return None;
            } else {
                slot
            };
            *count += 1;
            Some(SavedLayout::Slot(slot))
        }
        SavedLayout::Split {
            split,
            ratio,
            first,
            second,
        } => {
            let first = clean_part(*first, endpoints, seen, count);
            let second = clean_part(*second, endpoints, seen, count);
            match (first, second) {
                (Some(first), Some(second)) => Some(SavedLayout::Split {
                    split,
                    ratio: quantize(ratio),
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (Some(one), None) | (None, Some(one)) => Some(one),
                (None, None) => None,
            }
        }
    }
}

/// What `load` keeps: workspaces with a usable unique ID, readable names and clean layouts,
/// at most [`MAX_WORKSPACES`]; and `last` only while it names one of them.
pub fn sanitize(
    list: &mut Vec<SavedWorkspace>,
    last: &mut Option<String>,
    endpoints: &HashSet<&str>,
) {
    let mut ids = HashSet::new();
    let taken = std::mem::take(list);
    for mut ws in taken {
        let Some(id) = clean_id(&ws.id) else {
            continue;
        };
        if !ids.insert(id.clone()) {
            continue;
        }
        ws.id = id;
        ws.name = clean_name(&ws.name);
        ws.layout = ws.layout.and_then(|l| clean_layout(l, endpoints));
        list.push(ws);
    }
    list.truncate(MAX_WORKSPACES);
    if last
        .as_deref()
        .is_some_and(|id| !list.iter().any(|ws| ws.id == id))
    {
        *last = None;
    }
}

/// The identity `save_merged` merges workspaces by: their ID.
pub fn identity(ws: &Value) -> Option<Value> {
    ws.get("id")
        .filter(|id| id.as_str().is_some_and(|id| !id.trim().is_empty()))
        .cloned()
}

/// Whether `value` is a layout tree this version understands (as opposed to a future-schema
/// layout object, which `SavedSlot`'s all-default serde impl would otherwise misread as vacant).
fn is_known_layout_value(value: &Value) -> bool {
    let Value::Object(obj) = value else {
        return false;
    };
    if obj.contains_key("split") || obj.contains_key("first") || obj.contains_key("second") {
        let side_ok = matches!(
            obj.get("split").and_then(Value::as_str),
            Some("right" | "down")
        );
        let ratio_ok = obj.get("ratio").is_none_or(|r| r.as_f64().is_some());
        return side_ok
            && ratio_ok
            && obj.get("first").is_some_and(is_known_layout_value)
            && obj.get("second").is_some_and(is_known_layout_value);
    }
    if obj.is_empty() {
        return true;
    }
    obj.get("endpoint").and_then(Value::as_str).is_some()
        && obj.get("session").and_then(Value::as_str).is_some()
        && obj
            .get("window")
            .is_none_or(|w| w.is_null() || w.is_string())
        && obj.get("label").is_none_or(Value::is_string)
}

/// Normalize a parsed layout JSON value in place against saved host endpoints, keeping
/// unknown nested fields on kept splits and slots intact.
fn clean_layout_value(
    value: Value,
    endpoints: &HashSet<&str>,
    seen: &mut HashSet<(String, String, Option<String>)>,
    count: &mut usize,
    bound: &mut usize,
) -> Option<Value> {
    let Value::Object(mut obj) = value else {
        return None;
    };
    if obj.contains_key("split") && obj.contains_key("first") && obj.contains_key("second") {
        let first = obj.remove("first")?;
        let second = obj.remove("second")?;
        let first = clean_layout_value(first, endpoints, seen, count, bound);
        let second = clean_layout_value(second, endpoints, seen, count, bound);
        return match (first, second) {
            (Some(first), Some(second)) => {
                if let Some(ratio) = obj.get("ratio").and_then(Value::as_f64) {
                    let q = quantize(ratio as f32);
                    obj.insert("ratio".into(), Value::from(q));
                }
                obj.insert("first".into(), first);
                obj.insert("second".into(), second);
                Some(Value::Object(obj))
            }
            (Some(one), None) | (None, Some(one)) => Some(one),
            (None, None) => None,
        };
    }
    if *count >= MAX_SLOTS {
        return None;
    }
    let Ok(slot) = serde_json::from_value::<SavedSlot>(Value::Object(obj.clone())) else {
        return None;
    };
    if slot.is_vacant() {
        *count += 1;
        return Some(Value::Object(obj));
    }
    if !endpoints.contains(slot.endpoint.as_str()) || !seen.insert(slot.target()) {
        return None;
    }
    *count += 1;
    *bound += 1;
    Some(Value::Object(obj))
}

/// The file's `workspaces` after a merge, held to what `load` keeps, keeping keys this
/// version does not know (including unknown nested layout fields and newer-schema layouts
/// this version cannot parse); omitted when empty, and `last_workspace` with it when stale.
pub fn normalize_disk(disk: &mut Map<String, Value>, endpoints: &HashSet<&str>) {
    if let Some(list) = disk.get_mut("workspaces") {
        let items = match list.take() {
            Value::Array(items) => items,
            _ => Vec::new(),
        };
        let mut ids = HashSet::new();
        let mut kept = Vec::new();
        for item in items {
            let Value::Object(mut object) = item else {
                continue;
            };
            // Validate required `SavedWorkspace` fields (`name` and `id`) before reserving the
            // ID or counting toward MAX_WORKSPACES so a malformed entry cannot displace a valid
            // workspace with the same ID.
            let Some(raw_name) = object
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            let Some(id) = object
                .get("id")
                .and_then(Value::as_str)
                .and_then(clean_id)
                .filter(|id| ids.insert(id.clone()))
            else {
                continue;
            };
            object.insert("id".into(), Value::String(id));
            object.insert("name".into(), Value::String(clean_name(&raw_name)));
            if let Some(raw_layout) = object.remove("layout") {
                if raw_layout.is_null() {
                    // Explicit null layout is omitted.
                } else if is_known_layout_value(&raw_layout)
                    && serde_json::from_value::<SavedLayout>(raw_layout.clone()).is_ok()
                {
                    let mut seen = HashSet::new();
                    let mut count = 0;
                    let mut bound = 0;
                    if let Some(cleaned) =
                        clean_layout_value(raw_layout, endpoints, &mut seen, &mut count, &mut bound)
                        && bound > 0
                    {
                        object.insert("layout".into(), cleaned);
                    }
                } else {
                    // Preserve a newer build's unreadable layout untouched rather than deleting it.
                    object.insert("layout".into(), raw_layout);
                }
            }
            kept.push(Value::Object(object));
            if kept.len() == MAX_WORKSPACES {
                break;
            }
        }
        if kept.is_empty() {
            disk.remove("workspaces");
        } else {
            *list = Value::Array(kept);
        }
    }
    let known = |id: &str| {
        disk.get("workspaces")
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|ws| ws["id"].as_str() == Some(id)))
    };
    if disk
        .get("last_workspace")
        .is_some_and(|last| !last.as_str().is_some_and(known))
    {
        disk.remove("last_workspace");
    }
}

static SERIAL: AtomicU64 = AtomicU64::new(0);

/// An ID no other workspace in `existing` has, unique across windows without a shared
/// counter: this moment, this process and a count within it.
pub fn new_id(existing: &[SavedWorkspace]) -> String {
    loop {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let id = format!(
            "ws-{millis:x}-{:x}-{:x}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        if !existing.iter().any(|ws| ws.id == id) {
            return id;
        }
    }
}

/// The lowest `Workspace N` no workspace is called yet.
pub fn default_name(existing: &[SavedWorkspace]) -> String {
    (1..)
        .map(|n| format!("Workspace {n}"))
        .find(|name| !existing.iter().any(|ws| &ws.name == name))
        .expect("an unused name")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn slot(endpoint: &str, session: &str, window: Option<&str>) -> SavedLayout {
        SavedLayout::Slot(SavedSlot {
            endpoint: endpoint.into(),
            session: session.into(),
            window: window.map(str::to_owned),
            label: String::new(),
        })
    }

    fn split(side: SavedSide, ratio: f32, a: SavedLayout, b: SavedLayout) -> SavedLayout {
        SavedLayout::Split {
            split: side,
            ratio,
            first: Box::new(a),
            second: Box::new(b),
        }
    }

    #[test]
    fn layouts_read_and_write_a_plain_shape() {
        let layout = split(
            SavedSide::Right,
            0.5,
            slot("a", "s", Some("w")),
            SavedLayout::Slot(SavedSlot::default()),
        );
        let value = serde_json::to_value(&layout).unwrap();
        assert_eq!(
            value,
            json!({"split":"right","ratio":0.5,
                "first":{"endpoint":"a","session":"s","window":"w"},"second":{}})
        );
        assert_eq!(
            serde_json::from_value::<SavedLayout>(value).unwrap(),
            layout
        );
        let defaulted: SavedLayout = serde_json::from_value(json!({
            "split":"down","first":{},"second":{"endpoint":"a","session":"s"}
        }))
        .unwrap();
        assert!(matches!(defaulted, SavedLayout::Split { ratio, .. } if ratio == 0.5));
    }

    #[test]
    fn sanitize_drops_what_cannot_be_used_and_keeps_order() {
        let endpoints: HashSet<&str> = ["a", "b"].into();
        let mut list: Vec<SavedWorkspace> = serde_json::from_value::<Vec<Value>>(json!([
            {"id":" one ","name":"  Build\u{7}   box  ","layout":{"split":"right","ratio":9,
                "first":{"endpoint":"a","session":"s"},
                "second":{"split":"down","ratio":"x","first":{"endpoint":"gone","session":"s"},
                    "second":{"endpoint":"a","session":"s"}}}},
            {"id":"one","name":"duplicate"},
            {"id":"","name":"blank id"},
            {"id":"x".repeat(65),"name":"long id"},
            {"id":"two","name":"","layout":{"split":"right","first":{},"second":{}}},
        ]))
        .unwrap()
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect();
        list.extend((3..15).map(|n| SavedWorkspace {
            id: format!("n{n}"),
            name: format!("N{n}"),
            layout: None,
        }));
        let mut last = Some("gone".to_owned());
        sanitize(&mut list, &mut last, &endpoints);
        assert_eq!(list.len(), MAX_WORKSPACES);
        assert_eq!(list[0].id, "one");
        assert_eq!(list[0].name, "Build box");
        // The ratio string made the inner split unreadable, so it read as a vacant slot,
        // and the outer ratio is clamped.
        assert_eq!(
            list[0].layout,
            Some(split(
                SavedSide::Right,
                0.85,
                slot("a", "s", None),
                SavedLayout::Slot(SavedSlot::default())
            ))
        );
        assert_eq!(list[1].id, "two");
        assert_eq!(list[1].name, "Workspace");
        assert_eq!(list[1].layout, None, "all vacant is empty");
        assert_eq!(last, None);
        let mut last = Some("two".to_owned());
        sanitize(&mut list, &mut last, &endpoints);
        assert_eq!(last.as_deref(), Some("two"));
    }

    #[test]
    fn layouts_hold_four_unique_tabs_and_collapse_around_removed_hosts() {
        let endpoints: HashSet<&str> = ["a"].into();
        let five = (0..5).fold(slot("a", "s0", None), |tree, n| {
            split(
                SavedSide::Right,
                0.333_33,
                tree,
                slot("a", &format!("s{}", n + 1), None),
            )
        });
        let clean = clean_layout(five, &endpoints).unwrap();
        assert_eq!(clean.slots().len(), MAX_SLOTS);
        let twice = split(
            SavedSide::Down,
            0.5,
            slot("a", "s", Some("w")),
            slot("a", "s", Some("w")),
        );
        assert_eq!(
            clean_layout(twice, &endpoints),
            Some(slot("a", "s", Some("w")))
        );
        let mut layout = split(
            SavedSide::Right,
            0.4,
            slot("a", "s", None),
            slot("b", "t", None),
        );
        layout.rename_endpoint("b", "c");
        assert_eq!(layout.slots()[1].endpoint, "c");
        let pruned = layout.without(&|s| s.endpoint == "c").unwrap();
        assert_eq!(pruned, slot("a", "s", None));
        assert!(pruned.without(&|s| s.endpoint == "a").is_none());
    }

    #[test]
    fn trees_round_trip_with_fresh_ids() {
        let layout = split(
            SavedSide::Right,
            0.25,
            slot("a", "s", None),
            split(
                SavedSide::Down,
                0.75,
                slot("b", "t", None),
                SavedLayout::Slot(SavedSlot::default()),
            ),
        );
        let (tree, slots) = layout.to_tree(10);
        assert_eq!(
            slots.iter().map(|(id, _)| id.0).collect::<Vec<_>>(),
            [10, 11, 12]
        );
        assert_eq!(tree.leaves(), [SlotId(10), SlotId(11), SlotId(12)]);
        assert!(matches!(&tree, SlotTree::Split { id: 11, second, .. }
            if matches!(**second, SlotTree::Split { id: 12, .. })));
        let back = SavedLayout::from_tree(&tree, &|id| {
            slots.iter().find(|(s, _)| *s == id).unwrap().1.clone()
        });
        assert_eq!(back, layout);
        let appended = back.append(SavedSlot::default()).unwrap();
        assert_eq!(appended.slots().len(), 4);
        assert!(appended.append(SavedSlot::default()).is_err());
    }

    #[test]
    fn names_ids_and_quantized_ratios() {
        let list = vec![
            SavedWorkspace {
                id: new_id(&[]),
                name: "Workspace 1".into(),
                layout: None,
            },
            SavedWorkspace {
                id: new_id(&[]),
                name: "Workspace 3".into(),
                layout: None,
            },
        ];
        assert_ne!(list[0].id, list[1].id);
        assert!(list[0].id.starts_with("ws-"));
        assert_eq!(default_name(&list), "Workspace 2");
        assert_eq!(clean_name(&"x".repeat(60)).chars().count(), MAX_NAME_CHARS);
        assert_eq!(quantize(0.333_333), 0.333);
        assert_eq!(quantize(f32::NAN), 0.5);
        assert_eq!(quantize(0.01), 0.15);
    }

    #[test]
    fn disk_normalization_keeps_unknown_keys_and_drops_a_stale_last() {
        let endpoints: HashSet<&str> = ["a"].into();
        let mut disk: Map<String, Value> = serde_json::from_value(json!({
            "workspaces": [
                {"id":"w","name":"W","future":1,
                 "layout":{"split":"right","tilt":3,
                    "first":{"endpoint":"a","session":"s","glow":true},
                    "second":{"endpoint":"b","session":"s"}}},
                {"id":"future-ws","name":"Future",
                 "layout":{"kind":"grid_v2","cells":[1,2,3]}},
                {"id":"w","name":"again"},
                "nonsense"
            ],
            "last_workspace": "gone"
        }))
        .unwrap();
        normalize_disk(&mut disk, &endpoints);
        assert_eq!(
            Value::Object(disk.clone()),
            json!({"workspaces":[
                {"id":"w","name":"W","future":1,
                 "layout":{"endpoint":"a","session":"s","glow":true}},
                {"id":"future-ws","name":"Future",
                 "layout":{"kind":"grid_v2","cells":[1,2,3]}}
            ]})
        );
        // Unknown nested keys on kept splits and slots also survive endpoint checks.
        let both: HashSet<&str> = ["a", "b"].into();
        let mut split_disk: Map<String, Value> = serde_json::from_value(json!({
            "workspaces": [
                {"id":"s","name":"S",
                 "layout":{"split":"right","ratio":0.5,"tilt":3,
                    "first":{"endpoint":"a","session":"s","glow":true},
                    "second":{"endpoint":"b","session":"t","tag":"keep"}}}
            ]
        }))
        .unwrap();
        normalize_disk(&mut split_disk, &both);
        assert_eq!(
            split_disk["workspaces"][0]["layout"],
            json!({"split":"right","ratio":0.5,"tilt":3,
                "first":{"endpoint":"a","session":"s","glow":true},
                "second":{"endpoint":"b","session":"t","tag":"keep"}})
        );
        disk.insert("last_workspace".into(), json!("w"));
        normalize_disk(&mut disk, &endpoints);
        assert_eq!(disk["last_workspace"], "w");
        disk.insert("workspaces".into(), json!({}));
        normalize_disk(&mut disk, &endpoints);
        assert!(disk.get("workspaces").is_none() && disk.get("last_workspace").is_none());

        // A malformed entry missing required `name` must not reserve an ID or displace a
        // later valid workspace sharing that ID.
        let mut malformed_first: Map<String, Value> = serde_json::from_value(json!({
            "workspaces": [
                {"id":"w"},
                {"id":"w","name":"Work","layout":{"endpoint":"a","session":"s"}}
            ]
        }))
        .unwrap();
        normalize_disk(&mut malformed_first, &endpoints);
        assert_eq!(
            Value::Object(malformed_first),
            json!({"workspaces":[{"id":"w","name":"Work","layout":{"endpoint":"a","session":"s"}}]})
        );
    }
}
